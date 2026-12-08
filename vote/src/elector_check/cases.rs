//! The cases: one path each through one entry point of the reference, named `operation: variant`. Names are
//! stable: reports and reviews refer to them, so a name never changes and a removed case's name is never
//! reused. See `vote/elector_testing_rules.md`.

use anyhow::{Context, Result, ensure};
use ever_block::{Cell, MsgAddressInt, UInt256};

use crate::elector::messages::{self, Bid};
use super::rules::{self, Violation};
use crate::elector::sandbox::{Arg, EVER, Input, Run, Sandbox, masterchain};
use super::scenarios::{Record, Snapshot};
use super::states::{self, Ctx, MAX_FACTOR, State, States, Validator, activate, complaint_against, complaint_fine, complaint_price};

/// What a test bid that must be refused carries: above 1/4096 of any total the suite builds, so it is refused
/// for the reason it tests and not for its size.
const TEST_BID: u128 = 300_000 * EVER;

/// The elector's answer to an unknown op, and the body of a bounced message.
const UNKNOWN: u32 = 0xffffffff;

pub struct Case {
    pub name: &'static str,
    pub state: State,
    /// the case's time and input, made once from the state, on the baseline's code
    pub input: fn(&Ctx, &mut Sandbox) -> Result<Input>,
}

/// The report's row: the operation, with every getter in one.
pub fn method(name: &str) -> &str {
    if name.starts_with("get ") { "getters" } else { name.split(':').next().unwrap_or(name) }
}

fn message(src: &MsgAddressInt, value: u128, body: Cell) -> Input {
    Input::Message { src: Box::new(src.clone()), value, body, bounced: false }
}

fn from_wallet(v: &Validator, value: u128, body: Cell) -> Result<Input> {
    Ok(message(&masterchain(&v.wallet)?, value, body))
}

/// Validator 0's bid of 300,000 tokens for the open election, from its wallet, changed by `change`.
fn bid(ctx: &Ctx, sb: &Sandbox, change: impl FnOnce(&mut Bid)) -> Result<Input> {
    let v = &ctx.validators[0];
    let stake_at = sb.storage()?.elect.as_ref().map_or(0, |e| e.elect_at);
    let mut b = Bid { wallet: v.wallet.clone(), stake_at, max_factor: MAX_FACTOR, query: 1, signature_bits: 512, forged: false };
    change(&mut b);
    from_wallet(v, TEST_BID, messages::new_stake(&v.key, &v.adnl, &b)?)
}

/// A complaint against validator 5 at its price, from anyone.
fn complaint(ctx: &Ctx, sb: &Sandbox, body: Cell) -> Result<Input> {
    let price = complaint_price(sb, &body)?;
    Ok(message(&ctx.stranger, price, body))
}

/// The suite's election and the complaint filed in it.
pub(super) fn filed(sb: &Sandbox) -> Result<(u32, UInt256)> {
    let storage = sb.storage()?;
    let election = storage.election()?;
    Ok((election.id, election.complaints.first().context("no complaint filed")?.hash.clone()))
}

/// A vote by genesis validator `voter` (its index in the genesis set) for the complaint filed.
fn vote(ctx: &Ctx, sb: &Sandbox, voter: usize, tag: u32, idx: u16, forged: bool) -> Result<Input> {
    let (election, chash) = filed(sb)?;
    let v = &ctx.validators[voter];
    from_wallet(v, EVER, messages::vote(&v.key, tag, idx, election, &chash, forged)?)
}

fn get(method: &'static str, args: Vec<Arg>) -> Input {
    Input::Get { method, args }
}

fn election_id(sb: &Sandbox) -> Result<i64> {
    Ok(sb.storage()?.election()?.id as i64)
}

/// The cases, in the order of the report.
pub fn cases() -> Vec<Case> {
    use State::*;
    vec![
        // recv_internal
        Case { name: "any message: bounced", state: Genesis, input: |ctx, _| {
            Ok(Input::Message { src: Box::new(ctx.stranger.clone()), value: EVER, body: messages::query(UNKNOWN, 0)?, bounced: true })
        } },
        Case { name: "any message: too short for its op and query id", state: Genesis, input: |ctx, _| {
            Ok(message(&ctx.stranger, EVER, messages::op(messages::NEW_STAKE)?))
        } },
        Case { name: "any message: an unknown op", state: Genesis, input: |ctx, _| {
            Ok(message(&ctx.stranger, EVER, messages::query(0x12345678, 9)?))
        } },
        Case { name: "any message: an unknown answer", state: Genesis, input: |ctx, _| {
            Ok(message(&ctx.stranger, EVER, messages::query(0x80000001, 9)?))
        } },
        // process_simple_transfer
        Case { name: "transfer: an empty body, from anyone", state: Genesis, input: |ctx, _| Ok(message(&ctx.stranger, 5 * EVER, messages::empty()?)) },
        Case { name: "transfer: op 0, from anyone", state: Genesis, input: |ctx, _| Ok(message(&ctx.stranger, 5 * EVER, messages::op(0)?)) },
        Case { name: "transfer: fees while no active set is recorded", state: Genesis, input: |ctx, _| Ok(message(&ctx.zero, 3 * EVER, messages::empty()?)) },
        Case { name: "transfer: fees to the active election's bonuses", state: SetActive, input: |ctx, _| Ok(message(&ctx.zero, 3 * EVER, messages::empty()?)) },
        Case { name: "transfer: fees while the active election is missing", state: EditedActiveElectionMissing, input: |ctx, _| {
            Ok(message(&ctx.zero, 3 * EVER, messages::empty()?))
        } },
        // process_new_stake
        Case { name: "new_stake: no election open", state: Genesis, input: |ctx, sb| bid(ctx, sb, |_| {}) },
        Case { name: "new_stake: from the basechain", state: ElectionOpen, input: |ctx, sb| {
            let Input::Message { body, value, .. } = bid(ctx, sb, |b| b.wallet = crate::elector::sandbox::account_id(&ctx.basechain))? else { unreachable!() };
            Ok(message(&ctx.basechain, value, body))
        } },
        Case { name: "new_stake: a signature cell of 0 bits", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.signature_bits = 0) },
        Case { name: "new_stake: a signature cell of 256 bits", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.signature_bits = 256) },
        Case { name: "new_stake: a signature cell of 511 bits", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.signature_bits = 511) },
        Case { name: "new_stake: a signature cell of 513 bits", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.signature_bits = 513) },
        Case { name: "new_stake: a signature cell of 1023 bits", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.signature_bits = 1023) },
        Case { name: "new_stake: a wrong signature", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.forged = true) },
        Case { name: "new_stake: max_factor below 1", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.max_factor = 0xffff) },
        Case { name: "new_stake: below 1/4096 of the total", state: StakesIn, input: |ctx, sb| {
            let Input::Message { body, .. } = bid(ctx, sb, |_| {})? else { unreachable!() };
            from_wallet(&ctx.validators[0], 1_001 * EVER, body)
        } },
        Case { name: "new_stake: another election's id", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.stake_at += 1) },
        Case { name: "new_stake: the elections finished", state: ElectionsFinished, input: |ctx, sb| bid(ctx, sb, |_| {}) },
        Case { name: "new_stake: the same key from another wallet", state: StakesIn, input: |ctx, sb| {
            let other = &ctx.validators[1];
            let Input::Message { body, .. } = bid(ctx, sb, |b| b.wallet = other.wallet.clone())? else { unreachable!() };
            from_wallet(other, TEST_BID, body)
        } },
        Case { name: "new_stake: below the minimum stake", state: ElectionOpen, input: |ctx, sb| {
            let Input::Message { body, .. } = bid(ctx, sb, |_| {})? else { unreachable!() };
            from_wallet(&ctx.validators[0], 1_001 * EVER, body)
        } },
        Case { name: "new_stake: accepted, a first stake, query id 0", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.query = 0) },
        Case { name: "new_stake: accepted, a first stake with a query id", state: ElectionOpen, input: |ctx, sb| bid(ctx, sb, |b| b.query = 7) },
        Case { name: "new_stake: accepted, added to an earlier stake", state: StakesIn, input: |ctx, sb| bid(ctx, sb, |_| {}) },
        // recover_stake
        Case { name: "recover_stake: from the basechain", state: StakesCredited, input: |ctx, _| {
            Ok(message(&ctx.basechain, EVER, messages::query(messages::RECOVER_STAKE, 5)?))
        } },
        Case { name: "recover_stake: no credit", state: StakesCredited, input: |ctx, _| {
            Ok(message(&ctx.stranger, EVER, messages::query(messages::RECOVER_STAKE, 5)?))
        } },
        Case { name: "recover_stake: a credit, sent", state: StakesCredited, input: |ctx, _| {
            from_wallet(&ctx.validators[0], EVER, messages::query(messages::RECOVER_STAKE, 5)?)
        } },
        // upgrade_code, after the run's own upgrade: the baseline's code again
        Case { name: "upgrade_code: from anyone but the config contract", state: Genesis, input: |ctx, _| {
            Ok(message(&ctx.stranger, EVER, messages::upgrade_code(&ctx.baseline, None)?))
        } },
        Case { name: "upgrade_code: from the config contract, without data", state: Genesis, input: |ctx, sb| {
            Ok(message(&sb.config, EVER, messages::upgrade_code(&ctx.baseline, None)?))
        } },
        Case { name: "upgrade_code: from the config contract, with data", state: Genesis, input: |ctx, sb| {
            Ok(message(&sb.config, EVER, messages::upgrade_code(&ctx.baseline, Some(&messages::empty()?))?))
        } },
        // config_set_confirmed
        Case { name: "config's answer: from anyone but the config contract", state: ElectionsFinished, input: |ctx, sb| {
            Ok(message(&ctx.stranger, EVER, messages::query(messages::CONFIG_ACCEPTED, sb.storage()?.elect()?.elect_at as u64)?))
        } },
        Case { name: "config's answer: no elections", state: Genesis, input: |_, sb| {
            Ok(message(&sb.config, EVER, messages::query(messages::CONFIG_ACCEPTED, 0)?))
        } },
        Case { name: "config's answer: another election's id", state: ElectionsFinished, input: |_, sb| {
            Ok(message(&sb.config, EVER, messages::query(messages::CONFIG_ACCEPTED, sb.storage()?.elect()?.elect_at as u64 + 1)?))
        } },
        Case { name: "config's answer: the elections not finished", state: StakesIn, input: |_, sb| {
            Ok(message(&sb.config, EVER, messages::query(messages::CONFIG_ACCEPTED, sb.storage()?.elect()?.elect_at as u64)?))
        } },
        Case { name: "config's answer: accepted", state: ElectionsFinished, input: |_, sb| {
            Ok(message(&sb.config, EVER, messages::query(messages::CONFIG_ACCEPTED, sb.storage()?.elect()?.elect_at as u64)?))
        } },
        Case { name: "config's answer: rejected", state: ElectionsFinished, input: |_, sb| {
            Ok(message(&sb.config, EVER, messages::query(messages::CONFIG_REJECTED, sb.storage()?.elect()?.elect_at as u64)?))
        } },
        // register_complaint, against the suite's election while the genesis set is current
        Case { name: "complaint: from the basechain", state: SetInstalled, input: |ctx, sb| {
            let Input::Message { value, body, .. } = complaint(ctx, sb, complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?)? else { unreachable!() };
            Ok(message(&ctx.basechain, value, body))
        } },
        Case { name: "complaint: nested 128 cells deep", state: SetInstalled, input: |ctx, sb| {
            let election = sb.storage()?.election()?.id;
            complaint(ctx, sb, messages::complaint(election, &ctx.validators[5].public, messages::description(0xA, 128)?, complaint_fine(ctx, sb)?, 0, 1)?)
        } },
        Case { name: "complaint: the election not found", state: SetInstalled, input: |ctx, sb| {
            let election = sb.storage()?.election()?.id + 1;
            complaint(ctx, sb, messages::complaint(election, &ctx.validators[5].public, messages::description(0xA, 1)?, complaint_fine(ctx, sb)?, 0, 1)?)
        } },
        Case { name: "complaint: expired", state: SetInstalled, input: |ctx, sb| {
            sb.now = sb.storage()?.election()?.unfreeze_at;
            complaint(ctx, sb, complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?)
        } },
        Case { name: "complaint: at its price", state: SetInstalled, input: |ctx, sb| complaint(ctx, sb, complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?) },
        Case { name: "complaint: 1 nanotoken under its price", state: SetInstalled, input: |ctx, sb| {
            let body = complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?;
            Ok(message(&ctx.stranger, complaint_price(sb, &body)? - 1, body))
        } },
        Case { name: "complaint: 1 token over its price", state: SetInstalled, input: |ctx, sb| {
            let body = complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?;
            Ok(message(&ctx.stranger, complaint_price(sb, &body)? + EVER, body))
        } },
        Case { name: "complaint: no such validator", state: SetInstalled, input: |ctx, sb| {
            let election = sb.storage()?.election()?.id;
            complaint(ctx, sb, messages::complaint(election, &UInt256::from([0xcd; 32]), messages::description(0xA, 1)?, complaint_fine(ctx, sb)?, 0, 1)?)
        } },
        Case { name: "complaint: the fine above the stake", state: SetInstalled, input: |ctx, sb| {
            complaint(ctx, sb, complaint_against(ctx, sb, 5, ctx.validators[5].stake + EVER)?)
        } },
        Case { name: "complaint: the fine not above the price", state: SetInstalled, input: |ctx, sb| complaint(ctx, sb, complaint_against(ctx, sb, 5, 1)?) },
        Case { name: "complaint: already filed", state: ComplaintFiled, input: |ctx, sb| complaint(ctx, sb, complaint_against(ctx, sb, 5, complaint_fine(ctx, sb)?)?) },
        // the vote branch of recv_internal, register_vote, proceed_register_vote and punish; genesis validator
        // 0 holds 3/4 of the current set's weight, every other one 1/156
        Case { name: "vote: a wrong signed tag", state: ComplaintFiled, input: |ctx, sb| vote(ctx, sb, 1, messages::VOTE_TAG + 1, 1, false) },
        Case { name: "vote: an index outside the set", state: ComplaintFiled, input: |ctx, sb| vote(ctx, sb, 1, messages::VOTE_TAG, 999, false) },
        Case { name: "vote: a forged signature", state: ComplaintFiled, input: |ctx, sb| vote(ctx, sb, 1, messages::VOTE_TAG, 1, true) },
        Case { name: "vote: the election not found", state: ComplaintFiled, input: |ctx, sb| {
            let ((election, chash), v) = (filed(sb)?, &ctx.validators[1]);
            from_wallet(v, EVER, messages::vote(&v.key, messages::VOTE_TAG, 1, election + 1, &chash, false)?)
        } },
        Case { name: "vote: the complaint not found", state: ComplaintFiled, input: |ctx, sb| {
            let election = sb.storage()?.election()?.id;
            let v = &ctx.validators[1];
            from_wallet(v, EVER, messages::vote(&v.key, messages::VOTE_TAG, 1, election, &UInt256::from([0x11; 32]), false)?)
        } },
        Case { name: "vote: registered", state: ComplaintFiled, input: |ctx, sb| vote(ctx, sb, 1, messages::VOTE_TAG, 1, false) },
        Case { name: "vote: accepted, the target fined", state: ComplaintFiled, input: |ctx, sb| vote(ctx, sb, 0, messages::VOTE_TAG, 0, false) },
        // recv_external: none
        Case { name: "external: any message", state: Genesis, input: |_, _| Ok(Input::External { body: messages::empty()? }) },
        // run_ticktock
        Case { name: "tick: active set: recorded, not among the past elections", state: Genesis, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: announce: before the elections begin", state: GenesisRecorded, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: announce: announced", state: GenesisRecorded, input: |_, sb| {
            let [elected_for, begin_before, ..] = states::timing(sb)?;
            sb.now = states::GENESIS + elected_for - begin_before;
            Ok(Input::Tick)
        } },
        Case { name: "tick: announce: announced over 60 s after the elections began", state: GenesisRecorded, input: |_, sb| {
            let [elected_for, begin_before, ..] = states::timing(sb)?;
            sb.now = states::GENESIS + elected_for - begin_before + 600;
            Ok(Input::Tick)
        } },
        Case { name: "tick: announce: a next set already published", state: SetKnown, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: hold: before elect_close", state: StakesIn, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: hold: the total stake below the minimum", state: EmptyClosed, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: hold: fewer bids than the minimum number of validators", state: FewBidsClosed, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: hold: failed earlier, no new stakes", state: ElectionsFailed, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: hold: elected, the set sent to the config contract", state: ElectionsClosed, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: install: the set not yet published", state: ElectionsFinished, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: install: published as the next set", state: SetInstalled, input: |_, _| Ok(Input::Tick) },
        Case { name: "tick: install: published as the current set", state: SetInstalled, input: |_, sb| {
            activate(sb)?;
            Ok(Input::Tick)
        } },
        Case { name: "tick: active set: found among the past elections", state: SetKnown, input: |_, sb| {
            activate(sb)?;
            Ok(Input::Tick)
        } },
        Case { name: "tick: active set: the active election retired", state: SetActive, input: |ctx, sb| {
            sb.now += states::BLOCK;
            sb.set_param(34, Some(&ctx.set_from(sb.now)?))?;
            Ok(Input::Tick)
        } },
        Case { name: "tick: unfreeze: due, with bonuses", state: UnfreezeDue, input: |_, _| Ok(Input::Tick) },
        // getters, each with an argument that finds something and one that does not
        Case { name: "get active_election_id: an election open", state: ElectionOpen, input: |_, _| Ok(get("active_election_id", vec![])) },
        Case { name: "get active_election_id: none open", state: Genesis, input: |_, _| Ok(get("active_election_id", vec![])) },
        Case { name: "get participates_in: a participant", state: StakesIn, input: |ctx, _| {
            Ok(get("participates_in", vec![Arg::U256(ctx.validators[0].public.clone())]))
        } },
        Case { name: "get participates_in: anyone else", state: StakesIn, input: |_, _| Ok(get("participates_in", vec![Arg::U256(UInt256::from([0xcd; 32]))])) },
        Case { name: "get participant_list: the bids", state: StakesIn, input: |_, _| Ok(get("participant_list", vec![])) },
        Case { name: "get participant_list: no election", state: Genesis, input: |_, _| Ok(get("participant_list", vec![])) },
        Case { name: "get participant_list_extended: the bids", state: StakesIn, input: |_, _| Ok(get("participant_list_extended", vec![])) },
        Case { name: "get participant_list_extended: no election", state: Genesis, input: |_, _| Ok(get("participant_list_extended", vec![])) },
        Case { name: "get compute_returned_stake: a credit", state: StakesCredited, input: |ctx, _| {
            Ok(get("compute_returned_stake", vec![Arg::U256(ctx.validators[0].wallet.clone())]))
        } },
        Case { name: "get compute_returned_stake: no credit", state: StakesCredited, input: |_, _| {
            Ok(get("compute_returned_stake", vec![Arg::U256(UInt256::from([0xcd; 32]))]))
        } },
        Case { name: "get past_election_ids: one", state: SetActive, input: |_, _| Ok(get("past_election_ids", vec![])) },
        Case { name: "get past_election_ids: none", state: Genesis, input: |_, _| Ok(get("past_election_ids", vec![])) },
        Case { name: "get past_elections: one", state: SetActive, input: |_, _| Ok(get("past_elections", vec![])) },
        Case { name: "get past_elections: none", state: Genesis, input: |_, _| Ok(get("past_elections", vec![])) },
        Case { name: "get past_elections_list: one", state: SetActive, input: |_, _| Ok(get("past_elections_list", vec![])) },
        Case { name: "get past_elections_list: none", state: Genesis, input: |_, _| Ok(get("past_elections_list", vec![])) },
        Case { name: "get get_past_complaints: one", state: ComplaintFiled, input: |_, sb| Ok(get("get_past_complaints", vec![Arg::Int(election_id(sb)?)])) },
        Case { name: "get get_past_complaints: another election", state: ComplaintFiled, input: |_, sb| {
            Ok(get("get_past_complaints", vec![Arg::Int(election_id(sb)? + 1)]))
        } },
        Case { name: "get show_complaint: the complaint", state: ComplaintFiled, input: |_, sb| {
            let (election, chash) = filed(sb)?;
            Ok(get("show_complaint", vec![Arg::Int(election as i64), Arg::U256(chash)]))
        } },
        Case { name: "get show_complaint: another hash", state: ComplaintFiled, input: |_, sb| {
            Ok(get("show_complaint", vec![Arg::Int(election_id(sb)?), Arg::U256(UInt256::from([0x11; 32]))]))
        } },
        Case { name: "get list_complaints: one", state: ComplaintFiled, input: |_, sb| Ok(get("list_complaints", vec![Arg::Int(election_id(sb)?)])) },
        Case { name: "get list_complaints: another election", state: ComplaintFiled, input: |_, sb| {
            Ok(get("list_complaints", vec![Arg::Int(election_id(sb)? + 1)]))
        } },
        Case { name: "get complaint_storage_price: nothing kept", state: Genesis, input: |_, _| {
            Ok(get("complaint_storage_price", vec![Arg::Int(0), Arg::Int(0), Arg::Int(0)]))
        } },
        Case { name: "get complaint_storage_price: a complaint kept 100,000 s", state: Genesis, input: |_, _| {
            Ok(get("complaint_storage_price", vec![Arg::Int(1000), Arg::Int(1), Arg::Int(100_000)]))
        } },
    ]
}

/// One case's two runs: on the current code, and on the candidate.
pub struct Outcome {
    pub name: &'static str,
    pub current: Run,
    pub new: Run,
    /// the rules the case's transaction broke, on the current code and on the candidate
    pub broken: (Vec<Violation>, Vec<Violation>),
}

/// Runs every case twice from its state: after an upgrade to the current code, and after one to the
/// candidate. `current` and `candidate` give each run's upgrade message body and the code it installs.
pub fn run(states: &mut States, current: (&Cell, &UInt256), candidate: (&Cell, &UInt256)) -> Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    for case in cases() {
        let mut sb = states.get(case.state)?;
        let input = (case.input)(&states.ctx, &mut sb).with_context(|| format!("{}: its input cannot be made", case.name))?;
        let (current, broken) = after_upgrade(sb.clone(), current, &input).with_context(|| format!("{}: on the current code", case.name))?;
        let (new, new_broken) = after_upgrade(sb, candidate, &input).with_context(|| format!("{}: on the candidate", case.name))?;
        outcomes.push(Outcome { name: case.name, current, new, broken: (broken, new_broken) });
    }
    Ok(outcomes)
}

/// The upgrade message from param 0's address, as an accepted vote sends it, then the case's input: its run,
/// and the rules that one transaction broke.
fn after_upgrade(mut sb: Sandbox, (body, code): (&Cell, &UInt256), input: &Input) -> Result<(Run, Vec<Violation>)> {
    let upgrade = sb.run(&message(&sb.config.clone(), EVER, body.clone()), false)?;
    ensure!(sb.code()?.repr_hash() == *code, "the upgrade does not install the code (exit code {})", upgrade.exit);
    let before = Snapshot::of(&sb)?;
    let run = sb.run(input, true)?;
    let record = Record { step: None, input: input.clone(), before, after: Snapshot::of(&sb)?, run: run.clone() };
    let broken = rules::case(&record, &sb.config);
    Ok((run, broken))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_unique_and_names_its_operation() {
        let cases = cases();
        let names: std::collections::HashSet<_> = cases.iter().map(|c| c.name).collect();
        assert_eq!(names.len(), cases.len());
        assert!(cases.iter().all(|c| c.name.contains(": ")));
        assert_eq!(method("get past_elections: none"), "getters");
        assert_eq!(method("vote: registered"), "vote");
    }
}
