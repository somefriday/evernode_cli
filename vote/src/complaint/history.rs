//! Rounds and validators over any range of the chain: each validator set from the key block that installed it, and
//! each key's validator from the bid the elector kept for it. A validator is named by its wallet, the account whose
//! own external message set the bid off: a wallet that stakes itself, a pool's validator wallet, or a DePool's
//! (`Bid::wallet`). Keys change every election; the wallet is what lasts.

use std::collections::HashMap;

use anyhow::{Result, bail, ensure};
use ever_block::UInt256;
use tycho_types::models::StdAddr;
use tycho_types::prelude::*;

use super::count::Round;
use crate::config::ConfigAccount;
use crate::elector::storage::{self, Storage};
use crate::graphql::{Bid, Graphql, KeySet};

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

/// Where bids are read: from `from` to `to`, of `min_stake` or more.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub from: u32,
    pub to: u32,
    pub min_stake: u128,
}

/// Where the bids of the rounds' elections are: from an hour before the first one opened to the last set's start, of
/// the smallest stake any of them took.
pub fn bid_window(rounds: &[Past]) -> Window {
    let from = rounds.iter().map(|p| p.round.set.utime_since.saturating_sub(p.elections_start_before.saturating_add(3_600))).min().unwrap_or(0);
    let to = rounds.iter().map(|p| p.round.set.utime_since).max().unwrap_or(0);
    Window { from, to, min_stake: rounds.iter().map(|p| p.min_stake).min().unwrap_or(0) }
}

/// Where the bids of the elections whose stakes the elector holds are, of param 17's minimum stake; none while it
/// holds no stake.
pub fn held_window(cfg: &ConfigAccount, storage: &Storage) -> Result<Option<Window>> {
    let ids = || storage.past.iter().map(|e| e.id);
    let (Some(first), Some(last)) = (ids().min(), ids().max()) else { return Ok(None) };
    let from = first.saturating_sub(cfg.election_timing()?.start_before.saturating_add(3_600));
    Ok(Some(Window { from, to: last, min_stake: cfg.min_stake()? }))
}

/// `windows` in order, those that overlap made one.
pub fn merged(mut windows: Vec<Window>) -> Vec<Window> {
    windows.sort_by_key(|w| w.from);
    let mut merged: Vec<Window> = Vec::new();
    for w in windows {
        match merged.last_mut() {
            Some(last) if w.from <= last.to => *last = Window { from: last.from, to: last.to.max(w.to), min_stake: last.min_stake.min(w.min_stake) },
            _ => merged.push(w),
        }
    }
    merged
}

/// The wallets behind keys, by the bids the elector kept.
#[derive(Default)]
pub struct Wallets {
    /// each key's wallet
    of: HashMap<HashBytes, StdAddr>,
    /// each account a bid passed through, the wallet itself among them, with its wallet
    through: HashMap<StdAddr, StdAddr>,
}

impl Wallets {
    /// The wallets behind every bid the elector kept in `windows`.
    pub fn read(chain: &Graphql, cfg: &ConfigAccount, windows: &[Window]) -> Result<Self> {
        crate::progress::doing("the bids");
        let elector = cfg.elector_address()?;
        let mut wallets = Wallets::default();
        for w in windows {
            chain.bids(&elector, w.min_stake, w.from, w.to)?.into_iter().for_each(|bid| wallets.add(bid));
        }
        Ok(wallets)
    }

    /// The wallets behind the stakes the elector holds, by the bids of its elections.
    pub fn held(chain: &Graphql, cfg: &ConfigAccount, storage: &Storage) -> Result<Self> {
        Self::read(chain, cfg, &held_window(cfg, storage)?.into_iter().collect::<Vec<_>>())
    }

    fn add(&mut self, bid: Bid) {
        let wallet = bid.wallet().clone();
        self.through.extend(bid.chain.into_iter().map(|account| (account, wallet.clone())));
        self.of.insert(bid.key, wallet);
    }

    /// The wallet behind `key`.
    pub fn of(&self, key: &HashBytes) -> Option<&StdAddr> {
        self.of.get(key)
    }

    /// The wallet `text` names: a wallet, an account a bid passed through (a pool, a DePool or its proxy), or the
    /// start of one, 8 hex digits or more after the workchain; a whole address no bid passed through is taken as a
    /// wallet.
    pub fn named(&self, text: &str) -> Result<StdAddr> {
        if let Ok(address) = text.parse::<StdAddr>() {
            return Ok(self.through.get(&address).cloned().unwrap_or(address));
        }
        let hex = text.split_once(':').map_or("", |(_, hex)| hex);
        ensure!(hex.len() >= 8 && hex.chars().all(|c| c.is_ascii_hexdigit()), "{text} is not an address, nor its start with 8 hex digits or more");
        let wanted = text.to_ascii_lowercase();
        let mut found: Vec<&StdAddr> = self.through.iter().filter(|(account, _)| account.to_string().starts_with(&wanted)).map(|(_, wallet)| wallet).collect();
        found.sort_by_key(|wallet| wallet.to_string());
        found.dedup();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => bail!("no bid read came through an address starting with {text}: give the whole address"),
            _ => bail!("{} validators have an address starting with {text}: give more of it", found.len()),
        }
    }
}

/// The newest stake the elector holds of `whose`: its election, key and frozen stake; of two in one election, the
/// greater key's.
pub fn newest_stake<'a>(storage: &'a Storage, whose: &Whose, wallets: &Wallets) -> Option<(&'a storage::Past, &'a UInt256, &'a storage::Frozen)> {
    storage
        .past
        .iter()
        .flat_map(|e| e.frozen.iter().map(move |(key, frozen)| (e, key, frozen)))
        .filter(|(_, key, _)| whose.holds(&HashBytes(*key.as_slice()), wallets))
        .max_by_key(|(e, key, _)| (e.id, *key))
}

/// Whose blocks to count: a wallet, followed across its keys, or one key whose wallet is not known.
#[derive(Clone, Debug, PartialEq)]
pub enum Whose {
    Wallet(StdAddr),
    Key(HashBytes),
}

impl Whose {
    /// `--validator` of `complaint count`: a wallet, an account its bids passed through, or the start of one, by the
    /// bids of the newest round's election (`Wallets::named`); a key or its start, named by its own election's bids,
    /// or followed alone where none names it.
    pub fn resolve(text: &str, chain: &Graphql, cfg: &ConfigAccount, rounds: &[Past]) -> Result<Self> {
        let text = text.trim();
        let bids_of = |round: &Past| Wallets::read(chain, cfg, &[bid_window(std::slice::from_ref(round))]);
        if text.contains(':') {
            return Ok(Whose::Wallet(bids_of(rounds.last().expect("rounds() gives one at least"))?.named(text)?));
        }
        let (key, round) = key_in(text, rounds)?;
        Ok(Whose::of(&key, &bids_of(&rounds[round])?))
    }

    /// The wallet `wallets` names for `key`, else the key itself.
    pub fn of(key: &HashBytes, wallets: &Wallets) -> Self {
        wallets.of(key).map_or(Whose::Key(*key), |wallet| Whose::Wallet(wallet.clone()))
    }

    /// How the table names it: a wallet's workchain and first 8 hex digits, or a key's first 8.
    pub fn short(&self) -> String {
        match self {
            Whose::Wallet(wallet) => format!("{}:{}", wallet.workchain, &wallet.address.to_string()[..8]),
            Whose::Key(key) => format!("key {}", &key.to_string()[..8]),
        }
    }

    /// Whether `key` is one of the keys counted.
    pub fn holds(&self, key: &HashBytes, wallets: &Wallets) -> bool {
        match self {
            Whose::Wallet(wallet) => wallets.of(key) == Some(wallet),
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

    fn address(workchain: i8, c: char) -> StdAddr {
        format!("{workchain}:{}", c.to_string().repeat(64)).parse().unwrap()
    }

    /// Wallets from bids: each a key, and its chain from the sender back to the wallet.
    fn wallets(bids: &[(u8, &[StdAddr])]) -> Wallets {
        let mut wallets = Wallets::default();
        for (key, chain) in bids {
            wallets.add(Bid { key: HashBytes([*key; 32]), chain: chain.to_vec(), started: true });
        }
        wallets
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
    fn windows_that_overlap_are_read_as_one() {
        let w = |from, to, min_stake| Window { from, to, min_stake };
        assert_eq!(merged(vec![w(50, 90, 7), w(10, 60, 5), w(100, 120, 5)]), vec![w(10, 90, 5), w(100, 120, 5)]);
    }

    #[test]
    fn the_validator_is_found_by_its_wallet_an_account_its_bids_passed_or_its_key() {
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
        // a wallet staking itself; a DePool's proxy, the DePool and its wallet in the basechain
        let (own, proxy, depool, wallet) = (address(-1, 'a'), address(-1, 'b'), address(0, 'c'), address(0, 'e'));
        let known = wallets(&[(1, std::slice::from_ref(&own)), (3, &[proxy.clone(), depool.clone(), wallet.clone()])]);
        assert_eq!(known.named("-1:aaaaaaaa").unwrap(), own);
        assert_eq!(known.named(&depool.to_string()).unwrap(), wallet);
        assert_eq!(known.named("-1:bbbbbbbb").unwrap(), wallet);
        assert_eq!(known.named("0:eeeeeeee").unwrap(), wallet);
        // a whole address no bid passed through is taken as a wallet
        assert_eq!(known.named(&address(0, 'f').to_string()).unwrap(), address(0, 'f'));
        assert_eq!(known.named("-1:aaaa").err().unwrap().to_string(), "-1:aaaa is not an address, nor its start with 8 hex digits or more");
        assert_eq!(known.named("0:dddddddd").err().unwrap().to_string(), "no bid read came through an address starting with 0:dddddddd: give the whole address");
        // a wallet holds its keys of every round; a key no bid names is followed alone
        assert!(Whose::Wallet(wallet.clone()).holds(&HashBytes([3; 32]), &known) && !Whose::Wallet(wallet.clone()).holds(&HashBytes([1; 32]), &known));
        assert_eq!(Whose::of(&HashBytes([4; 32]), &known), Whose::Key(HashBytes([4; 32])));
        assert!(Whose::Key(HashBytes([4; 32])).holds(&HashBytes([4; 32]), &known));
        assert_eq!(Whose::Wallet(wallet).short(), "0:eeeeeeee");
        assert_eq!(Whose::Key(HashBytes([4; 32])).short(), "key 04040404");
    }

    #[test]
    fn a_wallet_is_fined_on_its_newest_stake_and_a_key_on_its_own() {
        let stake = |key: u8| (UInt256::from([key; 32]), storage::Frozen { addr: UInt256::from([key; 32]), stake: key as u128 });
        let election = |id: u32, keys: &[u8]| storage::Past {
            id,
            unfreeze_at: 0,
            frozen: keys.iter().map(|k| stake(*k)).collect(),
            total_stake: 0,
            bonuses: 0,
            complaints: vec![],
        };
        let storage = Storage { elect: None, credits: HashMap::new(), past: vec![election(1000, &[1, 2]), election(2000, &[3, 4])], grams: 0, active_id: 2000 };
        // the wallet bid for 1 through pool A and for 3 through pool B; 4 is another validator's
        let (pool_a, pool_b, wallet) = (address(-1, 'a'), address(-1, 'b'), address(-1, 'e'));
        let known = wallets(&[(1, &[pool_a, wallet.clone()]), (3, &[pool_b, wallet.clone()]), (4, &[address(-1, 'f')])]);
        let fined = |whose: &Whose| newest_stake(&storage, whose, &known).map(|(e, key, _)| (e.id, key.clone()));
        assert_eq!(fined(&Whose::Wallet(wallet)), Some((2000, UInt256::from([3; 32]))));
        assert_eq!(fined(&Whose::Key(HashBytes([1; 32]))), Some((1000, UInt256::from([1; 32]))));
        assert_eq!(fined(&Whose::Wallet(address(0, 'c'))), None);
    }
}
