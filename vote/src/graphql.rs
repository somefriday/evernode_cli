//! The chain, through a GraphQL endpoint: evercloud's public API, or q-server in front of a local network
//! (see the ever-gql project). Everything a vote needs goes through it: account states, sending messages
//! (`postRequests`), and what became of a sent message (the transaction it caused, with its exit code),
//! and of the internal messages that transaction sent in turn.

use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use tycho_types::models::{AccountState, OptionalAccount, StdAddr};
use tycho_types::prelude::*;

use crate::now;

/// After its expiry a message can no longer execute, but its transaction may still be on its way into
/// the endpoint's database.
const INDEXING_GRACE: u32 = 20;
/// A transaction can reach the endpoint's database a moment after the account state it produced.
const INDEXING_LAG: Duration = Duration::from_secs(3);
/// The endpoint's newest masterchain block may be this old before its account states count as stale.
const MAX_LAG: Duration = Duration::from_secs(60);
/// An internal message between masterchain accounts executes in the next block or two.
const DELIVERY: Duration = Duration::from_secs(60);
/// A busy or failing server (429, 502, 503, 504, or its own error inside the answer) is asked again after these
/// waits in seconds, then reported.
const BUSY_WAITS: [u64; 4] = [2, 4, 8, 16];
/// The longest wait a server's own `Retry-After` gets, in seconds.
const MAX_WAIT: u64 = 60;
/// How long one request may take, answer included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Graphql {
    url: String,
    http: reqwest::blocking::Client,
}

/// A message handed to the endpoint: its hash, and when it stops being valid.
#[derive(Clone, Copy, Debug)]
pub struct Sent {
    pub hash: HashBytes,
    pub expire_at: u32,
}

/// The transaction a message caused.
#[derive(Debug)]
pub struct Executed {
    pub hash: HashBytes,
    pub lt: u64,
    /// when it ran (its block's time)
    pub now: u32,
    pub aborted: bool,
    /// the compute phase's exit code (`None`: skipped)
    pub exit_code: Option<i32>,
    /// the internal messages it sent
    pub sent: Vec<OutMessage>,
}

/// An internal message a transaction sent.
#[derive(Debug)]
pub struct OutMessage {
    pub dst: String,
    pub hash: HashBytes,
    /// nanotokens
    pub value: u128,
    /// the body's first 32 bits: an answer's op
    pub op: Option<u32>,
}

impl Executed {
    pub fn ok(&self) -> bool {
        !self.aborted && self.exit_code == Some(0)
    }

    /// The internal message it sent to `dest`.
    pub fn sent_to(&self, dest: &StdAddr) -> Option<&OutMessage> {
        self.sent.iter().find(|m| m.dst == dest.to_string())
    }
}

impl Graphql {
    pub fn new(url: &str) -> Result<Self> {
        Self::with_timeout(url, REQUEST_TIMEOUT)
    }

    fn with_timeout(url: &str, timeout: Duration) -> Result<Self> {
        let http = reqwest::blocking::Client::builder().timeout(timeout).build()?;
        Ok(Self { url: url.to_string(), http })
    }

    fn query(&self, query: &str, variables: serde_json::Value) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "query": query, "variables": variables });
        let (mut dropped, mut busy) = (0, 0);
        let response: serde_json::Value = loop {
            // reqwest's errors name the URL, and an endpoint's URL may hold a project key; every request here can
            // be repeated (a message is identified by its hash)
            match self.http.post(&self.url).json(&body).send() {
                Ok(r) => {
                    let wait = busy_wait(r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()), busy);
                    if let Some(wait) = wait
                        && matches!(r.status().as_u16(), 429 | 502 | 503 | 504)
                    {
                        crate::progress::note(&format!("The endpoint answered {}: asking again in {} s.", r.status().as_u16(), wait.as_secs()));
                        busy += 1;
                        sleep(wait);
                        continue;
                    }
                    let answer: serde_json::Value = r.error_for_status().and_then(|r| r.json()).map_err(reqwest::Error::without_url)?;
                    if let Some(wait) = wait
                        && failed_inside(&answer)
                    {
                        crate::progress::note(&format!("The endpoint reported its own failure: asking again in {} s.", wait.as_secs()));
                        busy += 1;
                        sleep(wait);
                        continue;
                    }
                    break answer;
                }
                // a server that is down or restarting: the request never reached it, so asking again is safe
                Err(e) if e.is_connect() => {
                    let Some(wait) = busy_wait(None, busy) else { return Err(e.without_url().into()) };
                    crate::progress::note(&format!("The endpoint cannot be reached: asking again in {} s.", wait.as_secs()));
                    busy += 1;
                    sleep(wait);
                }
                // the first request on a keep-alive connection the server has just closed fails; so does one the
                // server did not answer in time, which is said, as each try waits the whole timeout
                Err(e) if dropped < 2 && e.is_request() => {
                    if e.is_timeout() {
                        crate::progress::note("The endpoint did not answer in time: asking again.");
                    }
                    dropped += 1;
                    sleep(Duration::from_secs(1));
                }
                Err(e) => return Err(e.without_url().into()),
            }
        };
        crate::progress::read();
        if let Some(errors) = response.get("errors") {
            bail!("GraphQL: {errors}");
        }
        response.get("data").cloned().context("GraphQL: no data in the answer")
    }

    /// Fails if the endpoint's newest masterchain block is old: its account states would be too. Not
    /// `info.blocksLatency`: q-server times the masterchain block that holds the newest basechain block, so a
    /// stalled basechain reads as lag although everything this tool reads is in the masterchain (bd-e).
    pub fn check_fresh(&self) -> Result<()> {
        let age = now().saturating_sub(self.newest_block_time()? as u64);
        ensure!(age <= MAX_LAG.as_secs(), "the endpoint's newest block is {age} s old");
        Ok(())
    }

    /// When the endpoint's newest masterchain block was made.
    fn newest_block_time(&self) -> Result<u32> {
        let data = self.query("{ blockchain { blocks(workchain: -1, last: 1) { edges { node { gen_utime } } } } }", serde_json::json!({}))?;
        let time = data.pointer("/blockchain/blocks/edges/0/node/gen_utime").and_then(|t| t.as_u64()).context("GraphQL: no masterchain block")?;
        Ok(u32::try_from(time)?)
    }

    /// Is the endpoint past `expire_at`? A message executes only in a block made before its expiry, so once
    /// the endpoint holds a masterchain block made [`INDEXING_GRACE`] later, its transaction would be there.
    /// The wall clock alone does not tell: the endpoint may lag behind it. Fails once the endpoint lags so far
    /// that it cannot be told.
    pub fn past(&self, expire_at: u32) -> Result<bool> {
        if now() <= (expire_at + INDEXING_GRACE) as u64 {
            return Ok(false);
        }
        past_expiry(expire_at, self.newest_block_time()?, now())
    }

    /// The account cell, or `None` if the account does not exist.
    pub fn account(&self, addr: &StdAddr) -> Result<Option<Cell>> {
        let data = self.query(
            "query($a: String!) { blockchain { account(address: $a) { info { boc } } } }",
            serde_json::json!({ "a": addr.to_string() }),
        )?;
        match data.pointer("/blockchain/account/info/boc").and_then(|b| b.as_str()) {
            Some(boc) => Ok(Some(Boc::decode_base64(boc)?)),
            None => Ok(None),
        }
    }

    /// The account cell once it includes the transaction at `lt`: a transaction can reach the endpoint
    /// a moment before the account state it produced.
    pub fn account_after(&self, addr: &StdAddr, lt: u64) -> Result<Cell> {
        let mut last = None;
        crate::wait_for(Duration::from_secs(30), || {
            last = self.account(addr)?;
            Ok(last.as_ref().map(last_trans_lt).transpose()?.unwrap_or(0) >= lt)
        })
        .with_context(|| format!("{addr}: the endpoint has no state after its transaction at lt {lt}"))?;
        Ok(last.expect("checked above"))
    }

    /// The account's balance in nanotokens (0 if it does not exist).
    pub fn balance(&self, addr: &StdAddr) -> Result<u128> {
        Ok(match self.account(addr)? {
            Some(cell) => cell.parse::<OptionalAccount>()?.0.map(|a| a.balance.tokens.into_inner()).unwrap_or(0),
            None => 0,
        })
    }

    /// The account's code hash, if it is active.
    pub fn code_hash(&self, addr: &StdAddr) -> Result<Option<HashBytes>> {
        let Some(cell) = self.account(addr)? else { return Ok(None) };
        Ok(match cell.parse::<OptionalAccount>()?.0.map(|a| a.state) {
            Some(AccountState::Active(state)) => state.code.map(|c| *c.repr_hash()),
            _ => None,
        })
    }

    /// Hands an external message to the network; it is valid until `expire_at`.
    pub fn send(&self, message: &Cell, expire_at: u32) -> Result<Sent> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let hash = *message.repr_hash();
        let request = serde_json::json!({
            "id": b64.encode(hash.as_slice()),
            "body": Boc::encode_base64(message),
            "expireAt": expire_at as u64 * 1000,
        });
        self.query(
            "mutation($requests: [Request]) { postRequests(requests: $requests) }",
            serde_json::json!({ "requests": [request] }),
        )?;
        Ok(Sent { hash, expire_at })
    }

    /// The transaction message `hash` caused, once the endpoint has it and every message it sent: the
    /// messages are stored apart from the transaction and can arrive a moment later.
    pub fn executed(&self, hash: &HashBytes) -> Result<Option<Executed>> {
        for _ in 0..10 {
            let data = self.query(
                "query($h: String!) { blockchain { transactions_by_in_msg(msg_hash: $h) {
                    hash lt now aborted compute { exit_code } out_msgs out_messages { hash msg_type_name dst value(format: DEC) body } } } }",
                serde_json::json!({ "h": hash.to_string() }),
            )?;
            let Some(tx) = data.pointer("/blockchain/transactions_by_in_msg/0") else { return Ok(None) };
            let sent = tx["out_msgs"].as_array().map_or(0, Vec::len);
            let found: Vec<&serde_json::Value> = tx["out_messages"].as_array().into_iter().flatten().filter(|m| m.is_object()).collect();
            if found.len() < sent {
                sleep(INDEXING_LAG);
                continue;
            }
            let lt = tx["lt"].as_str().context("transaction without lt")?;
            return Ok(Some(Executed {
                hash: tx["hash"].as_str().context("transaction without hash")?.parse()?,
                lt: u64::from_str_radix(lt.trim_start_matches("0x"), 16)?,
                now: tx["now"].as_u64().context("transaction without now")?.try_into()?,
                aborted: tx["aborted"].as_bool().unwrap_or(true),
                exit_code: tx.pointer("/compute/exit_code").and_then(|c| c.as_i64()).map(|c| c as i32),
                sent: found.iter().filter(|m| m["msg_type_name"] == "Internal").map(|m| out_message(m)).collect::<Result<_>>()?,
            }));
        }
        bail!("message {hash}: the endpoint has its transaction but not every message the transaction sent")
    }

    /// Waits for the transaction `sent` causes; `None` once it has expired without one.
    pub fn wait(&self, sent: &Sent) -> Result<Option<Executed>> {
        self.wait_unless(sent, || Ok(false))
    }

    /// Waits for the transaction the internal message `hash` causes: one a transaction of ours sent.
    pub fn follow(&self, hash: &HashBytes) -> Result<Executed> {
        let mut found = None;
        crate::wait_for(DELIVERY, || {
            found = self.executed(hash)?;
            Ok(found.is_some())
        })
        .with_context(|| format!("message {hash} reached no transaction"))?;
        Ok(found.expect("checked above"))
    }

    /// As `wait`, but also gives up once `dead` says the message can no longer execute.
    pub fn wait_unless(&self, sent: &Sent, mut dead: impl FnMut() -> Result<bool>) -> Result<Option<Executed>> {
        loop {
            // asked first: once the endpoint is past the expiry, a transaction would already be indexed
            let past = self.past(sent.expire_at)?;
            if let Some(tx) = self.executed(&sent.hash)? {
                return Ok(Some(tx));
            }
            if past {
                return Ok(None);
            }
            if dead()? {
                sleep(INDEXING_LAG);
                return self.executed(&sent.hash);
            }
            sleep(Duration::from_secs(2));
        }
    }
}

/// A masterchain block found by its sequence number.
#[derive(Clone, Debug)]
pub struct Block {
    pub hash: HashBytes,
    pub time: u32,
}

/// An interval's ends: the masterchain blocks just before its first, its first, its last and just after its last
/// (`None` where the endpoint holds none), and how many masterchain blocks it holds made in the interval.
#[derive(Debug)]
pub struct Ends {
    pub edges: [Option<Block>; 4],
    pub mc_blocks: u64,
}

/// Blocks counted over a part of an interval, by their own time: each key's on each chain and, where asked, all
/// of them and the fees the masterchain handed the elector meanwhile.
#[derive(Debug)]
pub struct Counted {
    /// each key's masterchain and shardchain blocks, in the order the keys were given
    pub made: Vec<(u64, u64)>,
    /// all masterchain and shardchain blocks, and the fees, in nanotokens
    pub totals: Option<(u64, u64, u128)>,
}

const MASTERCHAIN: &str = r#"workchain: -1, shard: "8000000000000000""#;
/// A key's blocks, and the lowest and the highest node version among them.
pub type KeyVersions = (u64, Option<u32>, Option<u32>);

/// The most a page of a list query returns.
pub const PAGE: usize = 50;

/// A masterchain key block with the validator set it holds (param 34), and what the set's election went by:
/// how long before the round its elections opened (param 15) and the smallest stake (param 17).
pub struct KeySet {
    pub seq_no: u32,
    pub time: u32,
    pub set: crate::config::ValidatorSet,
    pub elections_start_before: u32,
    pub min_stake: u128,
}

fn number<T: TryFrom<u64>>(value: &serde_json::Value, what: &str) -> Result<T> {
    let n = match value {
        serde_json::Value::String(s) => s.parse::<u64>()?,
        other => other.as_u64().with_context(|| format!("GraphQL: no {what}"))?,
    };
    T::try_from(n).map_err(|_| anyhow::anyhow!("GraphQL: {what} out of range"))
}

/// A bid the elector kept: the key it names, and the accounts that passed it on, its sender first.
#[derive(Debug, PartialEq)]
pub struct Bid {
    pub key: HashBytes,
    /// its sender first, back to the account whose transaction an external message started, three at most
    pub chain: Vec<StdAddr>,
    /// whether the last of the chain is that account; not when the chain goes on past three
    pub started: bool,
}

impl Bid {
    /// The wallet behind it: the account whose own external message set it off; past three accounts, its sender.
    pub fn wallet(&self) -> &StdAddr {
        if self.started { self.chain.last() } else { self.chain.first() }.expect("a bid has a sender")
    }
}

/// What a bid is read with: the elector's transaction on it, and the chain behind it, three accounts deep.
const BID: &str = "id src body created_lt dst_transaction { aborted out_messages { body } } src_transaction { in_message { msg_type src \
    src_transaction { in_message { msg_type src src_transaction { in_message { msg_type } } } } } }";

/// The bid `message` is, if the elector kept it; `None` for any other message. A chain the endpoint cannot follow
/// is an error: another endpoint would name it otherwise.
fn kept_bid(message: &serde_json::Value) -> Result<Option<Bid>> {
    let (Some(src), Some(body)) = (message["src"].as_str(), message["body"].as_str()) else { return Ok(None) };
    let Some(key) = bid_key(&Boc::decode_base64(body)?)? else { return Ok(None) };
    if !kept(&message["dst_transaction"])? {
        return Ok(None);
    }
    let mut chain: Vec<StdAddr> = vec![src.parse()?];
    let mut at = message;
    let started = loop {
        let started_by = &at["src_transaction"]["in_message"];
        ensure!(started_by.is_object(), "GraphQL: the endpoint cannot follow the bid {} back to its wallet", message["id"]);
        if started_by["msg_type"].as_u64() != Some(0) {
            break true;
        }
        if chain.len() == 3 {
            break false;
        }
        chain.push(started_by["src"].as_str().context("GraphQL: an internal message without src")?.parse()?);
        at = started_by;
    };
    Ok(Some(Bid { key, chain, started }))
}

/// The validator key a bid names (`process_new_stake`: op 0x4e73744b, a query id, the key); `None` for any other
/// message.
pub(crate) fn bid_key(body: &Cell) -> Result<Option<HashBytes>> {
    let mut s = body.as_slice()?;
    if s.size_bits() < 32 + 64 + 256 || s.load_u32()? != 0x4e73_744b {
        return Ok(None);
    }
    s.skip_first(64, 0)?;
    Ok(Some(s.load_u256()?))
}

/// Whether the elector kept a bid, by its transaction on it: a bid it refuses (a bad signature, another election, a
/// key that bid from another address, a closed election) it sends back with op 0xee6f454c, and one it aborts on
/// bounces back.
fn kept(transaction: &serde_json::Value) -> Result<bool> {
    ensure!(transaction.is_object(), "GraphQL: the endpoint has no transaction of the elector on a bid");
    if transaction["aborted"].as_bool().context("GraphQL: a transaction without aborted")? {
        return Ok(false);
    }
    for message in transaction["out_messages"].as_array().into_iter().flatten() {
        if let Some(body) = message["body"].as_str()
            && Boc::decode_base64(body)?.as_slice()?.load_u32().ok() == Some(0xee6f_454c)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn key_set(block: &serde_json::Value) -> Result<KeySet> {
    let config = &block["master"]["config"];
    let p34 = &config["p34"];
    let list = p34["list"].as_array().context("GraphQL: a key block without param 34")?;
    let list = list
        .iter()
        .enumerate()
        .map(|(idx, v)| {
            Ok(crate::config::Validator {
                idx: u16::try_from(idx)?,
                public_key: v["public_key"].as_str().context("GraphQL: a validator without a key")?.parse()?,
                weight: number(&v["weight"], "weight")?,
                votable: false,
                tag: 0x73,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(KeySet {
        seq_no: number(&block["seq_no"], "seq_no")?,
        time: number(&block["gen_utime"], "gen_utime")?,
        set: crate::config::ValidatorSet {
            // read as JSON: the set's cell, and so its hash, is not at hand
            cell: Cell::empty_cell(),
            utime_since: number(&p34["utime_since"], "utime_since")?,
            utime_until: number(&p34["utime_until"], "utime_until")?,
            main: number(&p34["main"], "main")?,
            total_weight: number(&p34["total_weight"], "total_weight")?,
            list,
        },
        elections_start_before: number(&config["p15"]["elections_start_before"], "elections_start_before")?,
        min_stake: config["p17"]["min_stake"].as_str().context("GraphQL: no min_stake")?.parse()?,
    })
}

impl Graphql {
    /// The first masterchain blocks made at or after `from` and at or after `to`, and when the newest one
    /// was made: one query. Past its newest block the endpoint answers with the number the next one gets.
    pub fn masterchain_at(&self, from: u32, to: u32) -> Result<(u32, u32, u32)> {
        let data = self.query(
            &format!(
                "{{ blockchain {{ a: master_seq_no_range(time_start: {from}) {{ start }} b: master_seq_no_range(time_start: {to}) {{ start }}
                    blocks(workchain: -1, last: 1) {{ edges {{ node {{ gen_utime }} }} }} }} }}"
            ),
            serde_json::json!({}),
        )?;
        let number = |path: &str| -> Result<u32> {
            Ok(u32::try_from(data.pointer(path).and_then(|v| v.as_u64()).with_context(|| format!("GraphQL: no {path}"))?)?)
        };
        Ok((number("/blockchain/a/start")?, number("/blockchain/b/start")?, number("/blockchain/blocks/edges/0/node/gen_utime")?))
    }

    /// The masterchain's key blocks made from `from` to `to`, oldest first, each with the set it holds: a
    /// page of 50 blocks per query.
    pub fn key_sets(&self, from: u32, to: u32) -> Result<Vec<KeySet>> {
        let mut sets: Vec<KeySet> = Vec::new();
        loop {
            let after = sets.last().map_or(0, |s| s.seq_no);
            let query = format!(
                "{{ blocks(filter: {{workchain_id: {{eq: -1}}, key_block: {{eq: true}}, gen_utime: {{ge: {from}, le: {to}}}, seq_no: {{gt: {after}}}}}, \
                 orderBy: [{{path: \"seq_no\"}}], limit: {PAGE}) {{ seq_no gen_utime master {{ config {{ \
                 p15 {{ elections_start_before }} p17 {{ min_stake(format: DEC) }} \
                 p34 {{ utime_since utime_until main total_weight(format: DEC) list {{ public_key weight(format: DEC) }} }} }} }} }} }}"
            );
            let data = self.query(&query, serde_json::json!({}))?;
            let page = data.pointer("/blocks").and_then(|b| b.as_array()).context("GraphQL: no blocks")?;
            for block in page {
                sets.push(key_set(block)?);
            }
            if page.len() < PAGE {
                return Ok(sets);
            }
        }
    }

    /// The bids the elector kept from `from` to `to` with `min_value` or more, oldest first, each with the chain
    /// behind it. A page of 50 messages per query.
    pub fn bids(&self, elector: &StdAddr, min_value: u128, from: u32, to: u32) -> Result<Vec<Bid>> {
        let mut bids = Vec::new();
        // messages from different accounts can share a logical time: each page starts at the last one's, and the
        // messages read already are known by their ids
        let mut seen = std::collections::HashSet::new();
        let mut after = String::from("0");
        loop {
            let query = format!(
                "{{ messages(filter: {{dst: {{eq: \"{elector}\"}}, value: {{ge: \"{min_value}\"}}, created_at: {{ge: {from}, le: {to}}}, \
                 created_lt: {{ge: \"{after}\"}}}}, orderBy: [{{path: \"created_lt\"}}], limit: {PAGE}) {{ {BID} }} }}"
            );
            let data = self.query(&query, serde_json::json!({}))?;
            let page = data.pointer("/messages").and_then(|m| m.as_array()).context("GraphQL: no messages")?;
            let mut new = 0;
            for message in page {
                if !seen.insert(message["id"].as_str().context("GraphQL: a message without id")?.to_string()) {
                    continue;
                }
                new += 1;
                after = message["created_lt"].as_str().context("GraphQL: a message without created_lt")?.to_string();
                bids.extend(kept_bid(message)?);
            }
            if page.len() < PAGE {
                return Ok(bids);
            }
            ensure!(new > 0, "GraphQL: more than {PAGE} messages to the elector share one logical time");
        }
    }

    /// How many messages of `min_value` or more the elector received from `from` to `to`: the bids `bids` reads,
    /// and the pages it takes. One query.
    pub fn count_bids(&self, elector: &StdAddr, min_value: u128, from: u32, to: u32) -> Result<u64> {
        let query = format!(
            "{{ n: aggregateMessages(filter: {{dst: {{eq: \"{elector}\"}}, value: {{ge: \"{min_value}\"}}, created_at: {{ge: {from}, le: {to}}}}}, fields: [{{fn: COUNT}}]) }}"
        );
        let data = self.query(&query, serde_json::json!({}))?;
        Ok(data.pointer("/n/0").and_then(|v| v.as_str()).context("GraphQL: no count of bids")?.parse()?)
    }

    /// Each of `keys`' blocks made from `from` to before `to`, on every chain: how many, and the lowest and the
    /// highest version of the node that made them (`gen_software_version`); no versions without blocks. With
    /// `elector`, also the fees the masterchain handed it meanwhile. One query.
    pub fn versions(&self, from: u32, to: u32, keys: &[HashBytes], elector: Option<&StdAddr>) -> Result<(Vec<KeyVersions>, Option<u128>)> {
        let mut fields: Vec<String> = keys
            .iter()
            .enumerate()
            .map(|(i, key)| {
                format!(
                    "v{i}: aggregateBlocks(filter: {{created_by: {{eq: \"{key}\"}}, gen_utime: {{ge: {from}, lt: {to}}}}}, \
                     fields: [{{fn: COUNT}}, {{field: \"gen_software_version\", fn: MIN}}, {{field: \"gen_software_version\", fn: MAX}}])"
                )
            })
            .collect();
        if let Some(elector) = elector {
            let zero = format!("-1:{}", "0".repeat(64));
            fields.push(format!(
                "f: aggregateMessages(filter: {{src: {{eq: \"{zero}\"}}, dst: {{eq: \"{elector}\"}}, created_at: {{ge: {from}, lt: {to}}}}}, fields: [{{field: \"value\", fn: SUM}}])"
            ));
        }
        let data = self.query(&format!("{{ {} }}", fields.join(" ")), serde_json::json!({}))?;
        let version = |v: &serde_json::Value| -> Result<Option<u32>> {
            match v.as_str() {
                Some(s) if !s.is_empty() => Ok(Some(s.parse()?)),
                _ => Ok(None),
            }
        };
        let seen = (0..keys.len())
            .map(|i| {
                let v = data.pointer(&format!("/v{i}")).and_then(|v| v.as_array()).with_context(|| format!("GraphQL: no versions v{i}"))?;
                let count = v.first().and_then(|c| c.as_str()).context("GraphQL: no count of blocks")?.parse()?;
                Ok((count, version(&v[1])?, version(&v[2])?))
            })
            .collect::<Result<_>>()?;
        let fees = match elector {
            Some(_) => {
                let sum = data.pointer("/f/0").and_then(|v| v.as_str()).context("GraphQL: no sum of fees")?;
                Some(if sum.is_empty() { 0 } else { sum.parse()? })
            }
            None => None,
        };
        Ok((seen, fees))
    }

    /// When the masterchain blocks `seqnos` were made; `None` for one the endpoint does not hold. One query.
    pub fn masterchain_times(&self, seqnos: &[u32]) -> Result<Vec<Option<u32>>> {
        Ok(self.masterchain_blocks(seqnos)?.into_iter().map(|b| b.map(|b| b.time)).collect())
    }

    /// The masterchain blocks `seqnos`, by hash and time; `None` for one the endpoint does not hold. One query.
    pub fn masterchain_blocks(&self, seqnos: &[u32]) -> Result<Vec<Option<Block>>> {
        let fields: Vec<String> =
            seqnos.iter().enumerate().map(|(i, seq_no)| format!("b{i}: block_by_seq_no({MASTERCHAIN}, seq_no: {seq_no}) {{ hash gen_utime }}")).collect();
        let data = self.query(&format!("{{ blockchain {{ {} }} }}", fields.join(" ")), serde_json::json!({}))?;
        (0..seqnos.len())
            .map(|i| {
                let Some(b) = data.pointer(&format!("/blockchain/b{i}")).filter(|b| !b.is_null()) else { return Ok(None) };
                Ok(Some(Block {
                    hash: b["hash"].as_str().context("a block without hash")?.parse()?,
                    time: u32::try_from(b["gen_utime"].as_u64().context("a block without gen_utime")?)?,
                }))
            })
            .collect()
    }

    /// The masterchain blocks `first - 1`, `first`, `last` and `last + 1`, and how many masterchain blocks were
    /// made from `from` to before `to`: one query.
    pub fn ends(&self, first: u32, last: u32, from: u32, to: u32) -> Result<Ends> {
        ensure!(first > 0 && first <= last, "no masterchain block to count");
        let block = |name: &str, seq_no: u32| format!("{name}: block_by_seq_no({MASTERCHAIN}, seq_no: {seq_no}) {{ hash gen_utime }}");
        let query = format!(
            "{{ blockchain {{ {} {} {} {} }} mc: aggregateBlocks(filter: {{workchain_id: {{eq: -1}}, gen_utime: {{ge: {from}, lt: {to}}}}}, fields: [{{fn: COUNT}}]) }}",
            block("before", first - 1),
            block("first", first),
            block("last", last),
            block("after", last + 1),
        );
        let data = self.query(&query, serde_json::json!({}))?;
        let edge = |name: &str| -> Result<Option<Block>> {
            let Some(b) = data.pointer(&format!("/blockchain/{name}")).filter(|b| !b.is_null()) else { return Ok(None) };
            Ok(Some(Block {
                hash: b["hash"].as_str().context("a block without hash")?.parse()?,
                time: u32::try_from(b["gen_utime"].as_u64().context("a block without gen_utime")?)?,
            }))
        };
        Ok(Ends {
            edges: [edge("before")?, edge("first")?, edge("last")?, edge("after")?],
            mc_blocks: data.pointer("/mc/0").and_then(|v| v.as_str()).context("GraphQL: no count of masterchain blocks")?.parse()?,
        })
    }

    /// Counts the blocks each of `keys` made from `from` to before `to`, on each chain, by the blocks' own time;
    /// with `elector`, also all blocks and the fees the masterchain handed it. One query; the server counts and
    /// no block is fetched.
    pub fn count_blocks(&self, from: u32, to: u32, keys: &[HashBytes], elector: Option<&StdAddr>) -> Result<Counted> {
        let mc = format!("workchain_id: {{eq: -1}}, gen_utime: {{ge: {from}, lt: {to}}}");
        let shard = format!("workchain_id: {{ne: -1}}, gen_utime: {{ge: {from}, lt: {to}}}");
        let count = |name: &str, filter: &str| format!("{name}: aggregateBlocks(filter: {{{filter}}}, fields: [{{fn: COUNT}}])");
        let mut fields: Vec<String> = keys
            .iter()
            .enumerate()
            .flat_map(|(i, key)| {
                let by = format!(r#", created_by: {{eq: "{key}"}}"#);
                [count(&format!("m{i}"), &format!("{mc}{by}")), count(&format!("s{i}"), &format!("{shard}{by}"))]
            })
            .collect();
        if let Some(elector) = elector {
            let zero = format!("-1:{}", "0".repeat(64));
            fields.push(count("mc", &mc));
            fields.push(count("shard", &shard));
            fields.push(format!(
                "f: aggregateMessages(filter: {{src: {{eq: \"{zero}\"}}, dst: {{eq: \"{elector}\"}}, created_at: {{ge: {from}, lt: {to}}}}}, fields: [{{field: \"value\", fn: SUM}}])"
            ));
        }
        let data = self.query(&format!("{{ {} }}", fields.join(" ")), serde_json::json!({}))?;
        let total = |name: &str| -> Result<u64> {
            Ok(data.pointer(&format!("/{name}/0")).and_then(|v| v.as_str()).with_context(|| format!("GraphQL: no count {name}"))?.parse()?)
        };
        let fees = || -> Result<u128> {
            let sum = data.pointer("/f/0").and_then(|v| v.as_str()).context("GraphQL: no sum of fees")?;
            Ok(if sum.is_empty() { 0 } else { sum.parse()? })
        };
        Ok(Counted {
            made: (0..keys.len()).map(|i| Ok((total(&format!("m{i}"))?, total(&format!("s{i}"))?))).collect::<Result<_>>()?,
            totals: if elector.is_some() { Some((total("mc")?, total("shard")?, fees()?)) } else { None },
        })
    }
}

/// [`Graphql::past`], given the endpoint's newest masterchain block time and the wall clock.
fn past_expiry(expire_at: u32, newest_block: u32, now: u64) -> Result<bool> {
    let decided_at = expire_at + INDEXING_GRACE;
    if newest_block > decided_at {
        return Ok(true);
    }
    ensure!(
        now <= decided_at as u64 + MAX_LAG.as_secs(),
        "the endpoint has no block after {}, when a message expired: whether it executed is not known yet",
        crate::timeline::utc(expire_at)
    );
    Ok(false)
}

fn out_message(m: &serde_json::Value) -> Result<OutMessage> {
    let op = match m["body"].as_str() {
        Some(body) => {
            let cell = Boc::decode_base64(body)?;
            let mut cs = cell.as_slice()?;
            (cs.size_bits() >= 32).then(|| cs.load_u32()).transpose()?
        }
        None => None,
    };
    Ok(OutMessage {
        dst: m["dst"].as_str().context("message without dst")?.to_string(),
        hash: m["hash"].as_str().context("message without hash")?.parse()?,
        value: m["value"].as_str().map(str::parse).transpose()?.unwrap_or(0),
        op,
    })
}

/// The wait before asking a busy or failing server again, after `tried` waits: its own `Retry-After` in seconds, a
/// minute at most, or the next of [`BUSY_WAITS`]; `None` to report the answer.
fn busy_wait(retry_after: Option<&str>, tried: usize) -> Option<Duration> {
    let next = *BUSY_WAITS.get(tried)?;
    let asked = retry_after.and_then(|s| s.trim().parse::<u64>().ok());
    Some(Duration::from_secs(asked.map_or(next, |s| s.min(MAX_WAIT))))
}

/// Whether a server says inside its answer that it failed itself, as when it loses its database connection: a
/// GraphQL error coded `INTERNAL_SERVER_ERROR`.
fn failed_inside(answer: &serde_json::Value) -> bool {
    answer["errors"].as_array().is_some_and(|errors| errors.iter().any(|e| e["extensions"]["code"] == "INTERNAL_SERVER_ERROR"))
}

fn last_trans_lt(account: &Cell) -> Result<u64> {
    Ok(account.parse::<OptionalAccount>()?.0.map(|a| a.last_trans_lt).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_unexecuted_only_once_the_endpoint_is_past_its_expiry() {
        let expire = 1_000;
        let late = (expire + INDEXING_GRACE + 30) as u64;
        assert!(!past_expiry(expire, expire + 5, late).unwrap(), "the wall clock is past it, the endpoint is not");
        assert!(past_expiry(expire, expire + INDEXING_GRACE + 1, late).unwrap(), "the endpoint holds a later block");
        let too_late = (expire + INDEXING_GRACE) as u64 + MAX_LAG.as_secs() + 1;
        assert!(past_expiry(expire, expire + 5, too_late).is_err(), "a lagging endpoint never yields unexecuted");
    }

    /// An endpoint that gives each request the next of `answers`, as status, header lines and body, on a
    /// connection of its own; it returns how many it answered.
    fn endpoint(answers: Vec<(u16, &'static str, String)>) -> (String, std::thread::JoinHandle<usize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        (url, std::thread::spawn(move || serve(&listener, &answers)))
    }

    /// Answers each request on `listener` with the next of `answers`; returns how many it answered.
    fn serve(listener: &std::net::TcpListener, answers: &[(u16, &'static str, String)]) -> usize {
        use std::io::{BufRead, BufReader, Read, Write};
        for (status, headers, body) in answers {
            let mut reader = BufReader::new(listener.accept().unwrap().0);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let mut stream = reader.into_inner();
            let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n", body.len());
            stream.write_all(format!("{head}{body}").as_bytes()).unwrap();
        }
        answers.len()
    }

    #[test]
    fn a_request_the_endpoint_does_not_answer_in_time_is_asked_again() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        let answered = std::thread::spawn(move || {
            // the first request gets no answer before the client gives up on it
            let unanswered = listener.accept().unwrap().0;
            std::thread::sleep(Duration::from_millis(1500));
            drop(unanswered);
            serve(&listener, &[(200, "", r#"{"data":{"x":1}}"#.to_string())])
        });
        let chain = Graphql::with_timeout(&url, Duration::from_secs(1)).unwrap();
        assert_eq!(chain.query("{ x }", serde_json::json!({})).unwrap()["x"], 1);
        assert_eq!(answered.join().unwrap(), 1);
    }

    #[test]
    fn an_endpoint_that_cannot_be_reached_yet_is_asked_again() {
        // nobody listens on the port at first: the server comes up during the first wait
        let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let answered = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            serve(&std::net::TcpListener::bind(address).unwrap(), &[(200, "", r#"{"data":{"x":1}}"#.to_string())])
        });
        let data = Graphql::new(&format!("http://{address}/graphql")).unwrap().query("{ x }", serde_json::json!({})).unwrap();
        assert_eq!((data["x"].as_i64(), answered.join().unwrap()), (Some(1), 1));
    }

    #[test]
    fn a_busy_endpoint_is_asked_again() {
        let (url, answered) = endpoint(vec![(429, "Retry-After: 0\r\n", String::new()), (503, "Retry-After: 0\r\n", String::new()), (200, "", r#"{"data":{"x":1}}"#.into())]);
        let data = Graphql::new(&url).unwrap().query("{ x }", serde_json::json!({})).unwrap();
        assert_eq!(data["x"], 1);
        assert_eq!(answered.join().unwrap(), 3);
        // still busy after four waits: reported, without the endpoint's address
        let (url, answered) = endpoint(vec![(504, "Retry-After: 0\r\n", String::new()); 5]);
        let error = format!("{:#}", Graphql::new(&url).unwrap().query("{ x }", serde_json::json!({})).unwrap_err());
        assert!(error.contains("504") && !error.contains("127.0.0.1"), "{error}");
        assert_eq!(answered.join().unwrap(), 5);
        // a failure the server reports inside its answer is asked again; an error in the query is not, nor a 500
        let lost = r#"{"errors":[{"message":"socket hang up","extensions":{"code":"INTERNAL_SERVER_ERROR"}}]}"#;
        let (url, answered) = endpoint(vec![(200, "Retry-After: 0\r\n", lost.into()), (200, "", r#"{"data":{"x":1}}"#.into())]);
        assert_eq!(Graphql::new(&url).unwrap().query("{ x }", serde_json::json!({})).unwrap()["x"], 1);
        assert_eq!(answered.join().unwrap(), 2);
        for (status, answer) in [(200, r#"{"errors":[{"message":"Cannot query field","extensions":{"code":"GRAPHQL_VALIDATION_FAILED"}}]}"#), (500, "")] {
            let (url, answered) = endpoint(vec![(status, "Retry-After: 0\r\n", answer.into())]);
            assert!(Graphql::new(&url).unwrap().query("{ x }", serde_json::json!({})).is_err());
            assert_eq!(answered.join().unwrap(), 1);
        }
    }

    /// A message's body as the elector answers a bid: `op` and a query id.
    fn answer(op: u32) -> serde_json::Value {
        let mut b = CellBuilder::new();
        b.store_u32(op).unwrap();
        b.store_u64(7).unwrap();
        serde_json::json!({"body": Boc::encode_base64(b.build().unwrap())})
    }

    /// The elector's transaction on a bid: aborted or not, and the messages it sent back.
    fn on_bid(aborted: bool, ops: &[u32]) -> serde_json::Value {
        serde_json::json!({"aborted": aborted, "out_messages": ops.iter().map(|op| answer(*op)).collect::<Vec<_>>()})
    }

    #[test]
    fn a_bid_counts_once_the_elector_kept_it() {
        assert!(kept(&on_bid(false, &[])).unwrap(), "kept, with no query id to confirm");
        assert!(kept(&on_bid(false, &[0xf374_484c])).unwrap(), "kept and confirmed");
        assert!(!kept(&on_bid(false, &[0xee6f_454c])).unwrap(), "sent back");
        assert!(!kept(&on_bid(true, &[])).unwrap(), "aborted");
        assert!(kept(&serde_json::Value::Null).is_err(), "a transaction the endpoint lacks");
    }

    #[test]
    fn a_copy_of_a_bid_the_elector_sent_back_names_nobody() {
        let key = HashBytes([9; 32]);
        let mut body = CellBuilder::new();
        body.store_u32(0x4e73_744b).unwrap();
        body.store_u64(1).unwrap();
        body.store_u256(&key).unwrap();
        let body = Boc::encode_base64(body.build().unwrap());
        let (owner, copier) = (format!("-1:{}", "a".repeat(64)), format!("-1:{}", "b".repeat(64)));
        let bid = |id: &str, src: &str, lt: &str, answer: serde_json::Value| {
            let signed = serde_json::json!({"in_message": {"msg_type": 1}});
            serde_json::json!({"id": id, "src": src, "body": body, "created_lt": lt, "dst_transaction": answer, "src_transaction": signed})
        };
        // the validator's bid, then a copy of it from another address, which the elector sends back
        let page = serde_json::json!({"data": {"messages": [bid("1", &owner, "0x10", on_bid(false, &[])), bid("2", &copier, "0x11", on_bid(false, &[0xee6f_454c]))]}});
        let (url, answered) = endpoint(vec![(200, "", page.to_string())]);
        let elector: StdAddr = format!("-1:{}", "3".repeat(64)).parse().unwrap();
        let bids = Graphql::new(&url).unwrap().bids(&elector, 1, 0, 2).unwrap();
        assert_eq!(bids, vec![Bid { key, chain: vec![owner.parse().unwrap()], started: true }]);
        assert_eq!(answered.join().unwrap(), 1);
    }

    #[test]
    fn a_bid_is_followed_back_to_the_wallet_that_set_it_off() {
        let mut body = CellBuilder::new();
        body.store_u32(0x4e73_744b).unwrap();
        body.store_u64(1).unwrap();
        body.store_u256(&HashBytes([9; 32])).unwrap();
        let body = Boc::encode_base64(body.build().unwrap());
        let address = |c: char| format!("-1:{}", c.to_string().repeat(64));
        // the chain behind a bid: each sender, back to a message of `last_type`
        let bid = |senders: &[char], last_type: u64| {
            let mut started_by = serde_json::json!({"msg_type": last_type});
            for sender in senders[1..].iter().rev() {
                started_by = serde_json::json!({"msg_type": 0, "src": address(*sender), "src_transaction": {"in_message": started_by}});
            }
            serde_json::json!({"id": "1", "src": address(senders[0]), "body": body, "dst_transaction": on_bid(false, &[]), "src_transaction": {"in_message": started_by}})
        };
        let named = |senders: &[char], last_type: u64| kept_bid(&bid(senders, last_type)).unwrap().map(|b| (b.wallet().clone(), b.chain.len(), b.started));
        // a wallet staking itself; a pool and its wallet; a DePool's proxy, the DePool and its wallet
        assert_eq!(named(&['a'], 1), Some((address('a').parse().unwrap(), 1, true)));
        assert_eq!(named(&['b', 'a'], 1), Some((address('a').parse().unwrap(), 2, true)));
        assert_eq!(named(&['c', 'd', 'a'], 1), Some((address('a').parse().unwrap(), 3, true)));
        // past three accounts, the sender names it
        assert_eq!(named(&['c', 'd', 'a'], 0), Some((address('c').parse().unwrap(), 3, false)));
        // a link the endpoint lacks stops the reading
        let mut gap = bid(&['b', 'a'], 1);
        gap["src_transaction"]["in_message"]["src_transaction"] = serde_json::Value::Null;
        assert!(kept_bid(&gap).is_err());
    }

    #[test]
    fn the_waits_double_or_follow_the_server() {
        let secs = |s| Some(Duration::from_secs(s));
        assert_eq!(busy_wait(None, 0), secs(2));
        assert_eq!(busy_wait(None, 3), secs(16));
        assert_eq!(busy_wait(None, 4), None);
        assert_eq!(busy_wait(Some("5"), 0), secs(5));
        assert_eq!(busy_wait(Some("3600"), 0), secs(60));
        assert_eq!(busy_wait(Some("Wed, 09 Dec 2026 07:28:00 GMT"), 1), secs(4));
    }

    #[test]
    fn a_failed_request_does_not_name_the_endpoint() {
        let (url, answered) = endpoint(vec![(500, "", String::new())]);
        let chain = Graphql::new(&url.replace("/graphql", "/0123SECRETPROJECTKEY/graphql")).unwrap();
        let error = format!("{:#}", chain.check_fresh().unwrap_err());
        assert!(!error.contains("SECRETPROJECTKEY") && !error.contains("127.0.0.1"), "{error}");
        assert_eq!(answered.join().unwrap(), 1);
    }
}
