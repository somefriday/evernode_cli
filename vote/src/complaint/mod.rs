//! Complaints against validators, as TON's elector keeps them (`register_complaint`, `register_vote`,
//! `punish`), read from the elector's own storage through the endpoint.
//!
//! A complaint asks the elector to fine a validator's stake that is frozen in one election. It passes once
//! validators holding more than 2/3 of the current set's weight have voted for it. The votes count within one
//! set and start over when the set changes. The fine then leaves the stake at once: the filer is credited an
//! eighth of it, at most eight times what filing cost, and the elector keeps the rest for later bonuses.

use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use ever_block::UInt256;
use tycho_types::models::{AccountState, OptionalAccount};
use tycho_types::prelude::*;

use crate::config::ValidatorSet;
use crate::elector::storage::{self, Complaint, Past, Storage};
use crate::node::Net;
use crate::timeline::{span, utc};

#[derive(Subcommand)]
pub enum Cmd {
    /// List the complaints of every election whose stakes the elector holds
    List,
    /// Show one complaint: whom it accuses, the fine, the reward, and the votes
    Show {
        /// the complaint's hash, or its first 8 hex digits or more
        hash: String,
    },
}

pub fn run(net: &Net, cmd: Cmd) -> Result<()> {
    let view = View::read(net)?;
    match cmd {
        Cmd::List => list(&view),
        Cmd::Show { hash } => show(&view, &hash),
    }
    .map(|lines| lines.iter().for_each(|line| println!("{line}")))
}

/// What a complaint command reads first: the config and the elector's storage, at one moment.
pub struct View {
    pub storage: Storage,
    pub current: ValidatorSet,
    pub next: Option<ValidatorSet>,
    pub now: u32,
}

impl View {
    pub fn read(net: &Net) -> Result<Self> {
        let cfg = net.config()?;
        let elector = net.chain()?.account(&cfg.elector_address()?)?.context("the elector's account does not exist")?;
        let storage = storage::read(&crate::proposal::to_ever(&data(&elector)?)?)?;
        Ok(Self { current: cfg.current_vset()?, next: cfg.next_vset()?, storage, now: crate::now() as u32 })
    }

    /// The complaint whose hash is `hash` or starts with it, with its election.
    pub fn find(&self, hash: &str) -> Result<(&Past, &Complaint)> {
        let hash = hash.trim().trim_start_matches("0x").to_ascii_lowercase();
        ensure!(hash.len() >= 8 && hash.len() <= 64 && hash.chars().all(|c| c.is_ascii_hexdigit()), "a complaint's hash is 64 hex digits; its first 8 or more will do");
        let found: Vec<_> = self
            .storage
            .past
            .iter()
            .flat_map(|past| past.complaints.iter().map(move |c| (past, c)))
            .filter(|(_, c)| c.hash.to_hex_string().starts_with(&hash))
            .collect();
        match found.as_slice() {
            [one] => Ok(*one),
            [] => bail!("the elector holds no complaint {hash}: run complaint list"),
            _ => bail!("{} complaints start with {hash}: give more of the hash", found.len()),
        }
    }

    /// When the votes cast in the current set stop counting: when the config makes the next set current.
    fn votes_reset_at(&self) -> u32 {
        self.next.as_ref().map_or(self.current.utime_until, |next| next.utime_since)
    }
}

fn data(account: &Cell) -> Result<Cell> {
    let account = account.parse::<OptionalAccount>()?.0.context("the elector's account does not exist")?;
    let AccountState::Active(state) = account.state else { bail!("the elector's account is not active") };
    state.data.context("the elector has no data")
}

/// Where a complaint's votes stand in the current set.
#[derive(Debug, PartialEq)]
pub enum Votes {
    /// the fine has been taken
    Accepted,
    /// votes of this set: their weight, the set's total, and the voters' indexes
    Counting { voted: u64, total: u64, voters: Vec<u16> },
    /// no vote in this set: `earlier` votes were cast in a set that is gone, and count no more
    None { earlier: usize },
}

impl Votes {
    pub fn of(complaint: &Complaint, current: &ValidatorSet) -> Self {
        if complaint.accepted() {
            return Votes::Accepted;
        }
        if complaint.vset_id.as_slice() != current.id().as_array() {
            return Votes::None { earlier: complaint.voters.len() };
        }
        let weight = |idx: &u16| current.list.iter().find(|v| v.idx == *idx).map_or(0, |v| v.weight);
        Votes::Counting { voted: complaint.voters.iter().map(weight).sum(), total: current.total_weight, voters: complaint.voters.clone() }
    }

    pub fn words(&self, current: &ValidatorSet) -> String {
        match self {
            Votes::Accepted => "accepted: the fine was taken".into(),
            Votes::Counting { voted, total, voters } => {
                format!("{} of the current set's weight, from {} validator(s); it needs more than 2/3", percent(*voted, *total), voters.len())
            }
            Votes::None { earlier: 0 } => format!("none yet; it needs more than 2/3 of the current set's weight ({} validators)", current.list.len()),
            Votes::None { earlier } => format!("{earlier} vote(s) from an earlier set, which no longer count; it needs more than 2/3 of the current set's weight"),
        }
    }
}

fn list(view: &View) -> Result<Vec<String>> {
    let past = &view.storage.past;
    if past.is_empty() {
        return Ok(vec!["The elector holds no frozen stakes, so there is nothing to complain about.".into()]);
    }
    let mut lines = vec![format!("The elector holds the stakes of {} election(s).", past.len())];
    for election in past {
        let count = match election.complaints.len() {
            0 => "no complaints".to_string(),
            1 => "1 complaint".to_string(),
            n => format!("{n} complaints"),
        };
        lines.push(String::new());
        lines.push(format!("Election {}{}: {}, {count}.", election.id, active(view, election), payout(view, election)));
        for c in &election.complaints {
            let fine = election.frozen.get(&c.accused).map_or("its stake is gone".to_string(), |f| format!("fine {} tokens", tokens(c.fine_on(f.stake))));
            lines.push(format!("  {}  against {}  {fine}  {}", short(&c.hash), short(&c.accused), Votes::of(c, &view.current).brief()));
        }
    }
    Ok(lines)
}

impl Votes {
    fn brief(&self) -> String {
        match self {
            Votes::Accepted => "accepted".into(),
            Votes::Counting { voted, total, .. } => format!("{} voted", percent(*voted, *total)),
            Votes::None { .. } => "no votes in this set".into(),
        }
    }
}

fn show(view: &View, hash: &str) -> Result<Vec<String>> {
    let (election, c) = view.find(hash)?;
    let mut lines = vec![format!("Complaint {}", c.hash.to_hex_string())];
    let mut row = |label: &str, text: String| lines.push(format!("  {label:<12} {text}"));
    row("election", format!("{}{}, {}", election.id, active(view, election), payout(view, election)));
    row("against", format!("validator {}", c.accused.to_hex_string()));
    let Some(frozen) = election.frozen.get(&c.accused) else {
        row("stake", "the elector holds no stake of this validator in this election any more".into());
        return Ok(lines);
    };
    row("stake", format!("{} tokens frozen, paid back to -1:{}", tokens(frozen.stake), frozen.addr.to_hex_string()));
    let fine = c.fine_on(frozen.stake);
    let asked = match (c.fine, c.fine_part) {
        (amount, 0) => format!("{} tokens", tokens(amount)),
        (0, part) => format!("{} of the stake", share(part)),
        (amount, part) => format!("{} tokens and {} of the stake", tokens(amount), share(part)),
    };
    row("fine", format!("{asked}: {} tokens now, {} of the stake", tokens(fine), percent(fine.min(u64::MAX as u128) as u64, frozen.stake.min(u64::MAX as u128) as u64)));
    if fine == frozen.stake {
        row("WARNING", "the fine takes the whole stake".into());
    }
    let reward = c.reward(fine);
    row("reward", format!("{} tokens, credited to the filer -1:{}", tokens(reward), c.reward_addr.to_hex_string()));
    row("the rest", format!("{} tokens, which the elector keeps for later bonuses", tokens(fine - reward)));
    row("filed", format!("{}; it cost {} tokens, kept whatever the outcome", utc(c.created_at), tokens(c.paid)));
    row("evidence", format!("{} bits in {} cell(s), hash {}", c.description.bit_length(), cells(&c.description), short(&c.description.repr_hash())));
    let votes = Votes::of(c, &view.current);
    row("votes", votes.words(&view.current));
    if let Votes::Counting { voters, .. } = &votes {
        row("voters", voters.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", "));
    }
    if votes != Votes::Accepted {
        let reset = view.votes_reset_at();
        row("votes reset", format!("when the next set becomes current, at {} ({})", utc(reset), in_or_ago(reset, view.now)));
    }
    let others: Vec<_> = election.complaints.iter().filter(|o| o.accused == c.accused && o.hash != c.hash).collect();
    if !others.is_empty() {
        row("also", format!("{} other complaint(s) against this validator in this election: {}", others.len(), others.iter().map(|o| short(&o.hash)).collect::<Vec<_>>().join(", ")));
    }
    Ok(lines)
}

/// ", the current set's" for the election whose set validates now.
fn active(view: &View, election: &Past) -> &'static str {
    if election.id == view.storage.active_id { ", the current set's" } else { "" }
}

/// When the elector pays an election's stakes out. For the current set's, the time is a plan: the elector
/// sets it when it sees that set retire.
fn payout(view: &View, election: &Past) -> String {
    let when = format!("{} ({})", utc(election.unfreeze_at), in_or_ago(election.unfreeze_at, view.now));
    if election.id == view.storage.active_id { format!("stakes held until about {when}") } else { format!("stakes held until {when}") }
}

fn in_or_ago(t: u32, now: u32) -> String {
    if t >= now { format!("in {}", span(t - now)) } else { format!("{} ago", span(now - t)) }
}

fn short(hash: &UInt256) -> String {
    hash.to_hex_string()[..12].to_string()
}

fn cells(cell: &ever_block::Cell) -> usize {
    1 + (0..cell.references_count()).filter_map(|i| cell.reference(i).ok()).map(|c| cells(&c)).sum::<usize>()
}

/// Nanotokens as tokens with thousands separators and no trailing zeros: `50,000.5`.
pub fn tokens(nano: u128) -> String {
    let whole = (nano / crate::EVER).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match nano % crate::EVER {
        0 => grouped,
        frac => format!("{grouped}.{}", format!("{frac:09}").trim_end_matches('0')),
    }
}

/// `part` of `whole` as a percentage with two decimals.
fn percent(part: u64, whole: u64) -> String {
    format!("{:.2}%", part as f64 * 100.0 / whole.max(1) as f64)
}

/// A fine's share of the stake, stored in units of 1/2^32, as a percentage.
fn share(part: u32) -> String {
    format!("{:.4}%", part as f64 * 100.0 / 4_294_967_296.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elector::sandbox::{Arg, Input, Sandbox};
    use ever_block::{BuilderData, ConfigParams, Grams, HashmapE, HashmapType, IBitstring, Serializable, SliceData};

    const ACCUSED: [u8; 32] = [3; 32];
    const FILER: [u8; 32] = [4; 32];
    const VSET: [u8; 32] = [8; 32];

    #[test]
    fn tokens_read_as_numbers() {
        assert_eq!(tokens(50_000 * crate::EVER + 500_000_000), "50,000.5");
        assert_eq!(tokens(101 * crate::EVER), "101");
        assert_eq!(tokens(1_234_567 * crate::EVER), "1,234,567");
        assert_eq!(share(1 << 31), "50.0000%");
    }

    /// The elector's storage with one past election, 9, holding ACCUSED's stake of `stake` and one complaint
    /// against it: a fine of `fine` and `part`/2^32 of the stake, voted by validators 0 and 2 of VSET.
    fn storage_with_complaint(stake: u128, fine: u128, part: u32) -> (ever_block::Cell, UInt256, ever_block::Cell) {
        let key = |hash: [u8; 32]| SliceData::load_builder(UInt256::from(hash).write_to_new_cell().unwrap()).unwrap();
        let amount = |value: u128, b: &mut BuilderData| Grams::new(value).unwrap().write_to(b).unwrap();
        let description = BuilderData::with_raw(vec![0xab, 0xcd, 0xef, 0x01], 32).unwrap().into_cell().unwrap();
        let mut complaint = BuilderData::new();
        complaint.append_u8(0xbc).unwrap().append_raw(&ACCUSED, 256).unwrap();
        complaint.checked_append_reference(description.clone()).unwrap();
        complaint.append_u32(1_000_100).unwrap().append_u8(1).unwrap().append_raw(&FILER, 256).unwrap();
        amount(100_123_456_789, &mut complaint);
        amount(fine, &mut complaint);
        complaint.append_u32(part).unwrap();
        let complaint = complaint.into_cell().unwrap();
        let mut voters = HashmapE::with_bit_len(16);
        for idx in [0u16, 2] {
            let mut when = BuilderData::new();
            when.append_u32(1_000_200).unwrap();
            voters.set_builder(SliceData::load_builder(idx.write_to_new_cell().unwrap()).unwrap(), &when).unwrap();
        }
        let mut status = BuilderData::new();
        status.append_u8(0x2d).unwrap();
        status.checked_append_reference(complaint.clone()).unwrap();
        voters.write_hashmap_data(&mut status).unwrap();
        status.append_raw(&VSET, 256).unwrap().append_i64(4_242).unwrap();
        let mut complaints = HashmapE::with_bit_len(256);
        complaints.set_builder(SliceData::load_builder(complaint.repr_hash().write_to_new_cell().unwrap()).unwrap(), &status).unwrap();
        let mut stakes = HashmapE::with_bit_len(256);
        let mut entry = BuilderData::new();
        entry.append_raw(&[2; 32], 256).unwrap().append_u64(7).unwrap();
        amount(stake, &mut entry);
        entry.append_bit_zero().unwrap();
        stakes.set_builder(key(ACCUSED), &entry).unwrap();
        let mut election = BuilderData::new();
        election.append_u32(5).unwrap().append_u32(6).unwrap().append_raw(&[0; 32], 256).unwrap();
        stakes.write_hashmap_data(&mut election).unwrap();
        amount(stake, &mut election);
        amount(40, &mut election);
        complaints.write_hashmap_data(&mut election).unwrap();
        let mut past = HashmapE::with_bit_len(32);
        past.set_builder(SliceData::load_builder(9u32.write_to_new_cell().unwrap()).unwrap(), &election).unwrap();
        let mut b = BuilderData::new();
        b.append_bit_zero().unwrap().append_bit_zero().unwrap();
        past.write_hashmap_data(&mut b).unwrap();
        amount(0, &mut b);
        b.append_u32(0).unwrap().append_raw(&[0; 32], 256).unwrap();
        (b.into_cell().unwrap(), complaint.repr_hash(), description)
    }

    /// The bundled elector on `data`, under the config of ever-node's test template.
    fn elector(data: ever_block::Cell) -> Sandbox {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/elector-2dfaa64c.boc");
        let code = ever_block::read_single_root_boc(std::fs::read(path).unwrap()).unwrap();
        let cfg = crate::emulate::tests::config_account();
        let root = crate::proposal::to_ever(cfg.params.root().as_ref().unwrap()).unwrap();
        let params = ConfigParams::with_address_and_params(UInt256::from_slice(cfg.address.address.as_array()), Some(root));
        Sandbox::new(params, code, data, 1_000 * crate::EVER, 1_000_300).unwrap()
    }

    fn decimal(hash: &UInt256) -> String {
        num_bigint::BigUint::from_bytes_be(hash.as_slice()).to_string()
    }

    /// The reader and the elector's own getter, `show_complaint`, read the same complaint from the same storage.
    #[test]
    fn a_complaint_reads_as_the_elector_shows_it() {
        let (data, hash, description) = storage_with_complaint(50_000 * crate::EVER, 101 * crate::EVER, 0);
        let read = storage::read(&data).unwrap();
        let c = &read.election().unwrap().complaints[0];
        assert_eq!((c.hash.clone(), c.accused.clone(), c.reward_addr.clone()), (hash.clone(), UInt256::from(ACCUSED), UInt256::from(FILER)));
        assert_eq!((c.created_at, c.paid, c.fine, c.fine_part), (1_000_100, 100_123_456_789, 101 * crate::EVER, 0));
        assert_eq!((c.voters.clone(), c.vset_id.clone(), c.weight_remaining), (vec![0, 2], UInt256::from(VSET), 4_242));
        let mut sb = elector(data);
        let shown = sb.run(&Input::Get { method: "show_complaint", args: vec![Arg::Int(9), Arg::U256(hash)] }, false).unwrap();
        assert!(shown.success, "exit {}", shown.exit);
        let expected = format!(
            "[[{} cell:{} 1000100 1 {} 100123456789 101000000000 0] [0 [2 null]] {} 4242]",
            decimal(&UInt256::from(ACCUSED)),
            description.repr_hash().to_hex_string(),
            decimal(&UInt256::from(FILER)),
            decimal(&UInt256::from(VSET))
        );
        assert_eq!(shown.values.unwrap(), expected);
    }

    /// What the elector takes and pays, as `punish` computes it.
    #[test]
    fn the_fine_and_the_reward_follow_punish() {
        let (data, ..) = storage_with_complaint(50_000 * crate::EVER, 101 * crate::EVER, 1 << 31);
        let read = storage::read(&data).unwrap();
        let c = &read.election().unwrap().complaints[0];
        // 101 tokens plus half the stake
        assert_eq!(c.fine_on(50_000 * crate::EVER), 25_101 * crate::EVER);
        // never more than the stake
        assert_eq!(c.fine_on(100 * crate::EVER), 100 * crate::EVER);
        // an eighth of the fine, at most eight times what filing cost
        assert_eq!(c.reward(80 * crate::EVER), 10 * crate::EVER);
        assert_eq!(c.reward(25_101 * crate::EVER), 8 * 100_123_456_789);
        assert!(!c.accepted());
    }
}
