//! Rounds and owners over any range of the chain: each validator set from the key block that installed it,
//! each key's owner from the bid that staked for it, and a DePool's two proxies shown as the DePool. Keys
//! change every election; the owner is what lasts.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail, ensure};
use tycho_types::abi::{AbiValue, Contract};
use tycho_types::models::{AnyAddr, StdAddr};
use tycho_types::prelude::*;

use super::count::Round;
use crate::config::ConfigAccount;
use crate::graphql::{Graphql, KeySet};

/// The one getter of a DePool this reads (DePool.sol `getDePoolInfo`), for its proxies.
static DEPOOL: LazyLock<Contract> = LazyLock::new(|| {
    serde_json::from_str(
        r#"{"ABI version": 2, "version": "2.2", "header": ["time", "expire"], "functions": [{"name": "getDePoolInfo", "inputs": [],
            "outputs": [{"name": "poolClosed", "type": "bool"}, {"name": "minStake", "type": "uint64"}, {"name": "validatorAssurance", "type": "uint64"},
            {"name": "participantRewardFraction", "type": "uint8"}, {"name": "validatorRewardFraction", "type": "uint8"},
            {"name": "balanceThreshold", "type": "uint64"}, {"name": "validatorWallet", "type": "address"}, {"name": "proxies", "type": "address[]"},
            {"name": "stakeFee", "type": "uint64"}, {"name": "retOrReinvFee", "type": "uint64"}, {"name": "proxyFee", "type": "uint64"}]}],
            "events": [], "data": [], "fields": []}"#,
    )
    .expect("the DePool ABI parses")
});

/// The one getter of a DePool's proxy this reads (DePoolProxy.sol `getProxyInfo`).
static PROXY: LazyLock<Contract> = LazyLock::new(|| {
    serde_json::from_str(
        r#"{"ABI version": 2, "version": "2.2", "header": ["time"], "functions": [{"name": "getProxyInfo", "inputs": [],
            "outputs": [{"name": "depool", "type": "address"}, {"name": "minBalance", "type": "uint64"}]}],
            "events": [], "data": [], "fields": []}"#,
    )
    .expect("the proxy ABI parses")
});

/// A round of the chain's history, with what its election went by.
pub struct Past {
    pub round: Round,
    /// how long before the set's start its elections opened (param 15)
    pub elections_start_before: u32,
    /// the smallest stake the elector took (param 17)
    pub min_stake: u128,
}

/// The rounds that overlap `from..to`, oldest first: each from the key block that installed its set to the
/// one that installed the next. `elected_for` is a round's planned length: the key blocks are read from two
/// rounds before `from`, so that the set validating at `from` is seen being installed.
pub fn rounds(chain: &Graphql, elected_for: u32, from: u32, to: u32) -> Result<Vec<Past>> {
    installed(chain.key_sets(from.saturating_sub(2 * elected_for), to)?, from, to)
}

/// The rounds the key blocks `key_sets` show, oldest first, that overlap `from..to`: a set's round starts at the
/// first key block that holds it.
fn installed(key_sets: Vec<KeySet>, from: u32, to: u32) -> Result<Vec<Past>> {
    let mut installed: Vec<KeySet> = Vec::new();
    for key_set in key_sets {
        if installed.last().is_none_or(|last| last.set.utime_since != key_set.set.utime_since) {
            installed.push(key_set);
        }
    }
    let ends: Vec<Option<u32>> = installed.iter().skip(1).map(|s| Some(s.time)).chain([None]).collect();
    let rounds: Vec<Past> = installed
        .into_iter()
        .zip(ends)
        .filter(|(s, end)| s.time < to && end.is_none_or(|end| end > from))
        .map(|(s, end)| Past {
            round: Round { start: s.time, end, set: s.set },
            elections_start_before: s.elections_start_before,
            min_stake: s.min_stake,
        })
        .collect();
    ensure!(!rounds.is_empty(), "the endpoint holds no key block that installed a validator set for this interval");
    Ok(rounds)
}

/// Who staked for the keys of `rounds`, and the DePool each proxy among them serves.
#[derive(Default)]
pub struct Owners {
    /// each key's owner, a DePool's proxies shown as the DePool
    pub of: HashMap<HashBytes, StdAddr>,
    /// proxy → DePool
    pub depools: HashMap<StdAddr, StdAddr>,
}

/// Where the bids of the rounds' elections are: from an hour before the first one opened to the last set's
/// start; and the smallest stake any of them took.
pub fn bid_window(rounds: &[Past]) -> (u32, u32, u128) {
    let open = rounds.iter().map(|p| p.round.set.utime_since.saturating_sub(p.elections_start_before.saturating_add(3_600))).min().unwrap_or(0);
    let last = rounds.iter().map(|p| p.round.set.utime_since).max().unwrap_or(0);
    (open, last, rounds.iter().map(|p| p.min_stake).min().unwrap_or(0))
}

/// Each key's owner, from every bid the elector received over the rounds, in one pass: the sender of the bid that
/// names it. For the table, which needs every validator's.
pub fn owners(chain: &Graphql, cfg: &ConfigAccount, rounds: &[Past]) -> Result<Owners> {
    let (from, to, min_stake) = bid_window(rounds);
    let keys: HashSet<HashBytes> = rounds.iter().flat_map(|p| p.round.set.list.iter().map(|v| v.public_key)).collect();
    crate::progress::doing("the bids");
    let mut of: HashMap<HashBytes, StdAddr> =
        chain.bids(&cfg.elector_address()?, min_stake, from, to, None)?.into_iter().filter(|(key, _)| keys.contains(key)).collect();
    let mut staking: Vec<StdAddr> = of.values().cloned().collect();
    staking.sort_by_key(|a| a.to_string());
    staking.dedup();
    // their pages are known only now: a DePool stakes through two proxies
    crate::progress::add(staking.len().div_ceil(crate::graphql::PAGE));
    crate::progress::doing("the DePool proxies");
    let depools = depools(chain, cfg, &staking)?;
    for owner in of.values_mut() {
        if let Some(depool) = depools.get(owner) {
            *owner = depool.clone();
        }
    }
    Ok(Owners { of, depools })
}

/// One owner's keys over the rounds, from only the bids its staking addresses sent: about one read per 50 rounds.
pub fn owners_of(chain: &Graphql, cfg: &ConfigAccount, rounds: &[Past], owner: &StdAddr, staking: &[StdAddr]) -> Result<Owners> {
    let (from, to, min_stake) = bid_window(rounds);
    let keys: HashSet<HashBytes> = rounds.iter().flat_map(|p| p.round.set.list.iter().map(|v| v.public_key)).collect();
    let of = chain
        .bids(&cfg.elector_address()?, min_stake, from, to, Some(staking))?
        .into_iter()
        .filter(|(key, _)| keys.contains(key))
        .map(|(key, _)| (key, owner.clone()))
        .collect();
    let depools = staking.iter().filter(|a| *a != owner).map(|a| (a.clone(), owner.clone())).collect();
    Ok(Owners { of, depools })
}

/// The owner an address that staked stands for, and the addresses that owner stakes from: a DePool for one of its
/// proxies, or a DePool given itself, with its two proxies; any other address alone.
pub fn staking_of(chain: &Graphql, cfg: &ConfigAccount, address: &StdAddr) -> Result<(StdAddr, Vec<StdAddr>)> {
    let owner = depools(chain, cfg, std::slice::from_ref(address))?.remove(address).unwrap_or_else(|| address.clone());
    let proxies = proxies_of(chain, cfg, &owner)?;
    Ok(match proxies {
        Some(proxies) if !proxies.is_empty() => (owner, proxies),
        _ => (owner, vec![address.clone()]),
    })
}

/// The proxies a DePool stakes through, by its getter; `None` for any other account.
pub fn proxies_of(chain: &Graphql, cfg: &ConfigAccount, depool: &StdAddr) -> Result<Option<Vec<StdAddr>>> {
    let Some(account) = chain.account(depool)? else { return Ok(None) };
    let Some(f) = DEPOOL.functions.get("getDePoolInfo") else { return Ok(None) };
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let now = (time / 1000) as u32;
    let Ok((_, message)) = f.encode_external(&[]).with_time(time).with_expire_at(now + 60).build_message_without_signature(depool) else { return Ok(None) };
    let Ok(bodies) = crate::emulate::run_getter(cfg, &account, &CellBuilder::build_from(message)?, now) else { return Ok(None) };
    let Some(body) = bodies.first() else { return Ok(None) };
    let Ok(values) = f.decode_output(body.as_slice()?) else { return Ok(None) };
    let Some(AbiValue::Array(_, items)) = values.into_iter().find(|v| &*v.name == "proxies").map(|v| v.value) else { return Ok(None) };
    Ok(Some(
        items
            .into_iter()
            .filter_map(|item| match item {
                AbiValue::Address(address) => match *address {
                    AnyAddr::Std(proxy) => Some(proxy),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
    ))
}

/// The DePool each proxy among `addrs` serves: the addresses that answer a DePool proxy's getter.
pub fn depools(chain: &Graphql, cfg: &ConfigAccount, addrs: &[StdAddr]) -> Result<HashMap<StdAddr, StdAddr>> {
    let mut wanted = addrs.to_vec();
    wanted.sort_by_key(|a| a.to_string());
    wanted.dedup();
    let mut depools = HashMap::new();
    for (address, account) in chain.accounts(&wanted)? {
        if let Some(depool) = depool_of(cfg, &address, &account) {
            depools.insert(address, depool);
        }
    }
    Ok(depools)
}

/// The DePool a proxy serves, by its getter; `None` for any other account.
fn depool_of(cfg: &ConfigAccount, proxy: &StdAddr, account: &Cell) -> Option<StdAddr> {
    let f = PROXY.functions.get("getProxyInfo")?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    let now = (time / 1000) as u32;
    let (_, message) = f.encode_external(&[]).with_time(time).with_expire_at(now + 60).build_message_without_signature(proxy).ok()?;
    let bodies = crate::emulate::run_getter(cfg, account, &CellBuilder::build_from(message).ok()?, now).ok()?;
    let values = f.decode_output(bodies.first()?.as_slice().ok()?).ok()?;
    match &values.first()?.value {
        AbiValue::Address(address) => match address.as_ref() {
            AnyAddr::Std(depool) => Some(depool.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Whose blocks to count: an owner, followed across its keys, or one key whose owner is not known.
#[derive(Clone, PartialEq)]
pub enum Whose {
    Owner(StdAddr),
    Key(HashBytes),
}

impl Whose {
    /// `--validator` for one validator, in as few reads as it takes, with the addresses its owner stakes from: an
    /// address, a proxy standing for its DePool; the start of an address, among the newest round's owners; a key or
    /// its start, named by its own election's bids, or followed alone where no bid names it.
    pub fn resolve(text: &str, chain: &Graphql, cfg: &ConfigAccount, rounds: &[Past]) -> Result<(Self, Vec<StdAddr>)> {
        let text = text.trim();
        if text.contains(':') {
            let address = match text.parse::<StdAddr>() {
                Ok(address) => address,
                Err(_) => {
                    let newest = owners(chain, cfg, std::slice::from_ref(rounds.last().expect("rounds() gives one at least")))?;
                    address_start(text, newest.of.values().chain(newest.depools.keys()))?
                }
            };
            let (owner, staking) = staking_of(chain, cfg, &address)?;
            return Ok((Whose::Owner(owner), staking));
        }
        let (key, round) = key_in(text, rounds)?;
        match owners(chain, cfg, std::slice::from_ref(&rounds[round]))?.of.get(&key) {
            Some(owner) => {
                let (owner, staking) = staking_of(chain, cfg, owner)?;
                Ok((Whose::Owner(owner), staking))
            }
            None => Ok((Whose::Key(key), vec![])),
        }
    }

    /// The owner `owners` names for `key`, else the key itself.
    pub fn of(key: &HashBytes, owners: &Owners) -> Self {
        owners.of.get(key).map_or(Whose::Key(*key), |owner| Whose::Owner(owner.clone()))
    }

    /// How the table names it: an address's workchain and first 8 hex digits, or a key's first 8.
    pub fn short(&self) -> String {
        match self {
            Whose::Owner(address) => format!("{}:{}", address.workchain, &address.address.to_string()[..8]),
            Whose::Key(key) => format!("key {}", &key.to_string()[..8]),
        }
    }

    /// Whether `key` is one of the keys counted.
    pub fn holds(&self, key: &HashBytes, owners: &Owners) -> bool {
        match self {
            Whose::Owner(owner) => owners.of.get(key) == Some(owner),
            Whose::Key(wanted) => key == wanted,
        }
    }
}

/// The one key of `rounds`' sets that starts with `text`, and the newest round that holds it.
fn key_in(text: &str, rounds: &[Past]) -> Result<(HashBytes, usize)> {
    let wanted = text.trim().trim_start_matches("0x").to_ascii_lowercase();
    ensure!(
        wanted.len() >= 8 && wanted.len() <= 64 && wanted.chars().all(|c| c.is_ascii_hexdigit()),
        "--validator is an address, or a public key or its first 8 hex digits or more"
    );
    let mut keys: Vec<(HashBytes, usize)> = rounds
        .iter()
        .enumerate()
        .flat_map(|(r, p)| p.round.set.list.iter().map(move |v| (v.public_key, r)))
        .filter(|(key, _)| hex::encode(key.as_array()).starts_with(&wanted))
        .collect();
    keys.sort();
    keys.dedup_by_key(|(key, _)| *key);
    match keys.as_slice() {
        [one] => Ok(*one),
        [] => bail!("no validator of this interval has a key starting with {wanted}"),
        _ => bail!("{} keys of this interval start with {wanted}: give more of it", keys.len()),
    }
}

/// The one of `addresses` that starts with `text`: 8 hex digits or more after the workchain.
fn address_start<'a>(text: &str, addresses: impl Iterator<Item = &'a StdAddr>) -> Result<StdAddr> {
    let hex = text.split_once(':').map_or("", |(_, hex)| hex);
    ensure!(hex.len() >= 8 && hex.chars().all(|c| c.is_ascii_hexdigit()), "{text} is not an address, nor its start with 8 hex digits or more");
    let wanted = text.to_ascii_lowercase();
    let mut found: Vec<StdAddr> = addresses.filter(|a| a.to_string().starts_with(&wanted)).cloned().collect();
    found.sort_by_key(|a| a.to_string());
    found.dedup();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no validator of the newest round stakes from an address starting with {text}: give the whole address"),
        _ => bail!("{} addresses of the newest round start with {text}: give more of it", found.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphql::key_set;

    /// A key block as the endpoint answers it, holding the set that starts at `since` with `keys` of weight 1.
    fn block(seq_no: u32, time: u32, since: u32, keys: &[u8]) -> KeySet {
        let list: Vec<_> = keys.iter().map(|k| serde_json::json!({"public_key": hex::encode([*k; 32]), "weight": "1"})).collect();
        key_set(&serde_json::json!({
            "seq_no": seq_no, "gen_utime": time,
            "master": {"config": {
                "p15": {"elections_start_before": 32768}, "p17": {"min_stake": "10000000000000"},
                "p34": {"utime_since": since, "utime_until": since + 65536, "main": keys.len(), "total_weight": keys.len().to_string(), "list": list}
            }}
        }))
        .unwrap()
    }

    #[test]
    fn a_round_runs_from_the_key_block_that_installs_its_set_to_the_next() {
        // the set of 1000 is seen in three key blocks; the one of 2000 is installed 3 s late, by block 20
        let sets = vec![block(5, 1001, 1000, &[1]), block(9, 1500, 1000, &[1]), block(20, 2003, 2000, &[2]), block(30, 2900, 2000, &[2])];
        let all = installed(sets, 1200, 3000).unwrap();
        assert_eq!(all.iter().map(|p| (p.round.start, p.round.end)).collect::<Vec<_>>(), vec![(1001, Some(2003)), (2003, None)]);
        assert_eq!(all[0].min_stake, 10_000_000_000_000);
        assert_eq!(all[0].elections_start_before, 32_768);
        // a range inside one round has that round only
        let sets = vec![block(5, 1001, 1000, &[1]), block(20, 2003, 2000, &[2])];
        assert_eq!(installed(sets, 2100, 2200).unwrap().len(), 1);
        assert!(installed(vec![], 2100, 2200).is_err());
    }

    #[test]
    fn a_bid_names_its_key() {
        let mut bid = CellBuilder::new();
        bid.store_u32(0x4e73_744b).unwrap();
        bid.store_u64(7).unwrap();
        bid.store_u256(&HashBytes([9; 32])).unwrap();
        bid.store_u32(1_796_726_796).unwrap();
        assert_eq!(crate::graphql::bid_key(&bid.build().unwrap()).unwrap(), Some(HashBytes([9; 32])));
        let mut other = CellBuilder::new();
        other.store_u32(0x4765_7424).unwrap();
        other.store_u64(7).unwrap();
        assert_eq!(crate::graphql::bid_key(&other.build().unwrap()).unwrap(), None);
    }

    #[test]
    fn the_validator_is_found_by_its_key_or_the_start_of_its_address() {
        let rounds = installed(vec![block(5, 1001, 1000, &[1, 2]), block(20, 2003, 2000, &[3, 4])], 1200, 3000).unwrap();
        // a key or its start, with the newest round that holds it
        assert_eq!(key_in("01010101", &rounds).unwrap(), (HashBytes([1; 32]), 0));
        assert_eq!(key_in(&hex::encode([4u8; 32]), &rounds).unwrap(), (HashBytes([4; 32]), 1));
        for (text, refused) in [
            ("0505050505", "no validator of this interval has a key starting with 0505050505"),
            ("0101", "--validator is an address, or a public key or its first 8 hex digits or more"),
        ] {
            assert_eq!(key_in(text, &rounds).err().unwrap().to_string(), refused);
        }
        // the start of an address, as the table shows it
        let (wallet, depool): (StdAddr, StdAddr) = (format!("-1:{}", "a".repeat(64)).parse().unwrap(), format!("0:{}", "c".repeat(64)).parse().unwrap());
        let known = [wallet.clone(), depool.clone()];
        assert!(address_start("-1:aaaaaaaa", known.iter()).unwrap() == wallet);
        assert_eq!(address_start("-1:aaaa", known.iter()).err().unwrap().to_string(), "-1:aaaa is not an address, nor its start with 8 hex digits or more");
        assert_eq!(
            address_start("0:dddddddd", known.iter()).err().unwrap().to_string(),
            "no validator of the newest round stakes from an address starting with 0:dddddddd: give the whole address"
        );
        // an owner holds its keys of every round; a key no bid names is followed alone
        let owners = Owners { of: HashMap::from([(HashBytes([1; 32]), wallet.clone()), (HashBytes([3; 32]), wallet.clone())]), depools: HashMap::new() };
        assert!(Whose::Owner(wallet.clone()).holds(&HashBytes([3; 32]), &owners) && !Whose::Owner(wallet.clone()).holds(&HashBytes([2; 32]), &owners));
        assert!(Whose::Key(HashBytes([4; 32])).holds(&HashBytes([4; 32]), &owners));
        assert_eq!(Whose::Owner(wallet).short(), "-1:aaaaaaaa");
        assert_eq!(Whose::Key(HashBytes([4; 32])).short(), "key 04040404");
    }
}
