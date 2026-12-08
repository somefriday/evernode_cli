//! Rounds and owners over any range of the chain: each validator set from the key block that installed it,
//! each key's owner from the bid that staked for it, and a DePool's two proxies shown as the DePool. Keys
//! change every election; the owner is what lasts.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail, ensure};
use tycho_types::abi::{AbiValue, Contract};
use tycho_types::models::{AnyAddr, StdAddr};
use tycho_types::prelude::*;

use super::count::Round;
use crate::config::ConfigAccount;
use crate::graphql::{Graphql, KeySet};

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
pub struct Owners {
    /// each key's owner, a DePool's proxies shown as the DePool
    pub of: HashMap<HashBytes, StdAddr>,
    /// proxy → DePool
    pub depools: HashMap<StdAddr, StdAddr>,
}

/// Each key's owner, from the bids its election received: the sender of the bid that names it.
pub fn owners(chain: &Graphql, cfg: &ConfigAccount, rounds: &[Past]) -> Result<Owners> {
    let elector = cfg.elector_address()?;
    let mut of = HashMap::new();
    for past in rounds {
        let election = past.round.set.utime_since;
        // the election ran before its set's start: from its opening, with an hour's slack, to the start
        let open = election.saturating_sub(past.elections_start_before.saturating_add(3_600));
        for (key, sender) in chain.bids(&elector, past.min_stake, open, election)? {
            if past.round.set.list.iter().any(|v| v.public_key == key) {
                of.insert(key, sender);
            }
        }
    }
    let staking: Vec<StdAddr> = of.values().cloned().collect();
    let depools = depools(chain, cfg, &staking)?;
    for owner in of.values_mut() {
        if let Some(depool) = depools.get(owner) {
            *owner = depool.clone();
        }
    }
    Ok(Owners { of, depools })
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
    /// `--validator`: an address (a DePool's or one of its proxies'), or a key or its first 8 hex digits or more,
    /// which names its owner where the bids show one.
    pub fn find(text: &str, rounds: &[Past], owners: &Owners) -> Result<Self> {
        let text = text.trim();
        if let Some((_, hex)) = text.split_once(':') {
            let address = match text.parse::<StdAddr>() {
                Ok(address) => owners.depools.get(&address).cloned().unwrap_or(address),
                Err(_) => {
                    // the start of an address, as the table shows it
                    ensure!(hex.len() >= 8 && hex.chars().all(|c| c.is_ascii_hexdigit()), "{text} is not an address, nor its start with 8 hex digits or more");
                    let wanted = text.to_ascii_lowercase();
                    let mut found: Vec<StdAddr> = owners.of.values().filter(|o| o.to_string().starts_with(&wanted)).cloned().collect();
                    found.sort_by_key(|a| a.to_string());
                    found.dedup();
                    match found.as_slice() {
                        [one] => one.clone(),
                        [] => bail!("no validator of this interval stakes from an address starting with {text}"),
                        _ => bail!("{} addresses of this interval start with {text}: give more of it", found.len()),
                    }
                }
            };
            ensure!(owners.of.values().any(|owner| *owner == address), "{address} staked for no validator of this interval");
            return Ok(Whose::Owner(address));
        }
        let wanted = text.trim_start_matches("0x").to_ascii_lowercase();
        ensure!(
            wanted.len() >= 8 && wanted.len() <= 64 && wanted.chars().all(|c| c.is_ascii_hexdigit()),
            "--validator is an address, or a public key or its first 8 hex digits or more"
        );
        let mut keys: Vec<HashBytes> = rounds
            .iter()
            .flat_map(|p| p.round.set.list.iter().map(|v| v.public_key))
            .filter(|key| hex::encode(key.as_array()).starts_with(&wanted))
            .collect();
        keys.sort();
        keys.dedup();
        let key = match keys.as_slice() {
            [key] => *key,
            [] => bail!("no validator of this interval has a key starting with {wanted}"),
            _ => bail!("{} keys of this interval start with {wanted}: give more of it", keys.len()),
        };
        Ok(owners.of.get(&key).map_or(Whose::Key(key), |owner| Whose::Owner(owner.clone())))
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
    fn the_validator_is_found_by_address_or_by_key() {
        let rounds = installed(vec![block(5, 1001, 1000, &[1, 2]), block(20, 2003, 2000, &[3, 4])], 1200, 3000).unwrap();
        let (wallet, proxy, depool): (StdAddr, StdAddr, StdAddr) =
            (format!("-1:{}", "a".repeat(64)).parse().unwrap(), format!("-1:{}", "b".repeat(64)).parse().unwrap(), format!("0:{}", "c".repeat(64)).parse().unwrap());
        let owners = Owners {
            of: HashMap::from([(HashBytes([1; 32]), wallet.clone()), (HashBytes([3; 32]), wallet.clone()), (HashBytes([2; 32]), depool.clone())]),
            depools: HashMap::from([(proxy.clone(), depool.clone())]),
        };
        let found = |text: &str| Whose::find(text, &rounds, &owners);
        // a key names its owner, which holds its keys of every round
        let whose = found("01010101").unwrap();
        assert!(whose == Whose::Owner(wallet.clone()));
        assert!(whose.holds(&HashBytes([3; 32]), &owners) && !whose.holds(&HashBytes([2; 32]), &owners));
        // a proxy stands for its DePool
        assert!(found(&proxy.to_string()).unwrap() == Whose::Owner(depool));
        // a key no bid names is followed alone
        assert!(found(&hex::encode([4u8; 32])).unwrap() == Whose::Key(HashBytes([4; 32])));
        for (text, refused) in [
            ("0505050505", "no validator of this interval has a key starting with 0505050505"),
            ("0101", "--validator is an address, or a public key or its first 8 hex digits or more"),
        ] {
            assert_eq!(found(text).err().unwrap().to_string(), refused);
        }
        let stranger = format!("-1:{}", "d".repeat(64));
        assert!(found(&stranger).err().unwrap().to_string().ends_with("staked for no validator of this interval"));
        // the start of an address, as the table shows it
        assert!(found("-1:aaaaaaaa").unwrap() == Whose::Owner(wallet.clone()));
        assert_eq!(Whose::Owner(wallet).short(), "-1:aaaaaaaa");
        assert_eq!(Whose::Key(HashBytes([4; 32])).short(), "key 04040404");
        assert_eq!(found("-1:aaaa").err().unwrap().to_string(), "-1:aaaa is not an address, nor its start with 8 hex digits or more");
        assert_eq!(found("0:dddddddd").err().unwrap().to_string(), "no validator of this interval stakes from an address starting with 0:dddddddd");
    }
}
