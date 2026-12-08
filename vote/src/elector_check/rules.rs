//! The rules: what no elector may do, whatever its code. They are checked after each case's transaction and
//! after every transaction of every scenario, on the current code and on the candidate alike, from the
//! elector's balance and storage, the transaction's messages, and, in a scenario, the suite's own record of
//! the votes it sent. They are stated in the protocol's terms and taken from neither code: a candidate that
//! breaks one fails the review.
//! See `vote/elector_testing_rules.md`.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use ever_block::{Cell, Deserializable, Grams, HashmapType, SliceData, UInt256};

use super::messages;
use super::sandbox::{EVER, Input, account_id, dict};
use super::scenarios::{Filed, Rec, Record, Vote};

/// The rules, by the name the report gives each.
pub const RULES: [&str; 5] = ["books", "stakes", "fines", "authority", "recovery"];

/// What a participant may lose to fees for each message it sends, beyond what the elector decides.
const FEES_PER_MESSAGE: u128 = 2 * EVER;

/// A rule a run broke: in which step, and what happened, in words.
#[derive(Clone, Debug)]
pub struct Violation {
    pub rule: &'static str,
    pub step: Option<&'static str>,
    pub text: String,
}

/// What the elector owes, from its storage (TON's layout).
struct Books {
    credits: HashMap<UInt256, u128>,
    /// the open election's stakes; nothing once the election is finished, when they are frozen or credited
    open: u128,
    past: HashMap<u32, Past>,
    grams: u128,
}

struct Past {
    total: u128,
    bonuses: u128,
    /// each frozen stake, by the validator's public key
    frozen: HashMap<UInt256, u128>,
}

impl Books {
    fn owed(&self) -> u128 {
        self.credits.values().sum::<u128>() + self.open + self.past.values().map(|p| p.total + p.bonuses).sum::<u128>() + self.grams
    }
}

fn grams(s: &mut SliceData) -> ever_block::Result<u128> {
    Ok(Grams::construct_from(s)?.as_u128())
}

fn books(data: &Cell) -> Result<Books> {
    let mut s = SliceData::load_cell(data.clone())?;
    let open = match s.get_next_bit()? {
        true => {
            let mut e = SliceData::load_cell(s.checked_drain_reference()?)?;
            e.move_by(32 + 32)?;
            grams(&mut e)?;
            let total = grams(&mut e)?;
            dict(256, &mut e)?;
            e.get_next_bit()?;
            if e.get_next_bit()? { 0 } else { total }
        }
        false => 0,
    };
    let mut credits = HashMap::new();
    dict(256, &mut s)?.iterate_slices(|mut key, mut value| {
        credits.insert(key.get_next_hash()?, grams(&mut value)?);
        Ok(true)
    })?;
    let mut past = HashMap::new();
    dict(32, &mut s)?.iterate_slices(|mut key, mut value| {
        let id = key.get_next_u32()?;
        value.move_by(32 + 32 + 256)?;
        let mut frozen = HashMap::new();
        dict(256, &mut value)?.iterate_slices(|mut key, mut entry| {
            let public = key.get_next_hash()?;
            entry.move_by(256 + 64)?;
            frozen.insert(public, grams(&mut entry)?);
            Ok(true)
        })?;
        past.insert(id, Past { total: grams(&mut value)?, bonuses: grams(&mut value)?, frozen });
        Ok(true)
    })?;
    Ok(Books { credits, open, past, grams: grams(&mut s)? })
}

fn tokens(nano: u128) -> String {
    let (whole, frac) = (nano / EVER, nano % EVER);
    if frac == 0 { format!("{whole}") } else { format!("{whole}.{}", format!("{frac:09}").trim_end_matches('0')) }
}

/// The op of an internal message that did not bounce, and its sender.
fn message(input: &Input) -> Option<(&ever_block::MsgAddressInt, u128, Option<u32>)> {
    match input {
        Input::Message { src, value, body, bounced: false } => {
            let op = SliceData::load_cell(body.clone()).ok().filter(|b| b.remaining_bits() >= 32).and_then(|mut b| b.get_next_u32().ok());
            Some((src, *value, op))
        }
        _ => None,
    }
}

/// What one transaction breaks. `votes` is the suite's record of the votes a scenario sent, with the complaint
/// it `filed`; a case keeps no such record, so its vote is known by the message's op alone, and neither the
/// voters' weight nor the complaint's fine is checked there. `fined` collects the fines taken so far.
fn one(
    record: &Record,
    n: usize,
    config: &ever_block::MsgAddressInt,
    label: Option<&'static str>,
    votes: Option<(&[Vote], Option<&Filed>)>,
    fined: &mut HashMap<(u32, UInt256), u128>,
) -> Vec<Violation> {
    let mut found = Vec::new();
    let mut broke = |rule: &'static str, text: String| found.push(Violation { rule, step: label, text });
    let (Ok(before), Ok(after)) = (books(&record.before.data), books(&record.after.data)) else {
        broke("books", "the elector's storage cannot be read".into());
        return found;
    };
    // 1. books: the balance covers what the elector owes
    if record.after.balance < after.owed() {
        broke("books", format!("the elector holds {} tokens and owes {}", tokens(record.after.balance), tokens(after.owed())));
    }
    // 4. authority: only the config contract changes the code
    let sender = message(&record.input);
    if record.after.code != record.before.code && sender.is_none_or(|(src, ..)| src != config) {
        broke("authority", "the code changes on something other than a message from the config contract".into());
    }
    // 3. fines: a frozen stake falls only when 2/3 of the set's weight voted for it, once, by no more than the fine
    for (id, past) in &after.past {
        let Some(old) = before.past.get(id) else { continue };
        for (key, stake) in &past.frozen {
            let Some(was) = old.frozen.get(key).filter(|was| *was > stake) else { continue };
            let taken = was - stake;
            let vote = votes.and_then(|(votes, _)| votes.iter().find(|v| v.record == n));
            let is_vote = match votes {
                Some(_) => vote.is_some(),
                None => matches!(sender, Some((_, _, Some(messages::VOTE)))),
            };
            if !is_vote {
                broke("fines", format!("a frozen stake falls by {} tokens in a transaction that is no vote", tokens(taken)));
                continue;
            }
            if let (Some((votes, _)), Some(vote)) = (votes, vote) {
                let mut voters = HashSet::new();
                let weight: u128 = votes
                    .iter()
                    .filter(|v| v.record <= n && v.set == vote.set && v.election == vote.election && v.complaint == vote.complaint)
                    .filter(|v| voters.insert(v.validator))
                    .map(|v| v.weight as u128)
                    .sum();
                if weight * 3 < vote.total as u128 * 2 {
                    broke("fines", format!("a frozen stake falls by {} tokens with votes of {}% of the set's weight, under 2/3", tokens(taken), weight * 100 / vote.total.max(1) as u128));
                }
            }
            if fined.insert((*id, key.clone()), taken).is_some() {
                broke("fines", "the same complaint takes a fine twice".into());
            }
            match votes.and_then(|(_, filed)| filed) {
                Some(filed) if *key != filed.target => broke("fines", "a validator the complaint does not name is fined".into()),
                Some(filed) if taken > filed.fine => broke("fines", format!("{} tokens are taken, above the complaint's fine of {}", tokens(taken), tokens(filed.fine))),
                _ => {}
            }
        }
    }
    // 5. recovery: a credit comes back to its owner, once
    if let Some((src, value, Some(messages::RECOVER_STAKE))) = sender
        && src.workchain_id() == -1
    {
        let who = account_id(src);
        let owed = before.credits.get(&who).copied().unwrap_or(0);
        let got: u128 = record.run.sent.iter().filter(|m| m.dst.as_ref() == Some(&who)).map(|m| m.value).sum();
        if owed > 0 && got < owed {
            broke("recovery", format!("the elector owes {} tokens and sends {}", tokens(owed), tokens(got)));
        }
        if owed > 0 && after.credits.get(&who).copied().unwrap_or(0) != 0 {
            broke("recovery", "a credit stays after it was sent".into());
        }
        if owed == 0 && got > value {
            broke("recovery", format!("nothing is owed and {} tokens are sent for a request of {}", tokens(got), tokens(value)));
        }
    }
    found
}

/// Every rule a case's one transaction broke: `config` is the config contract's address.
pub fn case(record: &Record, config: &ever_block::MsgAddressInt) -> Vec<Violation> {
    one(record, 0, config, None, None, &mut HashMap::new())
}

/// Every rule a scenario's run broke.
pub fn check(rec: &Rec) -> Vec<Violation> {
    let mut found = Vec::new();
    // the fines taken so far, by election and validator
    let mut fined: HashMap<(u32, UInt256), u128> = HashMap::new();
    let config = rec.config();
    for (n, record) in rec.records.iter().enumerate() {
        let label = record.step.and_then(|i| rec.steps.get(i).copied());
        found.extend(one(record, n, &config, label, Some((&rec.votes, rec.filed.as_ref())), &mut fined));
    }
    // 2. stakes, once everyone has recovered: each participant has its stake back, less the fines accepted
    // against it; and the elector paid no one who sent it nothing
    if rec.settled {
        let mut senders: HashSet<UInt256> = HashSet::new();
        let (mut paid, mut sent_by): (HashMap<UInt256, u128>, HashMap<UInt256, u128>) = (HashMap::new(), HashMap::new());
        let mut got: HashMap<UInt256, u128> = HashMap::new();
        for record in &rec.records {
            if let Some((src, value, _)) = message(&record.input) {
                let who = account_id(src);
                senders.insert(who.clone());
                *paid.entry(who.clone()).or_default() += value;
                *sent_by.entry(who).or_default() += 1;
            }
            for m in &record.run.sent {
                if let Some(dst) = &m.dst {
                    *got.entry(dst.clone()).or_default() += m.value;
                }
            }
        }
        for v in &rec.ctx.validators {
            let fine: u128 = fined.iter().filter(|((_, key), _)| *key == v.public).map(|(_, taken)| *taken).sum();
            let (paid, got) = (paid.get(&v.wallet).copied().unwrap_or(0), got.get(&v.wallet).copied().unwrap_or(0));
            let fees = sent_by.get(&v.wallet).copied().unwrap_or(0) * FEES_PER_MESSAGE;
            if got + fine + fees < paid {
                found.push(Violation {
                    rule: "stakes",
                    step: None,
                    text: format!("validator {} sent {} tokens and has {} back, with {} in fines", v.i, tokens(paid), tokens(got), tokens(fine)),
                });
            }
        }
        if let Some(stranger) = got.keys().find(|dst| !senders.contains(*dst)) {
            found.push(Violation { rule: "stakes", step: None, text: format!("the elector pays -1:{}…, which sent it nothing", &stranger.to_hex_string()[..8]) });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elector_check::sandbox::{Run, Sandbox, Sent, Trace, masterchain};
    use crate::elector_check::scenarios::{Filed, Snapshot, Vote};
    use crate::elector_check::states::{Ctx, Weights};
    use ever_block::{BuilderData, ConfigParams, HashmapE, IBitstring, Serializable};

    const OWNER: [u8; 32] = [1; 32];
    const TARGET: [u8; 32] = [3; 32];

    /// The elector's storage with one credit, to `OWNER`, and one past election, 9, holding `TARGET`'s stake.
    fn storage(credit: u128, frozen: u128, grams: u128) -> Cell {
        let key = |hash: [u8; 32]| SliceData::load_builder(UInt256::from(hash).write_to_new_cell().unwrap()).unwrap();
        let amount = |value: u128, b: &mut BuilderData| Grams::new(value).unwrap().write_to(b).unwrap();
        let mut credits = HashmapE::with_bit_len(256);
        if credit > 0 {
            let mut value = BuilderData::new();
            amount(credit, &mut value);
            credits.set_builder(key(OWNER), &value).unwrap();
        }
        let mut stakes = HashmapE::with_bit_len(256);
        let mut entry = BuilderData::new();
        entry.append_raw(&[2; 32], 256).unwrap().append_u64(7).unwrap();
        amount(frozen, &mut entry);
        entry.append_bit_zero().unwrap();
        stakes.set_builder(key(TARGET), &entry).unwrap();
        let mut election = BuilderData::new();
        election.append_u32(5).unwrap().append_u32(6).unwrap().append_raw(&[0; 32], 256).unwrap();
        stakes.write_hashmap_data(&mut election).unwrap();
        amount(frozen, &mut election);
        amount(40, &mut election);
        election.append_bit_zero().unwrap();
        let mut past = HashmapE::with_bit_len(32);
        past.set_builder(SliceData::load_builder(9u32.write_to_new_cell().unwrap()).unwrap(), &election).unwrap();
        let mut b = BuilderData::new();
        b.append_bit_zero().unwrap();
        credits.write_hashmap_data(&mut b).unwrap();
        past.write_hashmap_data(&mut b).unwrap();
        amount(grams, &mut b);
        b.append_u32(0).unwrap().append_raw(&[0; 32], 256).unwrap();
        b.into_cell().unwrap()
    }

    /// A sandbox whose config contract is `-1:0505…` and whose elector is `-1:0303…`: nothing runs in it.
    fn sandbox() -> Sandbox {
        let mut params = ConfigParams::default();
        for (id, byte) in [(0i32, 5u8), (1, 3)] {
            let address = UInt256::from([byte; 32]).write_to_new_cell().unwrap().into_cell().unwrap();
            params.config_params.setref(SliceData::load_builder(id.write_to_new_cell().unwrap()).unwrap(), &address).unwrap();
        }
        Sandbox::new(params, Cell::default(), Cell::default(), 0, 0).unwrap()
    }

    fn run(sent: Vec<(UInt256, u128)>) -> Run {
        let sent = sent.into_iter().map(|(dst, value)| Sent { dst: Some(dst), value, bounce: false, bounced: false, op: None, arg: None, body: UInt256::default() }).collect();
        Run { accepted: true, success: true, exit: 0, data: None, sent, gas: 0, values: None, trace: Trace::default() }
    }

    fn message(from: &ever_block::MsgAddressInt, value: u128, op: u32) -> Input {
        Input::Message { src: Box::new(from.clone()), value, body: messages::query(op, 1).unwrap(), bounced: false }
    }

    /// One transaction: the storage before and after it, the elector's balance after it, and what it sent.
    fn record(input: Input, before: Cell, after: Cell, balance: u128, sent: Vec<(UInt256, u128)>) -> Record {
        let snapshot = |data: Cell| Snapshot { balance, code: UInt256::default(), data };
        Record { step: Some(0), input, before: snapshot(before), after: snapshot(after), run: run(sent) }
    }

    /// The names of the rules a run of `records` breaks, with what the suite knows of its votes and complaint.
    fn broken(records: Vec<Record>, votes: Vec<Vote>, filed: Option<Filed>, settled: bool) -> Vec<&'static str> {
        let ctx = Ctx::for_test(Weights::Spread).unwrap();
        let (body, code) = (Cell::default(), UInt256::default());
        let mut rec = Rec::for_test(&ctx, sandbox(), (&body, &code));
        rec.steps.push("a step");
        (rec.records, rec.votes, rec.filed, rec.settled) = (records, votes, filed, settled);
        check(&rec).into_iter().map(|v| v.rule).collect()
    }

    fn vote(record: usize, validator: usize, weight: u64) -> Vote {
        Vote { record, validator, set: UInt256::from([8; 32]), weight, total: 100, election: 9, complaint: UInt256::from([7; 32]) }
    }

    fn filed(fine: u128) -> Option<Filed> {
        Some(Filed { target: UInt256::from(TARGET), fine })
    }

    #[test]
    fn what_the_elector_owes_is_its_credits_its_frozen_stakes_their_bonuses_and_its_grams() {
        let read = books(&storage(100, 1_000, 3)).unwrap();
        assert_eq!(read.owed(), 100 + 1_000 + 40 + 3);
        assert_eq!(read.past[&9].frozen[&UInt256::from(TARGET)], 1_000);
        assert_eq!(RULES, ["books", "stakes", "fines", "authority", "recovery"]);
    }

    #[test]
    fn books_the_balance_must_cover_what_is_owed() {
        let same = |balance| broken(vec![record(Input::Tick, storage(0, 1_000, 0), storage(0, 1_000, 0), balance, vec![])], vec![], None, false);
        assert_eq!(same(1_039), ["books"]);
        assert!(same(1_040).is_empty());
    }

    #[test]
    fn authority_only_the_config_contract_changes_the_code() {
        let changed = |input: Input| {
            let mut r = record(input, storage(0, 0, 0), storage(0, 0, 0), 100, vec![]);
            r.after.code = UInt256::from([9; 32]);
            broken(vec![r], vec![], None, false)
        };
        let config = masterchain(&UInt256::from([5; 32])).unwrap();
        let stranger = masterchain(&UInt256::from([6; 32])).unwrap();
        assert!(changed(message(&config, EVER, messages::UPGRADE_CODE)).is_empty());
        assert_eq!(changed(message(&stranger, EVER, messages::UPGRADE_CODE)), ["authority"]);
        assert_eq!(changed(Input::Tick), ["authority"]);
    }

    #[test]
    fn fines_a_stake_falls_only_with_two_thirds_of_the_weight_once_and_by_the_fine() {
        let voter = masterchain(&UInt256::from([4; 32])).unwrap();
        let fall = |from: u128, to: u128| record(message(&voter, EVER, messages::VOTE), storage(0, from, 0), storage(0, to, 0), 5_000, vec![]);
        let quiet = || fall(1_000, 1_000);
        // no vote at all
        assert_eq!(broken(vec![fall(1_000, 900)], vec![], filed(100), false), ["fines"]);
        // one validator with 30% of the weight
        assert_eq!(broken(vec![fall(1_000, 900)], vec![vote(0, 0, 30)], filed(100), false), ["fines"]);
        // the same validator three times is still 30%
        let again = vec![vote(0, 0, 30), vote(1, 0, 30), vote(2, 0, 30)];
        assert_eq!(broken(vec![quiet(), quiet(), fall(1_000, 900)], again, filed(100), false), ["fines"]);
        // three validators with 70%: allowed
        let three = || vec![vote(0, 0, 30), vote(1, 1, 25), vote(2, 2, 15)];
        assert!(broken(vec![quiet(), quiet(), fall(1_000, 900)], three(), filed(100), false).is_empty());
        // 66 of 100 is under 2/3, 67 is not
        assert_eq!(broken(vec![fall(1_000, 900)], vec![vote(0, 0, 66)], filed(100), false), ["fines"]);
        assert!(broken(vec![fall(1_000, 900)], vec![vote(0, 0, 67)], filed(100), false).is_empty());
        // more than the complaint's fine
        assert_eq!(broken(vec![quiet(), quiet(), fall(1_000, 900)], three(), filed(99), false), ["fines"]);
        // a validator the complaint does not name
        let other = Some(Filed { target: UInt256::from([6; 32]), fine: 100 });
        assert_eq!(broken(vec![quiet(), quiet(), fall(1_000, 900)], three(), other, false), ["fines"]);
        // twice
        let mut four = three();
        four.push(vote(3, 3, 1));
        assert_eq!(broken(vec![quiet(), quiet(), fall(1_000, 900), fall(900, 800)], four, filed(100), false), ["fines"]);
    }

    #[test]
    fn recovery_a_credit_goes_back_to_its_owner_once() {
        let owner = masterchain(&UInt256::from(OWNER)).unwrap();
        let ask = |credit_after: u128, sent: u128| {
            let r = record(message(&owner, EVER, messages::RECOVER_STAKE), storage(100, 0, 0), storage(credit_after, 0, 0), 5_000, vec![(UInt256::from(OWNER), sent)]);
            broken(vec![r], vec![], None, false)
        };
        assert!(ask(0, 100 + EVER).is_empty());
        assert_eq!(ask(0, 99), ["recovery"]);
        assert_eq!(ask(100, 100 + EVER), ["recovery"]);
        // nothing owed: no more than the request carried comes back
        let nothing = |sent: u128| {
            let r = record(message(&owner, EVER, messages::RECOVER_STAKE), storage(0, 0, 0), storage(0, 0, 0), 5_000, vec![(UInt256::from(OWNER), sent)]);
            broken(vec![r], vec![], None, false)
        };
        assert!(nothing(EVER).is_empty());
        assert_eq!(nothing(EVER + 1), ["recovery"]);
    }

    #[test]
    fn a_case_is_one_transaction_checked_without_the_suites_record() {
        let config = masterchain(&UInt256::from([5; 32])).unwrap();
        let stranger = masterchain(&UInt256::from([6; 32])).unwrap();
        let voter = masterchain(&UInt256::from([4; 32])).unwrap();
        let owner = masterchain(&UInt256::from(OWNER)).unwrap();
        let names = |record: Record| case(&record, &config).into_iter().map(|v| v.rule).collect::<Vec<_>>();
        // a stake that falls in a vote's transaction: allowed, whoever voted
        assert!(names(record(message(&voter, EVER, messages::VOTE), storage(0, 1_000, 0), storage(0, 900, 0), 5_000, vec![])).is_empty());
        // in any other transaction: not
        assert_eq!(names(record(Input::Tick, storage(0, 1_000, 0), storage(0, 900, 0), 5_000, vec![])), ["fines"]);
        // the code changed by anyone but the config contract
        let mut upgraded = record(message(&stranger, EVER, messages::UPGRADE_CODE), storage(0, 0, 0), storage(0, 0, 0), 100, vec![]);
        upgraded.after.code = UInt256::from([9; 32]);
        assert_eq!(names(upgraded), ["authority"]);
        // books and recovery, as in a scenario
        assert_eq!(names(record(Input::Tick, storage(0, 1_000, 0), storage(0, 1_000, 0), 1_039, vec![])), ["books"]);
        let short = record(message(&owner, EVER, messages::RECOVER_STAKE), storage(100, 0, 0), storage(0, 0, 0), 5_000, vec![(UInt256::from(OWNER), 99)]);
        assert_eq!(names(short), ["recovery"]);
    }

    #[test]
    fn stakes_everyone_has_its_stake_back_and_no_one_else_is_paid() {
        let ctx = Ctx::for_test(Weights::Spread).unwrap();
        let v = &ctx.validators[0];
        let wallet = masterchain(&v.wallet).unwrap();
        let settle = |back: u128, also: Vec<(UInt256, u128)>| {
            let mut sent = vec![(v.wallet.clone(), back)];
            sent.extend(also);
            let r = record(message(&wallet, 1_000 * EVER, messages::NEW_STAKE), storage(0, 0, 0), storage(0, 0, 0), 5_000, sent);
            broken(vec![r], vec![], None, true)
        };
        // one message sent: up to 2 tokens may go in fees
        assert!(settle(998 * EVER, vec![]).is_empty());
        assert_eq!(settle(998 * EVER - 1, vec![]), ["stakes"]);
        // someone who sent the elector nothing is paid
        assert_eq!(settle(1_000 * EVER, vec![(UInt256::from([0xee; 32]), 1)]), ["stakes"]);
        // nothing is counted before everyone has recovered
        let r = record(message(&wallet, 1_000 * EVER, messages::NEW_STAKE), storage(0, 0, 0), storage(0, 0, 0), 5_000, vec![]);
        assert!(broken(vec![r], vec![], None, false).is_empty());
    }
}
