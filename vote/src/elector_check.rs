//! `check-elector`: is a proposal the elector code checked here, and which elector does it replace?
//!
//! One line per check, PASS or FAIL. The candidate is the code as evernode compiled it. The proposal is
//! simulated locally from that code with `propose`'s own `Change::plan`, and its hash must be the one given.
//! The baseline is the elector the network runs now, read with the config from a node's own state through
//! its console, or through the endpoint, and trusted as it is: no hash is pinned for it, since the network's
//! elector changes with every upgrade.

use anyhow::{Context, Result, bail};
use tycho_types::models::{AccountState, OptionalAccount};
use tycho_types::prelude::*;

use crate::config::{ConfigAccount, Proposal};
use crate::node::Net;
use crate::proposal::{self, Allow, Change, IfHash};
use crate::short;

/// Where the console writes the accounts it reads, inside the node's container.
const CONFIG_FILE: &str = "/tmp/evernode-vote-config.boc";
const ELECTOR_FILE: &str = "/tmp/evernode-vote-elector.boc";

/// Prints the candidate, proposal and baseline lines for `change`, an elector upgrade; true when none fails.
/// `source` says what the code was compiled from; `node` names the listed node to read the chain through.
pub fn run(net: &Net, node: Option<&str>, change: Change, given: &HashBytes, source: Option<&str>) -> Result<bool> {
    let Change::ElectorCode { code, .. } = &change else { bail!("check-elector checks an elector upgrade") };
    let code_hash = *code.repr_hash();
    let what = source.unwrap_or("the given code");
    println!("{}", line("candidate", true, &match source {
        Some(source) => format!("{source} compiles to code {}…", short(&code_hash)),
        None => format!("code {}…", short(&code_hash)),
    }));
    let (cfg, elector, from) = read(net, node)?;
    let plan = change.plan(&cfg, IfHash::Auto, Allow { dangerous: true, ..Allow::default() })?;
    let matches = plan.hash == *given;
    if matches {
        println!("{}", line("proposal", true, &format!("proposal hash matches local proposal simulation with {what}")));
    } else {
        println!(
            "{}",
            line("proposal", false, &format!(
                "proposal hash {}… does not match local proposal simulation with {what} ({}…)",
                short(given),
                short(&plan.hash)
            ))
        );
        println!("{:22}{}", "", registered(&cfg, given, &plan.proposal));
    }
    let current = code_of(elector.as_ref())?;
    match current {
        Some(hash) => {
            let same = if hash == code_hash { ", the same code" } else { "" };
            println!("{}", line("baseline", true, &format!("current elector read from {from}: code {}…{same}", short(&hash))));
        }
        None => println!("{}", line("baseline", false, &format!("no active elector at {} read from {from}", cfg.elector_address()?))),
    }
    Ok(matches && current.is_some())
}

/// One check's line: its name, PASS or FAIL, and what it found.
fn line(check: &str, pass: bool, text: &str) -> String {
    format!("{check:<13}{:<9}{text}", if pass { "PASS" } else { "FAIL" })
}

/// The config and the elector's account: from the node's own state through its console, or through the endpoint.
fn read(net: &Net, node: Option<&str>) -> Result<(ConfigAccount, Option<Cell>, String)> {
    match node {
        Some(name) => {
            let node = net.node(name)?;
            let cfg = ConfigAccount::parse(&node.console_boc(&format!("getaccountstate {}", net.config), CONFIG_FILE)?)?;
            let elector = node.console_boc(&format!("getaccountstate {}", cfg.elector_address()?), ELECTOR_FILE)?;
            Ok((cfg, Some(elector), format!("{name}'s node")))
        }
        None => {
            let chain = net.chain()?;
            let account = chain.account(&net.config)?.with_context(|| format!("config account {} does not exist", net.config))?;
            let cfg = ConfigAccount::parse(&account)?;
            let elector = chain.account(&cfg.elector_address()?)?;
            Ok((cfg, elector, "the endpoint".into()))
        }
    }
}

/// The code hash of an active account; None for any other.
fn code_of(account: Option<&Cell>) -> Result<Option<HashBytes>> {
    let Some(account) = account else { return Ok(None) };
    Ok(match account.parse::<OptionalAccount>()?.0.map(|a| a.state) {
        Some(AccountState::Active(state)) => state.code.map(|code| *code.repr_hash()),
        _ => None,
    })
}

/// What the given hash is on chain, when it is not the simulated proposal's.
fn registered(cfg: &ConfigAccount, given: &HashBytes, simulated: &Proposal) -> String {
    match cfg.proposal(given) {
        Some(status) => format!("{}… is registered {}", short(given), differences(&status.proposal, simulated)),
        None => format!("{}… is not registered", short(given)),
    }
}

/// How a registered proposal differs from the simulated one: its parameter, or its code, data and condition.
fn differences(registered: &Proposal, simulated: &Proposal) -> String {
    if registered.param_id != simulated.param_id {
        return format!("for another change: {}", proposal::describe_registered(registered));
    }
    // the elector-code value holds the code and the data for the upgrade hook
    let parts = |p: &Proposal| p.value.as_ref().and_then(|v| Some((*v.reference(0)?.repr_hash(), *v.reference(1)?.repr_hash())));
    let mut found = Vec::new();
    match (parts(registered), parts(simulated)) {
        (Some((code, data)), Some((our_code, our_data))) => {
            if code != our_code {
                found.push(format!("code {}…, not {}…", short(&code), short(&our_code)));
            }
            if data != our_data {
                found.push(format!("upgrade data {}…, not {}…", short(&data), short(&our_data)));
            }
        }
        _ => found.push("a value that is not code and data".into()),
    }
    if registered.if_hash_equal != simulated.if_hash_equal {
        found.push(match registered.if_hash_equal {
            Some(hash) => format!("the condition that the current value hashes to {}…", short(&hash)),
            None => "no condition".into(),
        });
    }
    if found.is_empty() {
        found.push("a value in another form".into());
    }
    format!("with {}", found.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PARAM_ELECTOR_CODE;

    /// The bundled elector compiled with evernode's FunC toolchain: TON's elector-code.fc with Everscale's
    /// changes, under TON's LGPL v2, whose source and licence are in evernode/vendor/elector.
    fn bundled_code() -> Cell {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/elector-2dfaa64c.boc");
        Boc::decode(std::fs::read(path).unwrap()).unwrap()
    }

    fn elector_proposal(code: Cell, data: Cell, if_hash_equal: Option<HashBytes>) -> Proposal {
        let value = Change::ElectorCode { code, data }.value().unwrap();
        Proposal { param_id: PARAM_ELECTOR_CODE, value: Some(value), if_hash_equal }
    }

    fn hash(hex: &str) -> HashBytes {
        HashBytes(hex::decode(hex).unwrap().try_into().unwrap())
    }

    #[test]
    fn the_bundled_elector_simulates_to_the_proposal_hash_found_on_mainnet() {
        let code = bundled_code();
        assert_eq!(*code.repr_hash(), hash("2dfaa64c33cb99234a616faf4bfdbc7c13ee2e7526a55f4f2294e365cc7808f2"));
        // what `vote propose --elector-code` registers with no --elector-data and no condition
        let proposal = elector_proposal(code, Cell::empty_cell(), None);
        assert_eq!(proposal.hash().unwrap(), hash("4c17eb11af6d8b5893b10fffadb25e88f87289bb01f3dbf36c0eef204c2e87f3"));
    }

    #[test]
    fn a_registered_proposal_says_how_it_differs() {
        let code = bundled_code();
        let other = CellBuilder::build_from(0xdeadu16).unwrap();
        let ours = elector_proposal(code.clone(), Cell::empty_cell(), None);
        let other_code = elector_proposal(other.clone(), Cell::empty_cell(), None);
        assert_eq!(
            differences(&other_code, &ours),
            format!("with code {}…, not {}…", short(other.repr_hash()), short(code.repr_hash()))
        );
        let other_data = elector_proposal(code.clone(), other.clone(), Some(HashBytes([7; 32])));
        let text = differences(&other_data, &ours);
        assert!(text.starts_with(&format!("with upgrade data {}…", short(other.repr_hash()))), "{text}");
        assert!(text.ends_with(&format!("the condition that the current value hashes to {}…", short(&HashBytes([7; 32])))), "{text}");
        let param = Proposal { param_id: 17, value: Some(other), if_hash_equal: None };
        assert!(differences(&param, &ours).starts_with("for another change: "));
    }

    #[test]
    fn a_line_is_the_check_its_status_and_what_it_found() {
        assert_eq!(line("proposal", true, "x"), "proposal     PASS     x");
        assert_eq!(line("baseline", false, "y"), "baseline     FAIL     y");
    }

    #[test]
    fn only_an_active_account_has_code() {
        assert_eq!(code_of(None).unwrap(), None);
        // `getaccountstate` of an address with no account: account_none$0
        let none = CellBuilder::build_from(false).unwrap();
        assert_eq!(code_of(Some(&none)).unwrap(), None);
    }
}
