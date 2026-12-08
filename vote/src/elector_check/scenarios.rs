//! The scenarios: several steps each, run on the current code and on the candidate with the same inputs, and
//! compared step by step. A scenario is a script of the states' own transitions, so each code builds the state
//! it goes on from; where the script upgrades, the run installs its own code. Nothing here says what a result
//! should be: the comparison shows what differs, and the rules (`rules.rs`) what no elector may do.
//! See `vote/elector_testing_rules.md`.

use anyhow::{Context, Result};
use ever_block::{Cell, HashmapType, MsgAddressInt, SliceData, UInt256};

use super::cases::filed;
use crate::elector::messages;
use super::rules::{self, Violation};
use crate::elector::sandbox::{EVER, Input, Run, Sandbox, Trace, dict, masterchain};
use super::states::{self, Ctx, Driver, VALIDATORS, complaint_fine};

/// The elector around one transaction.
#[derive(Clone)]
pub struct Snapshot {
    pub balance: u128,
    pub code: UInt256,
    pub data: Cell,
}

impl Snapshot {
    pub(super) fn of(sb: &Sandbox) -> Result<Self> {
        Ok(Self { balance: sb.balance()?, code: sb.code()?.repr_hash(), data: sb.data()? })
    }
}

/// One transaction of a scenario. `step` is None for the upgrade, which is not compared.
pub struct Record {
    pub step: Option<usize>,
    pub input: Input,
    pub before: Snapshot,
    pub after: Snapshot,
    pub run: Run,
}

/// A vote the suite sent, as the suite itself knows it: who, under which set, with what weight.
pub struct Vote {
    pub record: usize,
    pub validator: usize,
    pub set: UInt256,
    pub weight: u64,
    pub total: u64,
    pub election: u32,
    pub complaint: UInt256,
}

/// The complaint the suite filed: against whom, and the fine it names.
pub struct Filed {
    pub target: UInt256,
    pub fine: u128,
}

/// A scenario's run on one code: the sandbox, and everything that happened in it.
pub struct Rec<'a> {
    pub ctx: &'a Ctx,
    sb: Sandbox,
    /// the upgrade this run installs: its message body and the code's hash
    code: (&'a Cell, &'a UInt256),
    pub steps: Vec<&'static str>,
    pub records: Vec<Record>,
    pub votes: Vec<Vote>,
    pub filed: Option<Filed>,
    /// set once every stake is back: the stakes rule then counts what each participant got
    pub settled: bool,
    upgraded: bool,
}

impl Driver for Rec<'_> {
    fn sandbox(&mut self) -> &mut Sandbox {
        &mut self.sb
    }

    fn run(&mut self, input: &Input) -> Result<Run> {
        let before = Snapshot::of(&self.sb)?;
        let run = self.sb.run(input, true)?;
        let step = if self.upgraded { self.steps.len().checked_sub(1) } else { None };
        self.records.push(Record { step, input: input.clone(), before, after: Snapshot::of(&self.sb)?, run: run.clone() });
        Ok(run)
    }
}

impl<'a> Rec<'a> {
    fn new(ctx: &'a Ctx, sb: Sandbox, code: (&'a Cell, &'a UInt256)) -> Self {
        Self { ctx, sb, code, steps: vec![], records: vec![], votes: vec![], filed: None, settled: false, upgraded: false }
    }

    /// An empty run, for the rules' own tests to fill.
    #[cfg(test)]
    pub fn for_test(ctx: &'a Ctx, sb: Sandbox, code: (&'a Cell, &'a UInt256)) -> Self {
        Self::new(ctx, sb, code)
    }

    /// Config param 0's address: the only sender that may change the elector's code.
    pub fn config(&self) -> MsgAddressInt {
        self.sb.config.clone()
    }

    /// The next step: what follows is compared under this label.
    fn step(&mut self, label: &'static str) {
        self.steps.push(label);
    }

    /// The upgrade message from param 0's address, as an accepted vote sends it. Before it, the script runs
    /// on the current code in both runs, and nothing is compared.
    fn upgrade(&mut self) -> Result<()> {
        let config = self.sb.config.clone();
        let input = Input::Message { src: Box::new(config), value: EVER, body: self.code.0.clone(), bounced: false };
        let run = Driver::run(self, &input)?;
        anyhow::ensure!(self.sb.code()?.repr_hash() == *self.code.1, "the upgrade does not install the code (exit code {})", run.exit);
        self.upgraded = true;
        self.steps.clear();
        Ok(())
    }

    fn block(&mut self, inputs: Vec<Input>) -> Result<()> {
        states::block(self.ctx, self, inputs).map(drop)
    }

    /// An election from the genesis set's first block to the elected set, accepted by the config contract and
    /// published as the next one.
    fn election(&mut self) -> Result<()> {
        let ctx = self.ctx;
        self.step("the genesis set is recorded");
        self.block(vec![])?;
        self.step("the elections begin");
        states::open_election(ctx, self)?;
        self.step("the 40 validators bid");
        states::bid(ctx, self, VALIDATORS)?;
        self.step("the elections are held");
        states::close(self)?;
        self.block(vec![])?;
        self.step("the config contract accepts the set");
        states::answer_set(self, true)?;
        Ok(())
    }

    /// A complaint against validator 5 at its price, from anyone.
    fn complain(&mut self) -> Result<()> {
        let ctx = self.ctx;
        let fine = complaint_fine(ctx, &self.sb)?;
        self.step("a complaint against validator 5, at its price");
        states::file_complaint(ctx, self, 5)?;
        self.filed = Some(Filed { target: ctx.validators[5].public.clone(), fine });
        Ok(())
    }

    /// A vote of test validator `validator` for the complaint filed, by its place in the current set.
    fn vote(&mut self, validator: usize, label: &'static str) -> Result<()> {
        let v = &self.ctx.validators[validator];
        let set = current_set(&self.sb)?;
        let (election, complaint) = filed(&self.sb)?;
        let (idx, _, weight) = set.members.iter().find(|m| m.1 == v.public).cloned().with_context(|| format!("validator {validator} is not in the current set"))?;
        self.step(label);
        let input = Input::Message { src: Box::new(masterchain(&v.wallet)?), value: EVER, body: messages::vote(&v.key, messages::VOTE_TAG, idx, election, &complaint, false)?, bounced: false };
        Driver::run(self, &input)?;
        self.votes.push(Vote { record: self.records.len() - 1, validator, set: set.hash, weight, total: set.total, election, complaint });
        Ok(())
    }

    /// The elected set takes over: the elector sees it installed, then it starts.
    fn set_changes(&mut self) -> Result<()> {
        let ctx = self.ctx;
        self.step("the elector sees its set installed");
        self.block(vec![])?;
        self.step("the elected set starts");
        states::start_set(ctx, self)?;
        Ok(())
    }

    /// The set retires, its hold time passes, and every validator, with `others`, asks for what the elector
    /// owes it.
    fn settle(&mut self, others: &[MsgAddressInt]) -> Result<()> {
        let ctx = self.ctx;
        self.step("another set replaces the elected one");
        states::retire(ctx, self)?;
        self.step("the hold time ends");
        states::unfreeze_due(self)?;
        self.block(vec![])?;
        self.step("everyone recovers what the elector owes");
        let mut inputs = Vec::new();
        for v in &ctx.validators {
            inputs.push(recover(&masterchain(&v.wallet)?, v.i as u64)?);
        }
        for (i, other) in others.iter().enumerate() {
            inputs.push(recover(other, 1000 + i as u64)?);
        }
        self.block(inputs)?;
        self.settled = true;
        Ok(())
    }
}

fn recover(from: &MsgAddressInt, query: u64) -> Result<Input> {
    Ok(Input::Message { src: Box::new(from.clone()), value: EVER, body: messages::query(messages::RECOVER_STAKE, query)?, bounced: false })
}

/// The current validator set, as the sandbox publishes it in param 34.
pub struct SetInfo {
    pub hash: UInt256,
    pub total: u64,
    /// each member's place, public key and weight
    pub members: Vec<(u16, UInt256, u64)>,
}

/// Reads `validators_ext#12` with entries `validator#53` or `validator_addr#73`, the only form the suite
/// publishes and the elector builds.
pub fn current_set(sb: &Sandbox) -> Result<SetInfo> {
    let cell = sb.param(34)?.context("no current validator set")?;
    let mut s = SliceData::load_cell(cell.clone())?;
    anyhow::ensure!(s.get_next_byte()? == 0x12, "the current set is not validators_ext#12");
    s.move_by(32 + 32 + 16 + 16)?;
    let total = s.get_next_u64()?;
    let mut members = Vec::new();
    dict(16, &mut s)?.iterate_slices(|mut key, mut value| {
        let idx = key.get_next_u16()?;
        value.move_by(8 + 32)?;
        members.push((idx, value.get_next_hash()?, value.get_next_u64()?));
        Ok(true)
    })?;
    Ok(SetInfo { hash: cell.repr_hash(), total, members })
}

pub struct Scenario {
    pub name: &'static str,
    script: fn(&mut Rec) -> Result<()>,
}

/// The scenarios, in the order of the report. Names are stable, as the cases' are.
pub fn scenarios() -> Vec<Scenario> {
    fn to_complaint(r: &mut Rec) -> Result<()> {
        r.upgrade()?;
        r.election()?;
        r.complain()
    }
    fn three_votes(r: &mut Rec) -> Result<()> {
        r.vote(0, "validator 0 votes, 30% of the weight")?;
        r.vote(1, "validator 1 votes, 55% so far")?;
        r.vote(2, "validator 2 votes, 70% so far")
    }
    vec![
        Scenario { name: "vote: three validators' votes pass 2/3, the target fined", script: |r| {
            to_complaint(r)?;
            three_votes(r)
        } },
        Scenario { name: "vote: the same validator again", script: |r| {
            to_complaint(r)?;
            r.vote(0, "validator 0 votes, 30% of the weight")?;
            r.vote(0, "validator 0 votes again")
        } },
        Scenario { name: "vote: after the complaint was accepted", script: |r| {
            to_complaint(r)?;
            three_votes(r)?;
            r.vote(3, "validator 3 votes after that")
        } },
        Scenario { name: "vote: the set changes before 2/3", script: |r| {
            to_complaint(r)?;
            r.vote(0, "validator 0 votes, 30% of the weight")?;
            r.vote(1, "validator 1 votes, 55% so far")?;
            r.set_changes()?;
            r.vote(10, "validator 10 of the new set votes")
        } },
        Scenario { name: "vote: the set changes after the complaint was accepted", script: |r| {
            to_complaint(r)?;
            three_votes(r)?;
            r.set_changes()?;
            r.vote(10, "validator 10 of the new set votes")
        } },
        Scenario { name: "lifecycle: an election, to the last recovered stake", script: |r| {
            r.upgrade()?;
            r.election()?;
            r.set_changes()?;
            r.settle(&[])
        } },
        Scenario { name: "lifecycle: a fined validator, to the last recovered stake", script: |r| {
            to_complaint(r)?;
            three_votes(r)?;
            r.set_changes()?;
            let complainer = r.ctx.stranger.clone();
            r.settle(&[complainer])
        } },
        Scenario { name: "after upgrade: an open election is held and its set installed", script: |r| {
            let ctx = r.ctx;
            r.block(vec![])?;
            states::open_election(ctx, r)?;
            states::bid(ctx, r, VALIDATORS)?;
            r.upgrade()?;
            r.step("the elections are held");
            states::close(r)?;
            r.block(vec![])?;
            r.step("the config contract accepts the set");
            states::answer_set(r, true)?;
            r.set_changes()
        } },
        Scenario { name: "after upgrade: frozen stakes unfreeze and are recovered", script: |r| {
            r.election()?;
            r.set_changes()?;
            r.upgrade()?;
            r.settle(&[])
        } },
        Scenario { name: "after upgrade: a complaint filed before it is voted on", script: |r| {
            r.election()?;
            r.complain()?;
            r.upgrade()?;
            three_votes(r)
        } },
        Scenario { name: "after upgrade: a complaint voted on before and after it", script: |r| {
            r.election()?;
            r.complain()?;
            r.vote(0, "validator 0 votes before the upgrade, 30% of the weight")?;
            r.upgrade()?;
            r.vote(1, "validator 1 votes after it")?;
            r.vote(2, "validator 2 votes after it")
        } },
    ]
}

/// One step of a scenario on both codes: every transaction of the step as one run.
pub struct StepOutcome {
    pub label: &'static str,
    pub current: Run,
    pub new: Run,
}

/// A scenario's two runs, step by step, and the rules each run broke.
pub struct ScenarioOutcome {
    pub name: &'static str,
    pub steps: Vec<StepOutcome>,
    /// why the run on the candidate could not go on
    pub stopped: Option<String>,
    pub broken: (Vec<Violation>, Vec<Violation>),
}

/// A step's transactions as one run: all must succeed; the messages in order; the data after the last.
fn merged(runs: &[&Run]) -> Run {
    let mut trace = Trace::default();
    for run in runs {
        trace.sites.extend(run.trace.sites.iter().cloned());
        trace.kinds.extend(run.trace.kinds.iter().cloned());
    }
    // where the step stopped: in its first transaction that failed
    trace.last = runs.iter().find(|r| r.exit != 0).and_then(|r| r.trace.last.clone());
    Run {
        accepted: runs.iter().all(|r| r.accepted),
        success: runs.iter().all(|r| r.success),
        exit: runs.iter().map(|r| r.exit).find(|exit| *exit != 0).unwrap_or(0),
        data: runs.last().and_then(|r| r.data.clone()),
        sent: runs.iter().flat_map(|r| r.sent.iter().cloned()).collect(),
        gas: runs.iter().map(|r| r.gas).sum(),
        values: None,
        trace,
    }
}

/// The transactions of step `i`.
fn step_runs<'r>(rec: &'r Rec, i: usize) -> Vec<&'r Run> {
    rec.records.iter().filter(|r| r.step == Some(i)).map(|r| &r.run).collect()
}

/// A step nothing ran in: a run that stopped before it.
fn nothing() -> Run {
    Run { accepted: true, success: true, exit: 0, data: None, sent: vec![], gas: 0, values: None, trace: Trace::default() }
}

/// Runs every scenario twice from genesis: with the current code installed where the script upgrades, and
/// with the candidate. A script that cannot run to its end on the current code is the suite's failure; one
/// that stops on the candidate is an outcome, and reported.
pub fn run(ctx: &Ctx, genesis: &Sandbox, current: (&Cell, &UInt256), candidate: (&Cell, &UInt256)) -> Result<Vec<ScenarioOutcome>> {
    let mut outcomes = Vec::new();
    for scenario in scenarios() {
        let play = |code| {
            let mut rec = Rec::new(ctx, genesis.clone(), code);
            let stopped = (scenario.script)(&mut rec).err().map(|e| format!("{e:#}"));
            (rec, stopped)
        };
        let ((a, a_stopped), (b, stopped)) = (play(current), play(candidate));
        if let Some(why) = a_stopped {
            anyhow::bail!("the scenario \"{}\" cannot run on the current elector: {why}", scenario.name);
        }
        let steps = (0..a.steps.len().max(b.steps.len()))
            .filter_map(|i| {
                let (x, y) = (step_runs(&a, i), step_runs(&b, i));
                let label = a.steps.get(i).or(b.steps.get(i)).copied()?;
                (!x.is_empty() || !y.is_empty()).then(|| StepOutcome {
                    label,
                    current: if x.is_empty() { nothing() } else { merged(&x) },
                    new: if y.is_empty() { nothing() } else { merged(&y) },
                })
            })
            .collect();
        let broken = (rules::check(&a), rules::check(&b));
        outcomes.push(ScenarioOutcome { name: scenario.name, steps, stopped, broken });
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_unique_names_its_group_and_is_no_cases_name() {
        let scenarios = scenarios();
        let names: std::collections::HashSet<_> = scenarios.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), scenarios.len());
        assert!(scenarios.iter().all(|s| ["vote: ", "lifecycle: ", "after upgrade: "].iter().any(|group| s.name.starts_with(group))));
        let cases: std::collections::HashSet<_> = super::super::cases::cases().iter().map(|c| c.name).collect();
        assert!(names.is_disjoint(&cases));
    }

    #[test]
    fn a_steps_transactions_read_as_one_run() {
        let run = |success: bool, exit: i32, gas: i64| Run { accepted: true, success, exit, data: None, sent: vec![], gas, values: None, trace: Trace::default() };
        let (a, b, c) = (run(true, 0, 10), run(false, 37, 20), run(true, 0, 5));
        let all = merged(&[&a, &b, &c]);
        assert_eq!((all.success, all.exit, all.gas), (false, 37, 35));
        assert!(merged(&[&a, &c]).success);
    }
}
