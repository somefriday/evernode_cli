//! The report: one row per method, then one block per changed case, in words. Red marks a change in result
//! or messages, what the elector decides and sends; yellow a change in storage alone; gas is never coloured.

use std::collections::{BTreeSet, HashSet};
use std::io::IsTerminal;

use ever_block::{Cell, Deserializable, Grams, SliceData, UInt256};

use super::cases::{Outcome, method};
use super::rules::{RULES, Violation};
use super::sandbox::{EVER, Run, Sent};
use super::scenarios::ScenarioOutcome;

/// Where the table and the case blocks start: under the lines' text.
const INDENT: &str = "             ";

/// How a case's two runs differ.
pub struct Diff {
    pub result: bool,
    /// the storage fields that differ
    pub storage: Vec<&'static str>,
    pub messages: bool,
    pub gas: i64,
}

impl Diff {
    pub fn of(o: &Outcome) -> Self {
        Self::between(&o.current, &o.new)
    }

    /// How the candidate's run `n` differs from the current code's run `c`.
    pub fn between(c: &Run, n: &Run) -> Self {
        let result = (c.accepted, c.success, c.exit, &c.values) != (n.accepted, n.success, n.exit, &n.values);
        let storage = match (&c.data, &n.data) {
            (Some(a), Some(b)) if a.repr_hash() != b.repr_hash() => fields_that_differ(a, b),
            _ => vec![],
        };
        Diff { result, storage, messages: c.sent != n.sent, gas: n.gas - c.gas }
    }

    pub fn changed(&self) -> bool {
        self.result || self.messages || !self.storage.is_empty()
    }
}

/// The fields of TON's elector storage, in order.
const FIELDS: [&str; 6] = ["elect", "credits", "past_elections", "grams", "active_id", "active_hash"];

fn fields(data: &Cell) -> Option<Vec<String>> {
    let mut s = SliceData::load_cell(data.clone()).ok()?;
    let mut out = Vec::new();
    for _ in 0..3 {
        out.push(match s.get_next_bit().ok()? {
            true => s.checked_drain_reference().ok()?.repr_hash().to_hex_string(),
            false => "none".into(),
        });
    }
    out.push(Grams::construct_from(&mut s).ok()?.to_string());
    out.push(s.get_next_u32().ok()?.to_string());
    out.push(s.get_next_hash().ok()?.to_hex_string());
    Some(out)
}

fn fields_that_differ(a: &Cell, b: &Cell) -> Vec<&'static str> {
    match (fields(a), fields(b)) {
        (Some(a), Some(b)) => FIELDS.iter().zip(a.iter().zip(&b)).filter(|(_, (x, y))| x != y).map(|(f, _)| *f).collect(),
        _ => vec!["the data"],
    }
}

/// An answer's op in words.
fn answer_words(sent: &Sent) -> String {
    if sent.bounced {
        return "bounces it".into();
    }
    let Some(op) = sent.op else { return "sends a transfer".into() };
    let reason = |words: &[&str]| sent.arg.and_then(|r| words.get(r as usize).copied()).map(|w| format!(": {w}")).unwrap_or_default();
    match op {
        0xee6f454c => format!(
            "returns the stake{}",
            reason(&["no election open, or not from the masterchain", "a wrong signature", "below 1/4096 of the total", "another election", "the key bid from another wallet", "below the minimum stake", "max_factor below 1"])
        ),
        0xf374484c => "confirms the stake".into(),
        0xf96f7324 => "sends the credit".into(),
        0xfffffffe => "refuses it".into(),
        0xffffffff => "answers unknown or refused".into(),
        0xce436f64 => "confirms the upgrade".into(),
        0xf2676350 => "accepts the complaint".into(),
        0xf2676351..=0xf2676359 => {
            let words = ["", "not from the masterchain", "the election not found", "an invalid complaint", "expired", "not enough money", "no such validator", "the fine above the stake", "the fine not above the price", "already filed"];
            format!("refuses the complaint: {}", words[(op - 0xf2676350) as usize])
        }
        0xd674523d => "ignores the vote: the complaint already decided".into(),
        0xd674523e => "refuses the vote: the election not found".into(),
        0xd674523f => "refuses the vote: the complaint not found".into(),
        0xd6745240 => "answers voted already".into(),
        0xd6745241 => "registers the vote".into(),
        0xd6745242 => "registers the vote and accepts the complaint".into(),
        0x4e565354 => "sends the set to the config contract".into(),
        op => format!("sends op 0x{op:08x}"),
    }
}

fn tokens(nano: u128) -> String {
    let whole = nano / EVER;
    let frac = nano % EVER;
    if frac == 0 { format!("{whole}") } else { format!("{whole}.{}", format!("{frac:09}").trim_end_matches('0')) }
}

/// What a run sent, in words; with each message's value when the words alone are the same for both runs.
fn sent_words(run: &Run, values: bool) -> String {
    if run.sent.is_empty() {
        return "sends nothing".into();
    }
    let words: Vec<String> = run
        .sent
        .iter()
        .map(|s| if values { format!("{}, {} tokens", answer_words(s), tokens(s.value)) } else { answer_words(s) })
        .collect();
    words.join("; ")
}

fn result_words(run: &Run) -> String {
    match (run.accepted, run.success, &run.values) {
        (false, _, _) => format!("does not accept it (exit code {})", run.exit),
        (true, false, _) => format!("fails with exit code {}", run.exit),
        (true, true, Some(values)) => format!("returns {}", abbreviate(values)),
        (true, true, None) => "succeeds".into(),
    }
}

fn abbreviate(text: &str) -> String {
    if text.chars().count() <= 60 { text.into() } else { format!("{}…", text.chars().take(60).collect::<String>()) }
}

fn gas_range(gas: &[i64]) -> String {
    let (min, max) = (gas.iter().min().copied().unwrap_or(0), gas.iter().max().copied().unwrap_or(0));
    let signed = |g: i64| if g > 0 { format!("+{g}") } else { g.to_string() };
    match (min, max) {
        (0, 0) => "same".into(),
        (a, b) if a == b => signed(a),
        (a, b) => format!("{}..{}", signed(a), signed(b)),
    }
}

pub struct Colour {
    on: bool,
}

impl Colour {
    /// On a terminal only, and never with `NO_COLOR`.
    pub fn detect() -> Self {
        Self { on: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) }
    }

    fn paint(&self, text: String, red: bool, yellow: bool) -> String {
        match (self.on, red, yellow) {
            (true, true, _) => format!("\x1b[31m{text}\x1b[0m"),
            (true, false, true) => format!("\x1b[33m{text}\x1b[0m"),
            _ => text,
        }
    }
}

fn count(n: usize) -> String {
    if n == 0 { "-".into() } else { n.to_string() }
}

/// A case or a scenario in the report: a case is one step without a label.
struct Entry<'a> {
    name: &'a str,
    steps: Vec<(Option<&'a str>, Diff, &'a Run, &'a Run)>,
    /// why a scenario's run on the candidate could not go on
    stopped: Option<&'a str>,
}

impl Entry<'_> {
    fn result(&self) -> bool {
        self.steps.iter().any(|(_, d, ..)| d.result) || self.stopped.is_some()
    }

    fn storage(&self) -> bool {
        self.steps.iter().any(|(_, d, ..)| !d.storage.is_empty())
    }

    fn messages(&self) -> bool {
        self.steps.iter().any(|(_, d, ..)| d.messages)
    }

    fn changed(&self) -> bool {
        self.result() || self.storage() || self.messages()
    }

    fn gas(&self) -> i64 {
        self.steps.iter().map(|(_, d, ..)| d.gas).sum()
    }
}

fn entries<'a>(outcomes: &'a [Outcome], scenarios: &'a [ScenarioOutcome]) -> Vec<Entry<'a>> {
    let cases = outcomes.iter().map(|o| Entry { name: o.name, steps: vec![(None, Diff::of(o), &o.current, &o.new)], stopped: None });
    let scenarios = scenarios.iter().map(|s| Entry {
        name: s.name,
        steps: s.steps.iter().map(|step| (Some(step.label), Diff::between(&step.current, &step.new), &step.current, &step.new)).collect(),
        stopped: s.stopped.as_deref(),
    });
    cases.chain(scenarios).collect()
}

/// How many cases and scenarios there are, and how many of them changed.
pub fn counts(outcomes: &[Outcome], scenarios: &[ScenarioOutcome]) -> (usize, usize) {
    let all = entries(outcomes, scenarios);
    (all.len(), all.iter().filter(|e| e.changed()).count())
}

/// The table and the changed cases' blocks, each line indented under the lines' text.
pub fn details(outcomes: &[Outcome], scenarios: &[ScenarioOutcome], colour: &Colour) -> Vec<String> {
    let all = entries(outcomes, scenarios);
    let mut methods: Vec<&str> = Vec::new();
    for e in &all {
        if !methods.contains(&method(e.name)) {
            methods.push(method(e.name));
        }
    }
    let width = methods.iter().map(|m| m.len()).max().unwrap_or(6).max(6);
    let mut lines = vec![format!("{INDENT}{:<width$}  CASES  SAME  CHANGED  RESULT  STORAGE  MESSAGES  GAS", "METHOD")];
    for m in &methods {
        let rows: Vec<&Entry> = all.iter().filter(|e| method(e.name) == *m).collect();
        let changed = rows.iter().filter(|e| e.changed()).count();
        let result = rows.iter().filter(|e| e.result()).count();
        let storage = rows.iter().filter(|e| e.storage()).count();
        let messages = rows.iter().filter(|e| e.messages()).count();
        let gas: Vec<i64> = rows.iter().map(|e| e.gas()).collect();
        let row = format!(
            "{:<width$}  {:>5}  {:>4}  {:>7}  {:>6}  {:>7}  {:>8}  ",
            m,
            rows.len(),
            rows.len() - changed,
            count(changed),
            count(result),
            count(storage),
            count(messages)
        );
        lines.push(format!("{INDENT}{}{}", colour.paint(row, result + messages > 0, storage > 0), gas_range(&gas)));
    }
    let changed: Vec<&Entry> = all.iter().filter(|e| e.changed()).collect();
    if !changed.is_empty() {
        lines.push(String::new());
        lines.push(format!("{INDENT}CHANGED CASES"));
    }
    for e in changed {
        lines.push(format!("{INDENT}{}", colour.paint(e.name.to_string(), e.result() || e.messages(), true)));
        for (number, (label, d, current, new)) in e.steps.iter().enumerate() {
            if !d.changed() {
                continue;
            }
            // a scenario names the step, and its lines go a level deeper
            let pad = match label {
                Some(label) => {
                    lines.push(format!("{INDENT}    step {}, {label}", number + 1));
                    "        "
                }
                None => "    ",
            };
            if d.result {
                lines.push(format!("{INDENT}{pad}result    current: {}    new: {}", result_words(current), result_words(new)));
            }
            if d.messages && current.sent.len().max(new.sent.len()) > MANY {
                lines.extend(many_messages(current, new).into_iter().map(|text| format!("{INDENT}{pad}{text}")));
            } else if d.messages {
                let values = sent_words(current, false) == sent_words(new, false);
                lines.push(format!("{INDENT}{pad}messages  current: {}    new: {}", sent_words(current, values), sent_words(new, values)));
            }
            if !d.storage.is_empty() {
                let verb = if d.storage.len() == 1 { "differs" } else { "differ" };
                lines.push(format!("{INDENT}{pad}storage   {} {verb}", join_and(&d.storage)));
            }
        }
        if let Some(why) = e.stopped {
            lines.push(format!("{INDENT}    new: cannot go on: {why}"));
        }
    }
    lines
}

/// Above this many messages in a step, the report names only those that differ.
const MANY: usize = 3;

/// A step that sends many messages, such as every validator's recovered stake: how many each code sent, and
/// the first few that differ, by their place in the order sent.
fn many_messages(current: &Run, new: &Run) -> Vec<String> {
    let (c, n) = (&current.sent, &new.sent);
    let words = |s: &Sent| format!("{}, {} tokens", answer_words(s), tokens(s.value));
    let differ: Vec<usize> = (0..c.len().max(n.len())).filter(|i| c.get(*i) != n.get(*i)).collect();
    let mut lines = vec![format!("messages  current sends {}, new sends {}; {} differ", c.len(), n.len(), differ.len())];
    for i in differ.iter().take(MANY) {
        let side = |sent: Option<&Sent>| sent.map(words).unwrap_or_else(|| "nothing".into());
        lines.push(format!("          message {}  current: {}    new: {}", i + 1, side(c.get(*i)), side(n.get(*i))));
    }
    if differ.len() > MANY {
        lines.push(format!("          and {} more", differ.len() - MANY));
    }
    lines
}

/// The safety rules' line: whether the candidate kept every rule in every case and scenario, and the same for
/// the current elector, which never fails the review. Then one line for each rule broken.
pub fn rules(outcomes: &[Outcome], scenarios: &[ScenarioOutcome]) -> (bool, String, Vec<String>) {
    let broken = |case: fn(&Outcome) -> &Vec<Violation>, scenario: fn(&ScenarioOutcome) -> &Vec<Violation>| -> Vec<(&str, &Violation)> {
        let cases = outcomes.iter().flat_map(|o| case(o).iter().map(move |v| (o.name, v)));
        cases.chain(scenarios.iter().flat_map(|s| scenario(s).iter().map(move |v| (s.name, v)))).collect()
    };
    let (current, new) = (broken(|o| &o.broken.0, |s| &s.broken.0), broken(|o| &o.broken.1, |s| &s.broken.1));
    let names = |found: &[(&str, &Violation)]| -> Vec<&str> { RULES.iter().copied().filter(|rule| found.iter().any(|(_, v)| v.rule == *rule)).collect() };
    let held = |found: &[(&str, &Violation)]| match names(found).as_slice() {
        [] => format!("{} held", RULES.len()),
        broke => format!("breaks {}", join_and(broke)),
    };
    let text = match names(&new).as_slice() {
        [] => format!(
            "{} rules held in {} cases and at every step of {} scenarios (current elector: {})",
            RULES.len(),
            outcomes.len(),
            scenarios.len(),
            held(&current)
        ),
        broke => format!("the candidate breaks {} (current elector: {})", join_and(broke), held(&current)),
    };
    // one line for a rule broken in a step: its first transaction's, and how many more broke it there
    let describe = |code: &str, found: &[(&str, &Violation)]| -> Vec<String> {
        let mut places: Vec<(&str, &str, Option<&str>)> = Vec::new();
        let mut lines: Vec<(String, usize)> = Vec::new();
        for (name, v) in found {
            let place = (v.rule, *name, v.step);
            match places.iter().position(|seen| *seen == place) {
                Some(i) => lines[i].1 += 1,
                None => {
                    let step = v.step.map(|step| format!(", {step}")).unwrap_or_default();
                    places.push(place);
                    lines.push((format!("{INDENT}{code} breaks {}: {name}{step}: {}", v.rule, v.text), 0));
                }
            }
        }
        lines.into_iter().map(|(line, more)| if more == 0 { line } else { format!("{line}; {more} more in this step") }).collect()
    };
    let lines = describe("new", &new).into_iter().chain(describe("current", &current)).collect();
    (new.is_empty(), text, lines)
}

fn join_and(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The instructions line's facts: the candidate's kinds the cases ran, the kinds the current elector does not
/// run, and where ever-vm met an instruction it does not know.
pub struct Instructions {
    pub kinds: usize,
    pub new_kinds: Vec<String>,
    /// the case, and the site (cell hash, bit offset) of the instruction
    pub unknown: Option<(&'static str, UInt256, usize)>,
}

impl Instructions {
    /// Every instruction site of the candidate that a case or a scenario ran.
    pub fn sites(outcomes: &[Outcome], scenarios: &[ScenarioOutcome]) -> HashSet<(UInt256, usize)> {
        let cases = outcomes.iter().map(|o| &o.new);
        let steps = scenarios.iter().flat_map(|s| s.steps.iter().map(|step| &step.new));
        cases.chain(steps).flat_map(|run| run.trace.sites.iter().cloned()).collect()
    }

    pub fn of(outcomes: &[Outcome], scenarios: &[ScenarioOutcome]) -> Self {
        let (mut kinds, mut current_kinds) = (BTreeSet::new(), BTreeSet::new());
        let mut unknown = None;
        let cases = outcomes.iter().map(|o| (o.name, &o.current, &o.new));
        let steps = scenarios.iter().flat_map(|s| s.steps.iter().map(move |step| (s.name, &step.current, &step.new)));
        for (name, current, new) in cases.chain(steps) {
            kinds.extend(new.trace.kinds.iter().cloned());
            current_kinds.extend(current.trace.kinds.iter().cloned());
            // exit code 6: an instruction ever-vm does not know, the last one it tried
            if unknown.is_none() && new.exit == 6 && current.exit != 6 {
                let (cell, offset) = new.trace.last.clone().unwrap_or_default();
                unknown = Some((name, cell, offset));
            }
        }
        let new_kinds = kinds.difference(&current_kinds).cloned().collect();
        Instructions { kinds: kinds.len(), new_kinds, unknown }
    }
}

/// `1,234`
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elector_check::sandbox::Trace;

    fn run(exit: i32, op: Option<u32>, data: u8) -> Run {
        let data = {
            let mut b = ever_block::BuilderData::new();
            ever_block::IBitstring::append_u8(&mut b, data).unwrap();
            b.into_cell().unwrap()
        };
        let sent = op.map(|op| vec![Sent { dst: None, value: EVER, bounce: true, bounced: false, op: Some(op), arg: None, body: UInt256::default() }]).unwrap_or_default();
        Run { accepted: true, success: exit == 0, exit, data: Some(data), sent, gas: 100, values: None, trace: Trace::default() }
    }

    #[test]
    fn a_case_changes_with_its_result_storage_or_messages_and_never_with_gas() {
        let same = Outcome { name: "x: y", current: run(0, None, 1), new: Run { gas: 300, ..run(0, None, 1) }, broken: (vec![], vec![]) };
        let d = Diff::of(&same);
        assert!(!d.changed());
        assert_eq!(d.gas, 200);
        let answered = Outcome { name: "x: y", current: run(0, Some(0xf2676350), 1), new: run(0, Some(0xf2676355), 1), broken: (vec![], vec![]) };
        assert!(Diff::of(&answered).messages);
        assert_eq!(answer_words(&answered.new.sent[0]), "refuses the complaint: not enough money");
    }

    #[test]
    fn storage_changes_name_their_fields() {
        let cell = |grams: u128, active: u32| {
            let mut b = ever_block::BuilderData::new();
            for _ in 0..3 {
                ever_block::IBitstring::append_bit_zero(&mut b).unwrap();
            }
            ever_block::Serializable::write_to(&Grams::new(grams).unwrap(), &mut b).unwrap();
            ever_block::IBitstring::append_u32(&mut b, active).unwrap();
            b.append_raw(&[0; 32], 256).unwrap();
            b.into_cell().unwrap()
        };
        assert_eq!(fields_that_differ(&cell(1, 0), &cell(2, 0)), vec!["grams"]);
        assert_eq!(join_and(&fields_that_differ(&cell(1, 0), &cell(2, 5))), "grams and active_id");
    }

    #[test]
    fn an_instruction_ever_vm_does_not_know_is_named_with_its_case() {
        let mut unknown = run(6, None, 1);
        unknown.trace.last = Some((UInt256::from([7; 32]), 118));
        let outcomes = [Outcome { name: "x: y", current: run(0, None, 1), new: unknown, broken: (vec![], vec![]) }];
        let found = Instructions::of(&outcomes, &[]);
        assert_eq!(found.unknown, Some(("x: y", UInt256::from([7; 32]), 118)));
    }

    #[test]
    fn the_rules_line_counts_cases_and_scenarios_and_names_what_the_candidate_broke() {
        let case = |broken: Vec<Violation>| Outcome { name: "x: y", current: run(0, None, 1), new: run(0, None, 1), broken: (vec![], broken) };
        let (kept, text, lines) = rules(&[case(vec![]), case(vec![])], &[]);
        assert!(kept && lines.is_empty());
        assert_eq!(text, "5 rules held in 2 cases and at every step of 0 scenarios (current elector: 5 held)");
        let violation = Violation { rule: "authority", step: None, text: "the code changes".into() };
        let (kept, text, lines) = rules(&[case(vec![violation])], &[]);
        assert!(!kept);
        assert_eq!(text, "the candidate breaks authority (current elector: 5 held)");
        assert_eq!(lines, [format!("{INDENT}new breaks authority: x: y: the code changes")]);
        // a rule broken by several transactions of one step: the first, and how many more
        let again = |text: &str| Violation { rule: "books", step: Some("everyone recovers"), text: text.into() };
        let (_, _, lines) = rules(&[case(vec![again("owes 5"), again("owes 6"), again("owes 7")])], &[]);
        assert_eq!(lines, [format!("{INDENT}new breaks books: x: y, everyone recovers: owes 5; 2 more in this step")]);
    }

    #[test]
    fn numbers_read_as_numbers() {
        assert_eq!(thousands(2189), "2,189");
        assert_eq!(thousands(97), "97");
        assert_eq!(gas_range(&[0, 0]), "same");
        assert_eq!(gas_range(&[118, 242, 130]), "+118..+242");
        assert_eq!(tokens(1_500_000_000), "1.5");
    }
}
