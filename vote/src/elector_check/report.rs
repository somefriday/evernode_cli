//! The report: one row per method, then one block per changed case, in words. Red marks a change in result
//! or messages, what the elector decides and sends; yellow a change in storage alone; gas is never coloured.

use std::collections::{BTreeSet, HashSet};
use std::io::IsTerminal;

use ever_block::{Cell, Deserializable, Grams, SliceData, UInt256};

use super::cases::{NotRun, Outcome, method};
use super::sandbox::{EVER, Run, Sent};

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
        let (c, n) = (&o.current, &o.new);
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

/// The table and the changed cases' blocks, each line indented under the lines' text.
pub fn details(outcomes: &[Outcome], colour: &Colour) -> Vec<String> {
    let mut methods: Vec<&str> = Vec::new();
    for o in outcomes {
        if !methods.contains(&method(o.name)) {
            methods.push(method(o.name));
        }
    }
    let width = methods.iter().map(|m| m.len()).max().unwrap_or(6).max(6);
    let mut lines = vec![format!("{INDENT}{:<width$}  CASES  SAME  CHANGED  RESULT  STORAGE  MESSAGES  GAS", "METHOD")];
    for m in &methods {
        let rows: Vec<(&Outcome, Diff)> = outcomes.iter().filter(|o| method(o.name) == *m).map(|o| (o, Diff::of(o))).collect();
        let changed = rows.iter().filter(|(_, d)| d.changed()).count();
        let result = rows.iter().filter(|(_, d)| d.result).count();
        let storage = rows.iter().filter(|(_, d)| !d.storage.is_empty()).count();
        let messages = rows.iter().filter(|(_, d)| d.messages).count();
        let gas: Vec<i64> = rows.iter().map(|(_, d)| d.gas).collect();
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
    let changed: Vec<(&Outcome, Diff)> = outcomes.iter().map(|o| (o, Diff::of(o))).filter(|(_, d)| d.changed()).collect();
    if !changed.is_empty() {
        lines.push(String::new());
        lines.push(format!("{INDENT}CHANGED CASES"));
    }
    for (o, d) in changed {
        lines.push(format!("{INDENT}{}", colour.paint(o.name.to_string(), d.result || d.messages, true)));
        if d.result {
            lines.push(format!("{INDENT}    result    current: {}    new: {}", result_words(&o.current), result_words(&o.new)));
        }
        if d.messages {
            let values = sent_words(&o.current, false) == sent_words(&o.new, false);
            lines.push(format!("{INDENT}    messages  current: {}    new: {}", sent_words(&o.current, values), sent_words(&o.new, values)));
        }
        if !d.storage.is_empty() {
            let verb = if d.storage.len() == 1 { "differs" } else { "differ" };
            lines.push(format!("{INDENT}    storage   {} {verb}", join_and(&d.storage)));
        }
    }
    lines
}

fn join_and(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The instructions line's facts: the candidate's sites and kinds the cases ran, the kinds the current
/// elector does not run, and where ever-vm met an instruction it does not know.
pub struct Instructions {
    pub sites: usize,
    pub kinds: usize,
    pub new_kinds: Vec<String>,
    /// the case, and the site (cell hash, bit offset) of the instruction
    pub unknown: Option<(&'static str, UInt256, usize)>,
}

impl Instructions {
    pub fn of(outcomes: &[Outcome]) -> Self {
        let mut sites: HashSet<(UInt256, usize)> = HashSet::new();
        let (mut kinds, mut current_kinds) = (BTreeSet::new(), BTreeSet::new());
        let mut unknown = None;
        for o in outcomes {
            sites.extend(o.new.trace.sites.iter().cloned());
            kinds.extend(o.new.trace.kinds.iter().cloned());
            current_kinds.extend(o.current.trace.kinds.iter().cloned());
            // exit code 6: an instruction ever-vm does not know
            if unknown.is_none() && o.new.exit == 6 && o.current.exit != 6 {
                let (cell, offset) = o.new.trace.exception_at.clone().unwrap_or_default();
                unknown = Some((o.name, cell, offset));
            }
        }
        let new_kinds = kinds.difference(&current_kinds).cloned().collect();
        Instructions { sites: sites.len(), kinds: kinds.len(), new_kinds, unknown }
    }
}

/// The cases that did not run, with their reasons: `2 not run: param 16's minimum number of validators is 1`.
pub fn not_run(cases: &[NotRun]) -> Option<String> {
    let mut reasons: Vec<&str> = Vec::new();
    for case in cases {
        if !reasons.contains(&case.reason.as_str()) {
            reasons.push(&case.reason);
        }
    }
    (!cases.is_empty()).then(|| format!("{} not run: {}", cases.len(), reasons.join("; ")))
}

/// The cases that did not run, by name, under the changed cases.
pub fn not_run_details(cases: &[NotRun]) -> Vec<String> {
    if cases.is_empty() {
        return vec![];
    }
    let mut lines = vec![String::new(), format!("{INDENT}NOT RUN")];
    lines.extend(cases.iter().map(|c| format!("{INDENT}{}: {}", c.name, c.reason)));
    lines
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
        let same = Outcome { name: "x: y", current: run(0, None, 1), new: Run { gas: 300, ..run(0, None, 1) } };
        let d = Diff::of(&same);
        assert!(!d.changed());
        assert_eq!(d.gas, 200);
        let answered = Outcome { name: "x: y", current: run(0, Some(0xf2676350), 1), new: run(0, Some(0xf2676355), 1) };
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
        unknown.trace.exception_at = Some((UInt256::from([7; 32]), 118));
        let outcomes = [Outcome { name: "x: y", current: run(0, None, 1), new: unknown }];
        let found = Instructions::of(&outcomes);
        assert_eq!(found.unknown, Some(("x: y", UInt256::from([7; 32]), 118)));
    }

    #[test]
    fn cases_that_did_not_run_are_counted_with_their_reasons() {
        let reason = || "param 16's minimum number of validators is 1".to_string();
        let cases = [NotRun { name: "a: b", reason: reason() }, NotRun { name: "c: d", reason: reason() }];
        assert_eq!(not_run(&cases).unwrap(), "2 not run: param 16's minimum number of validators is 1");
        assert_eq!(not_run(&[]), None);
        assert_eq!(not_run_details(&cases)[2], format!("{INDENT}a: b: param 16's minimum number of validators is 1"));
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
