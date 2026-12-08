//! `review-elector`: is a proposal the elector code checked here, which elector does it replace, and what
//! does the change do?
//!
//! One line per check. The candidate is the code as evernode compiled it. The proposal is simulated locally
//! from that code with `propose`'s own `Change::plan`, and its hash must be the one given. The baseline is the
//! elector the network runs now, read with the config from a node's own state through its console, or
//! through the endpoint, and trusted as it is: no hash is pinned for it, since the network's elector changes
//! with every upgrade. Then the test suite runs every case and every scenario on the baseline and on the
//! candidate, from states made from genesis under the network's params (`vote/elector_testing_rules.md`): the
//! instructions line says how much of the candidate ever-vm ran and whether it knows the rest, the safety
//! rules line whether the candidate kept the rules no elector may break, and the tests line, `SAME` or
//! `CHANGED`, what the candidate does differently.

mod cases;
mod coverage;
mod messages;
mod report;
mod rules;
mod sandbox;
mod scenarios;
mod states;

use anyhow::{Context, Result, bail};
use ever_block::UInt256;
use tycho_types::models::{AccountState, OptionalAccount};
use tycho_types::prelude::*;

use crate::config::{ConfigAccount, Proposal};
use crate::node::Net;
use crate::proposal::{self, Allow, Change, IfHash};
use crate::short;

/// Where the console writes the accounts it reads, inside the node's container.
const CONFIG_FILE: &str = "/tmp/evernode-vote-config.boc";
const ELECTOR_FILE: &str = "/tmp/evernode-vote-elector.boc";

/// Prints the candidate, proposal, baseline, instructions, safety rules and tests lines for `change`, an
/// elector upgrade; true when none fails. `source` says what the code was compiled from; `node` names the listed node to read
/// the chain through.
pub fn run(net: &Net, node: Option<&str>, change: Change, given: &HashBytes, source: Option<&str>) -> Result<bool> {
    let Change::ElectorCode { code, data } = &change else { bail!("review-elector checks an elector upgrade") };
    let (code, data) = (code.clone(), data.clone());
    let code_hash = *code.repr_hash();
    let what = source.unwrap_or("the given code");
    println!("{}", line("candidate", PASS, &match source {
        Some(source) => format!("{source} compiles to code {}…", short(&code_hash)),
        None => format!("code {}…", short(&code_hash)),
    }));
    let (cfg, elector, from) = read(net, node)?;
    let plan = change.plan(&cfg, IfHash::Auto, Allow { dangerous: true, ..Allow::default() })?;
    let matches = plan.hash == *given;
    if matches {
        println!("{}", line("proposal", PASS, &format!("proposal hash matches local proposal simulation with {what}")));
    } else {
        println!(
            "{}",
            line("proposal", FAIL, &format!(
                "proposal hash {}… does not match local proposal simulation with {what} ({}…)",
                short(given),
                short(&plan.hash)
            ))
        );
        println!("{:22}{}", "", registered(&cfg, given, &plan.proposal));
    }
    let Some(current) = code_cell(elector.as_ref())? else {
        println!("{}", line("baseline", FAIL, &format!("no active elector at {} read from {from}", cfg.elector_address()?)));
        println!("{}", line("tests", FAIL, "no current elector to run the cases on"));
        return Ok(false);
    };
    let hash = *current.repr_hash();
    let same = if hash == code_hash { ", the same code" } else { "" };
    println!("{}", line("baseline", PASS, &format!("current elector read from {from}: code {}…{same}", short(&hash))));
    let (outcomes, scenarios, cover) = match suite(&cfg, &current, &code, &data) {
        Ok(ran) => ran,
        Err(e) => {
            println!("{}", line("tests", FAIL, &format!("the cases cannot run: {e:#}")));
            return Ok(false);
        }
    };
    let found = report::Instructions::of(&outcomes, &scenarios);
    let at = |cell: &UInt256, offset: &usize| format!("{}…:{offset}", &cell.to_hex_string()[..12]);
    let instructions = match (&found.unknown, &cover.unknown) {
        (Some((case, cell, offset)), _) => line("instructions", FAIL, &format!("ever-vm does not know the instruction at {}, in {case}", at(cell, offset))),
        (None, Some((cell, offset, name))) => line("instructions", FAIL, &format!("ever-vm does not know {name} at {}", at(cell, offset))),
        // code that is no instruction to the disassembler cannot be checked: the review does not pass it
        (None, None) if cover.unread > 0 => line("instructions", FAIL, &format!("{} parts of the {what} cannot be read as instructions", cover.unread)),
        (None, None) => {
            let mut text = format!(
                "ever-vm knows all {} instructions of the {what}; the cases ran {} of them, {} kinds",
                report::thousands(cover.all),
                report::thousands(cover.ran),
                found.kinds
            );
            if cover.unlisted > 0 {
                text += &format!("; the cases ran {} more that the disassembler does not list", cover.unlisted);
            }
            if !found.new_kinds.is_empty() {
                text += &format!("; kinds the current elector does not run: {}", found.new_kinds.join(", "));
            }
            line("instructions", PASS, &text)
        }
    };
    println!("{instructions}");
    let (kept, text, broken) = report::rules(&outcomes, &scenarios);
    println!("{}", line("safety rules", if kept { PASS } else { FAIL }, &text));
    for line in broken {
        println!("{line}");
    }
    let (all, changed) = report::counts(&outcomes, &scenarios);
    let text = match changed {
        0 => format!("{all} cases against the current elector: all the same"),
        n => format!("{all} cases against the current elector: {} the same, {n} changed", all - n),
    };
    println!("{}", line("tests", if changed == 0 { "SAME" } else { "CHANGED" }, &text));
    println!();
    for detail in report::details(&outcomes, &scenarios, &report::Colour::detect()) {
        println!("{detail}");
    }
    Ok(matches && found.unknown.is_none() && cover.unknown.is_none() && cover.unread == 0 && kept)
}

const PASS: &str = "PASS";
const FAIL: &str = "FAIL";

/// One check's line: its name, its status, and what it found.
fn line(check: &str, status: &str, text: &str) -> String {
    format!("{check:<13}{status:<9}{text}")
}

/// Every case and scenario on the current code and on the candidate, from states made on the current code
/// under the network's params, and how much of the candidate they ran.
fn suite(cfg: &ConfigAccount, current: &Cell, candidate: &Cell, data: &Cell) -> Result<(Vec<cases::Outcome>, Vec<scenarios::ScenarioOutcome>, coverage::Coverage)> {
    let to = proposal::to_ever;
    let (current, candidate, data) = (to(current)?, to(candidate)?, to(data)?);
    let params = to(&cfg.params.root().clone().context("the config has no params")?)?;
    let config = UInt256::from(cfg.address.address.0);
    let mut states = states::States::new(params.clone(), config.clone(), current.clone(), states::Weights::Heavy)?;
    let upgrade = |code: &ever_block::Cell| messages::upgrade_code(code, Some(&data));
    let (to_current, to_candidate) = (upgrade(&current)?, upgrade(&candidate)?);
    let (on_current, on_candidate) = ((&to_current, &current.repr_hash()), (&to_candidate, &candidate.repr_hash()));
    let outcomes = cases::run(&mut states, on_current, on_candidate)?;
    // the scenarios' own set: no validator holds 2/3 of its weight
    let spread = states::States::new(params, config, current.clone(), states::Weights::Spread)?;
    let scenarios = scenarios::run(&spread.ctx, &spread.genesis(), on_current, on_candidate)?;
    // every instruction of the candidate, known or not to ever-vm under the network's capabilities
    let ran = report::Instructions::sites(&outcomes, &scenarios);
    let cover = coverage::coverage(&candidate, &ran, spread.genesis().capabilities()?)?;
    Ok((outcomes, scenarios, cover))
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

/// The code of an active account; None for any other.
fn code_cell(account: Option<&Cell>) -> Result<Option<Cell>> {
    let Some(account) = account else { return Ok(None) };
    Ok(match account.parse::<OptionalAccount>()?.0.map(|a| a.state) {
        Some(AccountState::Active(state)) => state.code,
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
        assert_eq!(line("proposal", PASS, "x"), "proposal     PASS     x");
        assert_eq!(line("baseline", FAIL, "y"), "baseline     FAIL     y");
        assert_eq!(line("instructions", PASS, "z"), "instructions PASS     z");
        assert_eq!(line("tests", "CHANGED", "w"), "tests        CHANGED  w");
    }

    #[test]
    fn only_an_active_account_has_code() {
        assert_eq!(code_cell(None).unwrap(), None);
        // `getaccountstate` of an address with no account: account_none$0
        let none = CellBuilder::build_from(false).unwrap();
        assert_eq!(code_cell(Some(&none)).unwrap(), None);
    }
}
