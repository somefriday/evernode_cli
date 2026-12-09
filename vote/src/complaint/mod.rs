//! Complaints against validators, as TON's elector keeps them (`register_complaint`, `register_vote`,
//! `punish`), read from the elector's own storage through the endpoint.
//!
//! A complaint asks the elector to fine a validator's stake that is frozen in one election. It passes once
//! validators holding more than 2/3 of the current set's weight have voted for it. The votes count within one
//! set and start over when the set changes. The fine then leaves the stake at once: the filer is credited an
//! eighth of it, at most eight times what filing cost, and the elector keeps the rest for later bonuses.

mod collect;
mod count;
mod file;
mod history;
#[cfg(test)]
mod fixtures;
mod rule;
mod simulate;
mod version;
mod vote;

use std::io::IsTerminal;

use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use ever_block::UInt256;
use tycho_types::models::{AccountState, OptionalAccount, StdAddr};
use tycho_types::prelude::*;

use crate::config::{ConfigAccount, ValidatorSet};
use crate::elector::answers;
use crate::elector::storage::{self, Complaint, Past, Storage};
use crate::graphql::{Graphql, PAGE};
use crate::node::Net;
use crate::progress;
use crate::timeline::{span, utc};
use count::{Count, Evidence, Interval, Round, When};
use history::{Wallets, Whose};
use rule::Estimate;
use simulate::{Outcome, Plan};

/// What a complaint holds against a validator.
#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Reason {
    /// it made fewer blocks than its share
    MissedBlocks,
    /// its blocks carried an older node version than the one named
    OutdatedNode,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// List the complaints of every election whose stakes the elector holds
    List,
    /// Show one complaint: whom it accuses, the fine, the reward, the votes, and its evidence recounted
    Show {
        /// the complaint's hash, or its first 8 hex digits or more
        hash: String,
        /// recount evidence of more than two rounds without asking
        #[arg(long)]
        yes: bool,
    },
    /// Count a validator's blocks over an interval, against its share, with an estimate
    Count {
        /// the validator: the address it stakes from (a DePool's, or one of its proxies'; its start with 8 hex digits
        /// or more will do), or a public key or its first 8 hex digits or more; without it, every validator of the
        /// interval, worst first
        #[arg(long, allow_hyphen_values = true)]
        validator: Option<String>,
        /// the interval's start: a UTC date or time (2026-12-08, 2026-12-08T09:00:00Z), or a masterchain block number
        #[arg(long)]
        from: String,
        /// the interval's end: a UTC date or time, before which blocks count, or the last masterchain block counted
        #[arg(long)]
        to: String,
        /// what to count: missed-blocks, or outdated-node with --version
        #[arg(long, value_enum, default_value_t = Reason::MissedBlocks)]
        reason: Reason,
        /// outdated-node: the node version the validators should have run; ever-node 0.60 writes 60
        #[arg(long)]
        version: Option<u32>,
        /// count an interval of more than two rounds without asking
        #[arg(long)]
        yes: bool,
    },
    /// File a complaint: count the validator's blocks over the interval for the evidence, try it on a copy of
    /// the elector, ask, and pay from the payer
    File {
        /// the accused: the address it stakes from (a DePool's, or one of its proxies'; its start with 8 hex digits
        /// or more will do), or a public key or its first 8 hex digits or more
        #[arg(long, allow_hyphen_values = true)]
        validator: String,
        /// the interval's start: a UTC date or time (2026-12-08, 2026-12-08T09:00:00Z), or a masterchain block number
        #[arg(long)]
        from: String,
        /// the interval's end: a UTC date or time, before which blocks count, or the last masterchain block counted
        #[arg(long)]
        to: String,
        /// what to count: missed-blocks, or outdated-node with --version
        #[arg(long, value_enum, default_value_t = Reason::MissedBlocks)]
        reason: Reason,
        /// outdated-node: the node version the validators should have run; ever-node 0.60 writes 60
        #[arg(long)]
        version: Option<u32>,
        /// the fine in tokens
        #[arg(long, value_name = "TOKENS")]
        fine: Option<String>,
        /// the fine as a share of the stake, in percent
        #[arg(long, value_name = "PERCENT")]
        fine_share: Option<String>,
        /// show everything and send nothing
        #[arg(long)]
        dry_run: bool,
        /// send without asking
        #[arg(long)]
        yes: bool,
        /// lock this file (flock) after the answer and before paying, and pay nothing if it is held
        #[arg(long, value_name = "FILE")]
        lock: Option<std::path::PathBuf>,
    },
    /// Vote for a complaint with the validator keys given, carried by a relay wallet: after this voter's own
    /// count of its evidence, and a question
    Vote {
        /// the complaint's hash, or its first 8 hex digits or more
        hash: String,
        /// vote without asking
        #[arg(long)]
        yes: bool,
        /// show everything and send nothing
        #[arg(long)]
        dry_run: bool,
        /// lock these files (flock) after the answer and before voting, and send nothing if one is held;
        /// repeatable, one for each node whose Safe carries a vote
        #[arg(long, value_name = "FILE")]
        lock: Vec<std::path::PathBuf>,
    },
    /// Collect what the elector owes the filing wallet: the rewards of its complaints that passed
    Collect {
        /// send without asking
        #[arg(long)]
        yes: bool,
        /// show everything and send nothing
        #[arg(long)]
        dry_run: bool,
        /// lock this file (flock) after the answer and before sending, and send nothing if it is held
        #[arg(long, value_name = "FILE")]
        lock: Option<std::path::PathBuf>,
    },
    /// Play a complaint to its end on a copy of the elector, with stand-in keys voting: nothing is sent
    Simulate {
        /// a filed complaint's hash, or its first 8 hex digits or more
        #[arg(long, conflicts_with_all = ["validator", "election", "fine", "fine_share"])]
        complaint: Option<String>,
        /// the accused validator's public key, or its first 8 hex digits or more
        #[arg(long, required_unless_present = "complaint")]
        validator: Option<String>,
        /// the election whose frozen stake to fine; default: the newest that holds the validator's stake
        #[arg(long)]
        election: Option<u32>,
        /// the fine in tokens
        #[arg(long, value_name = "TOKENS")]
        fine: Option<String>,
        /// the fine as a share of the stake, in percent
        #[arg(long, value_name = "PERCENT")]
        fine_share: Option<String>,
        /// play it on this elector code, installed on the copy first (BOC: base64, or @file)
        #[arg(long, value_name = "BOC")]
        elector_code: Option<String>,
    },
}

pub fn run(net: &Net, cmd: Cmd) -> Result<()> {
    let lines = match cmd {
        Cmd::List => {
            let view = View::read(net)?;
            list(&view, net.chain()?, saving(&view))
        }
        Cmd::Show { hash, yes } => {
            let view = View::read(net)?;
            show(&view, net.chain()?, &hash, yes, saving(&view))
        }
        Cmd::Count { validator, from, to, reason, version, yes } => count_blocks(net, validator.as_deref(), &from, &to, reason, version, yes),
        Cmd::File { validator, from, to, reason, version, fine, fine_share, dry_run, yes, lock } => {
            return file::file(net, file::Filing { validator, from, to, reason, version, fine, fine_share, yes, dry_run, lock });
        }
        Cmd::Vote { hash, yes, dry_run, lock } => return vote::vote(net, vote::Voting { hash, yes, dry_run, lock }),
        Cmd::Collect { yes, dry_run, lock } => return collect::collect(net, collect::Collecting { yes, dry_run, lock }),
        Cmd::Simulate { complaint, validator, election, fine, fine_share, elector_code } => {
            let view = View::read(net)?;
            let code = elector_code.map(|boc| crate::proposal::load_boc(&boc).and_then(|c| crate::proposal::to_ever(&c))).transpose()?;
            let plan = match complaint {
                Some(hash) => Plan::Filed(view.find(&hash)?.1.hash.clone()),
                None => {
                    ensure!(fine.is_some() || fine_share.is_some(), "a complaint asks for a fine: --fine TOKENS, --fine-share PERCENT, or both");
                    let (election, accused) = accused(&view.storage, validator.as_deref().unwrap_or_default(), election)?;
                    let fine_part = fine_share.as_deref().map(parse_share).transpose()?.unwrap_or(0);
                    simulate::plan(election, accused, fine.as_deref().map(parse_tokens).transpose()?.unwrap_or(0), fine_part)?
                }
            };
            let sb = simulate::copy(&view, code.as_ref())?;
            let code = sb.code()?.repr_hash();
            simulated(&view, &code, simulate::play(sb, plan, true)?)
        }
    }?;
    lines.iter().for_each(|line| println!("{line}"));
    Ok(())
}

/// What a complaint command reads first: the config and the elector, at one moment.
pub struct View {
    pub cfg: ConfigAccount,
    /// the elector's `Account` cell
    pub elector: Cell,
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
        Ok(Self { current: cfg.current_vset()?, next: cfg.next_vset()?, cfg, elector, storage, now: crate::now() as u32 })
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

/// A warning when the elector does not save votes, found on a copy; or that it could not be found.
fn saving(view: &View) -> Option<String> {
    match simulate::saves_votes(view) {
        Ok(Some(false)) => Some("the elector does not save votes, so no complaint can pass on it".into()),
        Ok(_) => None,
        Err(e) => Some(format!("whether the elector saves votes is not known: {e:#}")),
    }
}

fn list(view: &View, chain: &Graphql, warning: Option<String>) -> Result<Vec<String>> {
    let past = &view.storage.past;
    if past.is_empty() {
        return Ok(vec!["The elector holds no frozen stakes, so there is nothing to complain about.".into()]);
    }
    let mut lines = vec![format!("The elector holds the stakes of {} election(s).", past.len())];
    if let Some(warning) = warning {
        lines.push(format!("WARNING: {warning}."));
    }
    let complained = past.iter().any(|e| !e.complaints.is_empty());
    let wallets = if complained { Wallets::held(chain, &view.cfg, &view.storage)? } else { Wallets::default() };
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
            let against = Whose::of(&as_key(&c.accused), &wallets).short();
            lines.push(format!("  {}  against {against}  {fine}  {}", short(&c.hash), Votes::of(c, &view.current).brief()));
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

fn show(view: &View, chain: &Graphql, hash: &str, yes: bool, warning: Option<String>) -> Result<Vec<String>> {
    let (election, c) = view.find(hash)?;
    let wallets = Wallets::held(chain, &view.cfg, &view.storage)?;
    // the recount's first reads, then the question with how many more it takes, then the progress line
    let recounting = prepare_recount(view, chain, election, c, &wallets).transpose().map(|r| r.map_err(|e| format!("{e:#}")));
    if let Some(Ok(r)) = &recounting {
        ask_reads(r.rounds.len(), r.range, r.reads, yes)?;
    }
    let shown = match &recounting {
        Some(Ok(r)) => Some(progress::start(r.reads, "the bids")),
        _ => None,
    };
    let lines = describe(view, chain, election, c, &wallets, warning, recounting.as_ref().map(|r| r.as_ref().map_err(String::as_str)));
    drop(shown);
    Ok(lines)
}

/// What a recount reads first: the rounds of the evidence's interval and where their bids are, and the wallet behind
/// the accused key; and how many reads the recount then takes.
struct Recounting {
    rounds: Vec<Round>,
    window: history::Window,
    whose: Whose,
    range: (u32, u32),
    reads: usize,
}

/// The recount's first reads; `None` where there is nothing to recount: evidence in another layout, or a stake the
/// elector no longer holds.
fn prepare_recount(view: &View, chain: &Graphql, election: &Past, c: &Complaint, held: &Wallets) -> Result<Option<Recounting>> {
    if !election.frozen.contains_key(&c.accused) {
        return Ok(None);
    }
    let (range, blocks) = match (Evidence::read(&c.description), version::Versions::read(&c.description)) {
        (Some(e), _) => ((e.from, e.to), true),
        (None, Some(v)) => ((v.from, v.to), false),
        (None, None) => return Ok(None),
    };
    let pasts = history::rounds(chain, view.cfg.election_timing()?.elected_for, range.0, range.1)?;
    let window = history::bid_window(&pasts);
    let rounds: Vec<Round> = pasts.into_iter().map(|p| p.round).collect();
    // which parts hold the validator's keys is known once the bids are read: one query a part at most
    let counting = if blocks { 1 + count::parts_of(&rounds, range).count() } else { version::reads(&rounds, range) + 1 };
    let reads = bid_reads(chain, &view.cfg, &[window])? + counting;
    Ok(Some(Recounting { rounds, window, whose: Whose::of(&as_key(&c.accused), held), range, reads }))
}

/// A complaint in full, with its evidence recounted: the lines, and the recount, or why there is none.
fn describe(view: &View, chain: &Graphql, election: &Past, c: &Complaint, held: &Wallets, warning: Option<String>, recounting: Option<Result<&Recounting, &str>>) -> Vec<String> {
    let mut lines = vec![format!("Complaint {}", c.hash.to_hex_string())];
    let mut row = |label: &str, text: String| lines.push(format!("  {label:<12} {text}"));
    let claimed = Evidence::read(&c.description);
    let versions = version::Versions::read(&c.description);
    row("reason", reason_of(c).into());
    let whose_of = |o: &Complaint| Whose::of(&as_key(&o.accused), held);
    let Some(frozen) = election.frozen.get(&c.accused) else {
        row("validator", format!("key {}", c.accused.to_hex_string()));
        row("election", format!("{}{}, {}", election.id, active(view, election), payout(view, election)));
        row("stake", "the elector holds no stake of this validator in this election any more".into());
        return lines;
    };
    let whose = whose_of(c);
    row("validator", accused_name(&c.accused, held));
    row("election", format!("{}{}, {}", election.id, active(view, election), payout(view, election)));
    row("stake", format!("{} tokens frozen, paid back to {}", tokens(frozen.stake), staker(frozen)));
    let fine = c.fine_on(frozen.stake);
    row("fine", format!("{}: {} tokens now, {} of the stake", asked(c.fine, c.fine_part), tokens(fine), percent(fine.min(u64::MAX as u128) as u64, frozen.stake.min(u64::MAX as u128) as u64)));
    if fine == frozen.stake {
        row("WARNING", "the fine takes the whole stake".into());
    }
    let reward = c.reward(fine);
    row("reward", format!("{} tokens, credited to the filer -1:{}", tokens(reward), c.reward_addr.to_hex_string()));
    row("the rest", format!("{} tokens, which the elector keeps for later bonuses", tokens(fine - reward)));
    row("filed", format!("{}; it cost {} tokens, kept whatever the outcome", utc(c.created_at), tokens(c.paid)));
    match (claimed, versions) {
        (None, Some(claimed)) => {
            row("evidence", format!("its blocks {}, against version {}", claimed.interval(), claimed.version));
            row("claimed", claimed.numbers());
            match recounting.context("nothing to recount").and_then(|r| r.map_err(|e| anyhow::anyhow!("{e}"))).and_then(|r| recount_versions(view, chain, c, &claimed, r)) {
                Ok((found, reward)) => {
                    row("recounted", if found == claimed { "the same".into() } else { format!("{}: not what the complaint claims", found.numbers()) });
                    row("earned", format!("{} tokens, its pool's part of the fees the elector took then", count::tokens_tenth(reward)));
                }
                Err(e) => row("recounted", format!("cannot: {e:#}")),
            }
        }
        (None, None) => {
            row(
                "evidence",
                format!(
                    "{} bits in {} cell(s), hash {}: it cannot be recounted",
                    c.description.bit_length(),
                    cells(&c.description),
                    short(&c.description.repr_hash())
                ),
            );
        }
        (Some(claimed), _) => {
            row("evidence", format!("its blocks {}", claimed.interval()));
            row("claimed", claimed.numbers());
            let recounted = recounting.context("nothing to recount").and_then(|r| r.map_err(|e| anyhow::anyhow!("{e}"))).and_then(|r| recount(view, chain, c, &claimed, r));
            match &recounted {
                Ok((count, earned)) => {
                    let same = count.evidence == claimed;
                    row("recounted", if same { "the same".into() } else { format!("{}: not what the complaint claims", count.evidence.numbers()) });
                    let [mc, shard] = count.chains();
                    row("masterchain", mc);
                    row("shardchains", shard);
                    row("earned", format!("{} tokens, its pool's part of the fees the elector took then", count::tokens_tenth(*earned)));
                    row("estimate", count.words());
                }
                Err(e) => row("recounted", format!("cannot: {e:#}")),
            }
        }
    }
    let votes = Votes::of(c, &view.current);
    row("votes", votes.words(&view.current));
    if let Some(warning) = warning {
        row("WARNING", warning);
    }
    if let Votes::Counting { voters, .. } = &votes {
        row("voters", voters.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", "));
    }
    if votes != Votes::Accepted {
        let reset = view.votes_reset_at();
        row("votes reset", format!("when the next set becomes current, at {} ({})", utc(reset), in_or_ago(reset, view.now)));
    }
    let others: Vec<String> = view
        .storage
        .past
        .iter()
        .flat_map(|e| e.complaints.iter().map(move |o| (e, o)))
        .filter(|(_, o)| o.hash != c.hash && whose_of(o) == whose)
        .map(|(_, o)| short(&o.hash))
        .collect();
    if !others.is_empty() {
        row("also", format!("{} other complaint(s) against this validator: {}", others.len(), others.join(", ")));
    }
    lines
}

/// A complaint's reason, by its evidence's layout.
fn reason_of(c: &Complaint) -> &'static str {
    if Evidence::read(&c.description).is_some() {
        "missed blocks"
    } else if version::Versions::read(&c.description).is_some() {
        "outdated node"
    } else {
        "in a layout this tool does not read"
    }
}

/// A complaint in short, as a voter sees it before the question: what it claims and against whom, the fine,
/// and its votes. The evidence is checked with `complaint show`.
fn summary(view: &View, held: &Wallets, election: &Past, c: &Complaint) -> Vec<String> {
    let reason = reason_of(c);
    let mut lines = Vec::new();
    match election.frozen.get(&c.accused) {
        Some(frozen) => {
            lines.push(format!("Complaint {}: {reason}, against {}.", c.hash.to_hex_string(), accused_name(&c.accused, held)));
            if let Some(claimed) = Evidence::read(&c.description) {
                lines.push(format!("Its evidence: the blocks {}.", claimed.interval()));
            } else if let Some(claimed) = version::Versions::read(&c.description) {
                lines.push(format!("Its evidence: the blocks {}, against version {}.", claimed.interval(), claimed.version));
            }
            let fine = c.fine_on(frozen.stake);
            lines.push(format!("The fine: {} tokens of its stake of {} tokens, in election {}.", tokens(fine), tokens(frozen.stake), election.id));
        }
        None => lines.push(format!("Complaint {}: {reason}, against key {}, whose stake election {} no longer holds.", c.hash.to_hex_string(), c.accused.to_hex_string(), election.id)),
    }
    lines.push(format!("Votes: {}.", Votes::of(c, &view.current).words(&view.current)));
    lines
}

/// The address a frozen stake came from, and goes back to.
fn staker(frozen: &storage::Frozen) -> StdAddr {
    StdAddr::new(-1, HashBytes(*frozen.addr.as_slice()))
}

/// The evidence counted again over its own interval, as `complaint count` counts it: the keys of the wallet behind the
/// accused key, followed across the rounds, and the accused's own; and what its pool earned.
fn recount(view: &View, chain: &Graphql, c: &Complaint, claimed: &Evidence, r: &Recounting) -> Result<(Count, u128)> {
    let wallets = Wallets::read(chain, &view.cfg, &[r.window])?;
    let accused = as_key(&c.accused);
    let (_, count, earned) = count::count_range(
        chain,
        &r.rounds,
        &view.cfg.catchain()?,
        &view.cfg.elector_address()?,
        |key| *key == accused || r.whose.holds(key, &wallets),
        (claimed.from, claimed.to),
        Some((&claimed.first, &claimed.last)),
    )?;
    Ok((count, earned))
}

/// The outdated-node evidence counted again over its own interval, as `file` counted it: the keys of the wallet
/// behind the accused key and the accused's own; and what its pool earned.
fn recount_versions(view: &View, chain: &Graphql, c: &Complaint, claimed: &version::Versions, r: &Recounting) -> Result<(version::Versions, u128)> {
    let wallets = Wallets::read(chain, &view.cfg, &[r.window])?;
    let accused = as_key(&c.accused);
    let parts = version::parts(chain, &r.rounds, &view.cfg.elector_address()?, claimed.version, claimed.from, claimed.to)?;
    let (t, _) = version::tally(&parts, |key| *key == accused || r.whose.holds(key, &wallets), claimed.version);
    let found = version::evidence(chain, &t, claimed.version, claimed.from, claimed.to, Some((&claimed.first, &claimed.last)))?;
    Ok((found, t.reward))
}

/// `complaint count`: the validator's blocks over the interval, round by round and in all, with the estimate.
fn count_blocks(net: &Net, validator: Option<&str>, from: &str, to: &str, reason: Reason, version: Option<u32>, yes: bool) -> Result<Vec<String>> {
    let (from, to) = When::flags(from, to)?;
    let version = reason_version(reason, version)?;
    let chain = net.chain()?;
    let interval = Interval::of(chain, from, to)?;
    // the elector's book too: which key a complaint would fine
    let view = View::read(net)?;
    let pasts = history::rounds(chain, view.cfg.election_timing()?.elected_for, interval.from, interval.to)?;
    if let Some(version) = version {
        return count_versions(chain, &view, &interval, pasts, validator, version, yes);
    }
    let Some(validator) = validator else {
        return count_table(chain, &view, &interval, pasts, yes);
    };
    let whose = Whose::resolve(validator, chain, &view.cfg, &pasts)?;
    let windows = named_windows(&view, &pasts)?;
    let rounds: Vec<Round> = pasts.into_iter().map(|p| p.round).collect();
    let range = (interval.from, interval.to);
    // which parts hold its keys is known once the bids are read: one query a part at most
    let reads = bid_reads(chain, &view.cfg, &windows)? + 2 + count::parts_of(&rounds, range).count();
    ask_reads(rounds.len(), range, reads, yes)?;
    let shown = progress::start(reads, "the bids");
    let wallets = Wallets::read(chain, &view.cfg, &windows)?;
    let counted = |key: &HashBytes| whose.holds(key, &wallets);
    let (parts, total, earned) = count::count_range(chain, &rounds, &view.cfg.catchain()?, &view.cfg.elector_address()?, counted, range, None)?;
    drop(shown);
    interval.check(&total.evidence)?;
    let held: Vec<_> = parts.iter().filter(|p| !p.counts.is_empty()).collect();
    let mut lines = Vec::new();
    let name = who_name(&whose);
    match (parts.as_slice(), held.first()) {
        ([part], Some(_)) => {
            let (at, _) = &part.counts[0];
            let set = &part.round.set;
            let role = if *at < set.main as usize { "it validates the masterchain" } else { "it validates shardchains only" };
            lines.push(format!("Validator {name}: key {}, #{} of {} in the set of {}; {role}.", set.list[*at].public_key, set.list[*at].idx, set.list.len(), utc(set.utime_since)));
        }
        _ => {
            lines.push(format!("Validator {name}: in the set in {} of {} rounds.", held.len(), parts.len()));
        }
    }
    lines.push(fined(&view, &whose, &wallets));
    lines.push(format!("Its blocks {}:", total.evidence.interval()));
    if parts.len() > 1 {
        for part in &parts {
            let set = &part.round.set;
            let line = match part.counts.as_slice() {
                [] => "not in the set".to_string(),
                counts => counts
                    .iter()
                    .map(|(at, c)| {
                        let [mc, shard] = c.brief();
                        format!("#{} of {}: masterchain {mc}, shardchains {shard}", set.list[*at].idx, set.list.len())
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
                    + &format!(", reward {}", count::tokens_tenth(part.reward)),
            };
            lines.push(format!("  round of {}  {line}", utc(set.utime_since)));
        }
        lines.push("In all:".to_string());
    }
    let [mc, shard] = total.chains();
    lines.push(format!("  masterchain  {mc}"));
    lines.push(format!("  shardchains  {shard}"));
    lines.push(format!("  reward       {} tokens, its pool's part of the fees the elector took in these rounds", count::tokens_tenth(earned)));
    lines.push(format!("Estimate: {}.", total.words()));
    Ok(lines)
}

/// `--version` with its reason, and not without it.
fn reason_version(reason: Reason, version: Option<u32>) -> Result<Option<u32>> {
    match reason {
        Reason::MissedBlocks => {
            ensure!(version.is_none(), "--version is for --reason outdated-node");
            Ok(None)
        }
        Reason::OutdatedNode => version::named(version).map(Some),
    }
}

/// How the output names whose blocks it counts.
fn who_name(whose: &Whose) -> String {
    match whose {
        Whose::Wallet(wallet) => wallet.to_string(),
        Whose::Key(key) => format!("{key} (no bid names its wallet)"),
    }
}

/// An accused key as the outputs name it: the wallet behind it, and the key.
fn accused_name(key: &UInt256, held: &Wallets) -> String {
    match Whose::of(&as_key(key), held) {
        Whose::Wallet(wallet) => format!("{wallet}, key {}", key.to_hex_string()),
        Whose::Key(_) => format!("key {} (no bid names its wallet)", key.to_hex_string()),
    }
}

/// An elector's key as the chain's other reads name it.
fn as_key(key: &UInt256) -> HashBytes {
    HashBytes(*key.as_slice())
}

/// Where the bids are that name the rounds' validators and the stakes the elector holds.
fn named_windows(view: &View, pasts: &[history::Past]) -> Result<Vec<history::Window>> {
    Ok(history::merged([Some(history::bid_window(pasts)), history::held_window(&view.cfg, &view.storage)?].into_iter().flatten().collect()))
}

/// The table's key: the one the elector holds `whose`'s newest stake under, its first 8 hex digits; `-` for none.
fn held_key(view: &View, whose: &Whose, wallets: &Wallets) -> String {
    history::newest_stake(&view.storage, whose, wallets).map_or("-".into(), |(_, key, _)| key.to_hex_string()[..8].to_string())
}

/// The stake a complaint against `whose` would fine: its newest the elector holds.
fn fined(view: &View, whose: &Whose, wallets: &Wallets) -> String {
    match history::newest_stake(&view.storage, whose, wallets) {
        Some((election, key, _)) => format!("A complaint would fine its stake under key {}, in election {}.", key.to_hex_string(), election.id),
        None => "The elector holds no stake of it: no complaint can fine it now.".into(),
    }
}

/// `complaint count --reason outdated-node`: the rounds in which the validator's blocks carried an older node
/// version than `version`; without `--validator`, every validator, the most rounds behind first.
fn count_versions(chain: &Graphql, view: &View, interval: &Interval, pasts: Vec<history::Past>, validator: Option<&str>, version: u32, yes: bool) -> Result<Vec<String>> {
    let cfg = &view.cfg;
    let range = (interval.from, interval.to);
    let whose = validator.map(|v| Whose::resolve(v, chain, cfg, &pasts)).transpose()?;
    let windows = named_windows(view, &pasts)?;
    let reads = bid_reads(chain, cfg, &windows)? + version::reads(pasts.iter().map(|p| &p.round), range) + 2;
    ask_reads(pasts.len(), range, reads, yes)?;
    let shown = progress::start(reads, "the bids");
    let wallets = &Wallets::read(chain, cfg, &windows)?;
    let rounds: Vec<Round> = pasts.into_iter().map(|p| p.round).collect();
    let parts = version::parts(chain, &rounds, &cfg.elector_address()?, version, interval.from, interval.to)?;
    let (first, last) = count::pins(chain, interval.from, interval.to, None)?;
    drop(shown);
    interval.check_pins(&first, &last)?;
    let span = format!("from {} to {} (masterchain blocks {} to {})", utc(interval.from), utc(interval.to), first.seqno, last.seqno);
    let newer = |p: &version::Part| format!("{:.0}%", p.newer * 100.0);
    let Some(whose) = whose else {
        let rows = version::rows(&parts, |key| Whose::of(key, wallets), version);
        let mut table: Vec<Vec<String>> = vec![["validator", "key", "rounds", "behind", "no blocks", "versions", "reward"].map(String::from).to_vec()];
        for (who, t) in &rows {
            let mut cells = vec![format!("{}{}", who.short(), if t.several { "*" } else { "" }), held_key(view, who, wallets)];
            cells.extend(version::cells(t));
            table.push(cells);
        }
        let widths: Vec<usize> = (0..7).map(|c| table.iter().map(|r| r[c].chars().count()).max().unwrap_or(0)).collect();
        let (first_part, last_part) = (parts.first().expect("a part"), parts.last().expect("a part"));
        let mut lines = vec![
            format!("Blocks {span}: {} round(s), {} validators, against version {version}.", parts.len(), rows.len()),
            format!("On version {version} or newer: {} of the weight in the first round, {} in the last. The most rounds behind first:", newer(first_part), newer(last_part)),
            String::new(),
        ];
        for row in &table {
            let cells: Vec<String> = row.iter().zip(&widths).enumerate().map(|(c, (cell, w))| if c <= 1 || c == 5 { format!("{cell:<w$}") } else { format!("{cell:>w$}") }).collect();
            lines.push(format!("  {}", cells.join("  ").trim_end()));
        }
        lines.push(String::new());
        lines.push(format!("{} of {} were behind in a round or more.", rows.iter().filter(|(_, t)| t.behind > 0).count(), rows.len()));
        if rows.iter().any(|(_, t)| t.several) {
            lines.push("* held several keys in one set: they are counted together.".into());
        }
        lines.push("reward: in tokens, each pool's part of the fees the elector took while its set validated.".into());
        lines.push(KEY_NOTE.into());
        return Ok(lines);
    };
    let (t, each) = version::tally(&parts, |key| whose.holds(key, wallets), version);
    ensure!(t.rounds > 0, "the validator was in no set {span}");
    let mut lines = vec![
        format!("Validator {}: in the set in {} of {} rounds.", who_name(&whose), t.rounds, parts.len()),
        fined(view, &whose, wallets),
        format!("Its blocks {span}, against version {version}:"),
    ];
    for (part, seen) in parts.iter().zip(&each) {
        let line = match seen {
            None => "not in the set".to_string(),
            Some(s) if s.blocks == 0 => "no blocks".to_string(),
            Some(s) => format!("version {}{}", s.words(), if s.highest.is_some_and(|h| h < version) { ", behind" } else { "" }),
        };
        lines.push(format!("  round of {}  {line}; {} of the weight on {version} or newer", utc(part.round.set.utime_since), newer(part)));
    }
    lines.push(format!("In all: behind version {version} in {} of {} rounds, without blocks in {}; versions seen: {}.", t.behind, t.rounds, t.silent, t.seen.words()));
    lines.push(format!("  reward       {} tokens, its pool's part of the fees the elector took in these rounds", count::tokens_tenth(t.reward)));
    Ok(lines)
}

/// `complaint count` without `--validator`: every validator elected in the interval, worst first.
fn count_table(chain: &Graphql, view: &View, interval: &Interval, pasts: Vec<history::Past>, yes: bool) -> Result<Vec<String>> {
    let cfg = &view.cfg;
    let span = (interval.from, interval.to);
    let windows = named_windows(view, &pasts)?;
    let reads = bid_reads(chain, cfg, &windows)? + count::all_reads(pasts.iter().map(|p| &p.round), span);
    ask_reads(pasts.len(), span, reads, yes)?;
    let shown = progress::start(reads, "the bids");
    let wallets = &Wallets::read(chain, cfg, &windows)?;
    let rounds: Vec<Round> = pasts.into_iter().map(|p| p.round).collect();
    let (range, rows) = count::count_all(chain, &rounds, &cfg.catchain()?, &cfg.elector_address()?, |key| Whose::of(key, wallets), interval.from, interval.to)?;
    drop(shown);
    interval.check(&range)?;
    let flagged = rows.iter().filter(|r| r.count.estimate() != Estimate::Fine).count();
    let several = rows.iter().any(|r| r.several);
    let mut table: Vec<Vec<String>> = vec![
        ["", "", "", "masterchain", "", "", "shardchains", "", "", "", ""].map(String::from).to_vec(),
        ["validator", "key", "rounds", "made", "missed", "%", "made", "missed", "%", "reward", "estimate"].map(String::from).to_vec(),
    ];
    for row in &rows {
        let mut cells = vec![format!("{}{}", row.who.short(), if row.several { "*" } else { "" }), held_key(view, &row.who, wallets)];
        cells.extend(row.cells());
        table.push(cells);
    }
    let widths: Vec<usize> = (0..11).map(|c| table.iter().skip(1).map(|r| r[c].chars().count()).max().unwrap_or(0)).collect();
    let mut lines = vec![
        format!("Blocks {}: {} round(s), {} validators.", range.interval(), rounds.iter().filter(|r| r.start < interval.to && r.end.is_none_or(|e| e > interval.from)).count(), rows.len()),
        format!("{} masterchain and {} shardchain blocks. Worst first:", grouped(range.mc_total as u128), grouped(range.shard_total as u128)),
        String::new(),
    ];
    for (i, row) in table.iter().enumerate() {
        let cells: Vec<String> = row
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(c, (cell, w))| if c <= 1 || c == 10 || i == 0 { format!("{cell:<w$}") } else { format!("{cell:>w$}") })
            .collect();
        lines.push(format!("  {}", cells.join("  ").trim_end()));
    }
    lines.push(String::new());
    lines.push(format!("{flagged} of {} have an estimate of moderate or severe.", rows.len()));
    lines.push("reward: in tokens, each pool's part of the fees the elector took while its set validated.".into());
    lines.push(KEY_NOTE.into());
    if several {
        lines.push("* held several keys in one set: they are counted together.".into());
    }
    lines.push("--validator shows one in full: its wallet, or the wallet's start as shown here.".into());
    Ok(lines)
}

/// What the tables' key column is.
const KEY_NOTE: &str = "key: the one the elector holds the validator's newest stake under, which a complaint fines; - for none.";

/// A range of more than two rounds takes many reads of the endpoint: say how many more, and ask, unless `yes`.
fn ask_reads(rounds: usize, range: (u32, u32), reads: usize, yes: bool) -> Result<()> {
    let Some(question) = reads_question(rounds, range, reads) else { return Ok(()) };
    if yes {
        return Ok(());
    }
    ensure!(std::io::stdin().is_terminal(), "{question} There is no terminal to ask in: pass --yes to count without asking");
    ensure!(crate::confirm(&question)?, "nothing counted");
    Ok(())
}

/// What a range of more than two rounds asks before it is counted.
fn reads_question(rounds: usize, (from, to): (u32, u32), reads: usize) -> Option<String> {
    (rounds > 2).then(|| format!("From {} to {} is {rounds} rounds: counting them reads the endpoint about {reads} more times and can take minutes. Go on?", utc(from), utc(to)))
}

/// The pages of bids `Wallets::read` reads in `windows`, from one count of each: each page after the first starts
/// again at the previous one's last logical time, and bids sent in one block can share it, so a long range can take
/// a page or two more.
fn bid_reads(chain: &Graphql, cfg: &ConfigAccount, windows: &[history::Window]) -> Result<usize> {
    let elector = cfg.elector_address()?;
    windows.iter().map(|w| Ok(1 + (chain.count_bids(&elector, w.min_stake, w.from, w.to)? as usize).saturating_sub(1) / (PAGE - 1))).sum()
}

/// The newest election that holds a frozen stake of the validator whose key is `key` or starts with it, or
/// `election`, and the key.
fn accused(storage: &Storage, key: &str, election: Option<u32>) -> Result<(u32, UInt256)> {
    let key = key.trim().trim_start_matches("0x").to_ascii_lowercase();
    ensure!(key.len() >= 8 && key.len() <= 64 && key.chars().all(|c| c.is_ascii_hexdigit()), "--validator: a public key is 64 hex digits; its first 8 or more will do");
    let mut found: Vec<(u32, &UInt256)> = storage
        .past
        .iter()
        .filter(|p| election.is_none_or(|e| p.id == e))
        .flat_map(|p| p.frozen.keys().filter(|k| k.to_hex_string().starts_with(&key)).map(move |k| (p.id, k)))
        .collect();
    found.sort();
    let mut keys: Vec<&UInt256> = found.iter().map(|(_, k)| *k).collect();
    keys.dedup();
    let place = election.map_or("any election".to_string(), |e| format!("election {e}"));
    match keys.as_slice() {
        [_] => Ok(found.last().map(|(id, k)| (*id, (*k).clone())).expect("one key found")),
        [] => bail!("no stake frozen in {place} has key {key}"),
        _ => bail!("{} keys with a stake frozen in {place} start with {key}: give more of it", keys.len()),
    }
}

/// `--fine`: tokens, with up to 9 decimals.
fn parse_tokens(text: &str) -> Result<u128> {
    let wrong = || anyhow::anyhow!("--fine: {text:?} is not an amount of tokens, such as 101 or 0.5");
    let (whole, frac) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    ensure!(!whole.is_empty() && frac.len() <= 9 && (whole.to_string() + frac).bytes().all(|b| b.is_ascii_digit()), wrong());
    let nano = whole.parse::<u128>().ok().and_then(|w| w.checked_mul(crate::EVER)).zip(format!("{frac:0<9}").parse::<u128>().ok()).and_then(|(w, f)| w.checked_add(f));
    nano.ok_or_else(wrong)
}

/// `--fine-share`: a percentage above 0 and at most 100, as the elector stores a share: in units of 1/2^32,
/// rounded down, at most 2^32 − 1.
fn parse_share(text: &str) -> Result<u32> {
    let percent: f64 = text.trim().trim_end_matches('%').parse().map_err(|_| anyhow::anyhow!("--fine-share: {text:?} is not a percentage, such as 10 or 0.5"))?;
    ensure!(percent > 0.0 && percent <= 100.0, "--fine-share: a share above 0 and at most 100 percent");
    Ok((percent / 100.0 * 4_294_967_296.0).floor().min(u32::MAX as f64) as u32)
}

/// `complaint simulate`'s report.
fn simulated(view: &View, code: &UInt256, o: Outcome) -> Result<Vec<String>> {
    let mut lines = vec![format!(
        "Played on a copy of the elector (code {}) at {}, with stand-in keys at the set's indexes and weights. Nothing is sent.",
        short(code),
        utc(view.now)
    )];
    let mut row = |label: &str, text: String| lines.push(format!("  {label:<12} {text}"));
    row("complaint", format!("against {}, election {}, its stake {} tokens", o.accused.to_hex_string(), o.election, tokens(o.stake)));
    if let Some(c) = &o.complaint {
        row("fine", format!("{}: {} tokens on the stake now", asked(c.fine, c.fine_part), tokens(c.fine_on(o.stake))));
    }
    match (&o.filing, &o.complaint) {
        (Some((_, sent)), Some(c)) => {
            let check = if c.paid + simulate::RETURNED == *sent { "as complaint_storage_price gives it" } else { "NOT what complaint_storage_price gives" };
            row("filing", format!("{} tokens sent; the elector accepts it, keeps {} tokens and hands the rest back, {check}", tokens(*sent), tokens(c.paid)));
        }
        (Some((answer, sent)), None) => row("filing", format!("{} tokens sent; the elector {} (0x{answer:08x})", tokens(*sent), answers::words(Some(*answer), None, false))),
        (None, Some(c)) => row("filing", format!("filed {}; it cost {} tokens", utc(c.created_at), tokens(c.paid))),
        (None, None) => {}
    }
    let (n, weight, total) = o.needed;
    if o.complaint.is_some() {
        let saves = match o.saves_votes {
            Some(true) => "; the elector saves votes",
            _ => "",
        };
        let verb = if o.passed.is_some() { "it passed with" } else { "it needs" };
        row("votes", format!("{verb} the {n} heaviest of {} validators: {} of the weight{saves}", view.current.list.len(), percent(weight, total)));
    }
    if let Some(why) = &o.stopped {
        row("stopped", why.clone());
    }
    if let (Some(p), Some(c)) = (&o.passed, &o.complaint) {
        let formula = |measured: u128, expected: u128| if measured == expected { String::new() } else { format!(" (punish's formula: {} tokens)", tokens(expected)) };
        let fine = c.fine_on(o.stake);
        row("taken", format!("{} tokens from the stake{}", tokens(p.fine), formula(p.fine, fine)));
        row("reward", format!("{} tokens, credited to the filer{}", tokens(p.reward), formula(p.reward, c.reward(fine))));
        row("the rest", format!("{} tokens, which the elector keeps for later bonuses", tokens(p.rest)));
        match &p.payout {
            Some(pay) => row(
                "payout",
                format!(
                    "at {}{}: {} tokens to -1:{}, the stake left with its share of the bonuses{}",
                    if pay.planned { "about " } else { "" },
                    utc(pay.at),
                    tokens(pay.credited),
                    pay.addr.to_hex_string(),
                    if pay.credited == pay.expected { String::new() } else { format!(" (unfreeze's formula: {} tokens)", tokens(pay.expected)) }
                ),
            ),
            None => row("payout", "not reached on the copy".into()),
        }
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
    let whole = grouped(nano / crate::EVER);
    match nano % crate::EVER {
        0 => whole,
        frac => format!("{whole}.{}", format!("{frac:09}").trim_end_matches('0')),
    }
}

/// A number with thousands separators: `1,215`.
pub fn grouped(n: u128) -> String {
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

/// `part` of `whole` as a percentage with two decimals.
fn percent(part: u64, whole: u64) -> String {
    format!("{:.2}%", part as f64 * 100.0 / whole.max(1) as f64)
}

/// The fine a complaint asks for, in words: an amount, a share of the stake, or both.
fn asked(fine: u128, part: u32) -> String {
    match (fine, part) {
        (amount, 0) => format!("{} tokens", tokens(amount)),
        (0, part) => format!("{} of the stake", share(part)),
        (amount, part) => format!("{} tokens and {} of the stake", tokens(amount), share(part)),
    }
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
    fn a_fine_reads_as_written() {
        assert_eq!(parse_tokens("101").unwrap(), 101 * crate::EVER);
        assert_eq!(parse_tokens("0.5").unwrap(), crate::EVER / 2);
        assert_eq!(parse_tokens("1.000000001").unwrap(), crate::EVER + 1);
        for wrong in ["", "-1", "1.0000000001", "1,000", "ten", "1e3"] {
            assert!(parse_tokens(wrong).is_err(), "{wrong}");
        }
        assert_eq!(parse_share("50").unwrap(), 1 << 31);
        assert_eq!(parse_share("100").unwrap(), u32::MAX);
        assert_eq!(parse_share("10%").unwrap(), 429_496_729);
        for wrong in ["0", "100.5", "-3", "x"] {
            assert!(parse_share(wrong).is_err(), "{wrong}");
        }
    }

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
        let description = BuilderData::with_raw(vec![0xab, 0xcd, 0xef, 0x01], 32).unwrap().into_cell().unwrap();
        storage_with(description, stake, fine, part)
    }

    /// The same, with `description` as the complaint's.
    fn storage_with(description: ever_block::Cell, stake: u128, fine: u128, part: u32) -> (ever_block::Cell, UInt256, ever_block::Cell) {
        let key = |hash: [u8; 32]| SliceData::load_builder(UInt256::from(hash).write_to_new_cell().unwrap()).unwrap();
        let amount = |value: u128, b: &mut BuilderData| Grams::new(value).unwrap().write_to(b).unwrap();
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

    /// `show` recounts the evidence this tool builds, and says it cannot recount another tool's description.
    #[test]
    fn show_recounts_only_the_evidence_it_reads() {
        let chain = Graphql::new("http://127.0.0.1:9/graphql").unwrap();
        let shown = |description: ever_block::Cell, recounting: Option<Result<&Recounting, &str>>| {
            let (data, hash, _) = storage_with(description, 50_000 * crate::EVER, 101 * crate::EVER, 0);
            let cfg = crate::emulate::tests::config_account();
            let view = View { current: cfg.current_vset().unwrap(), next: None, cfg, elector: Cell::default(), storage: storage::read(&data).unwrap(), now: 1_000_300 };
            let (election, c) = view.find(&hash.to_hex_string()).unwrap();
            describe(&view, &chain, election, c, &Wallets::default(), None, recounting)
        };
        let row = |lines: &[String], label: &str| lines.iter().find(|l| l.starts_with(&format!("  {label:<12} "))).cloned().unwrap_or_default();
        let other = shown(BuilderData::with_raw(vec![0xab, 0xcd, 0xef, 0x01], 32).unwrap().into_cell().unwrap(), None);
        assert_eq!(row(&other, "reason"), "  reason       in a layout this tool does not read");
        assert!(row(&other, "evidence").ends_with(": it cannot be recounted"), "{other:#?}");
        assert_eq!(row(&other, "recounted"), "");
        // the accused is named by the wallet behind its key; no bid here names one
        assert!(row(&other, "validator").starts_with("  validator    key ") && row(&other, "validator").ends_with("(no bid names its wallet)"), "{other:#?}");
        let evidence = Evidence {
            from: 1_796_709_600,
            to: 1_796_713_200,
            first: count::Pin { seqno: 64_378_224, hash: UInt256::from([1; 32]) },
            last: count::Pin { seqno: 64_379_353, hash: UInt256::from([2; 32]) },
            mc_made: 0,
            mc_total: 1_130,
            shard_made: 0,
            shard_total: 1_139,
        };
        let ours = shown(evidence.cell().unwrap(), Some(Err("the endpoint answers nothing")));
        assert_eq!(row(&ours, "evidence"), "  evidence     its blocks from 2026-12-08 06:00:00Z to 2026-12-08 07:00:00Z (masterchain blocks 64378224 to 64379353)");
        assert_eq!(row(&ours, "claimed"), "  claimed      masterchain 0 of 1,130 blocks, shardchains 0 of 1,139");
        assert_eq!(row(&ours, "reason"), "  reason       missed blocks");
        assert_eq!(row(&ours, "recounted"), "  recounted    cannot: the endpoint answers nothing");
    }

    /// `vote` shows the complaint in short and leaves the evidence to `show`.
    #[test]
    fn a_voter_sees_the_complaint_in_short() {
        let evidence = Evidence {
            from: 1_796_709_600,
            to: 1_796_713_200,
            first: count::Pin { seqno: 64_378_224, hash: UInt256::from([1; 32]) },
            last: count::Pin { seqno: 64_379_353, hash: UInt256::from([2; 32]) },
            mc_made: 0,
            mc_total: 1_130,
            shard_made: 0,
            shard_total: 1_139,
        };
        let (data, hash, _) = storage_with(evidence.cell().unwrap(), 50_000 * crate::EVER, 101 * crate::EVER, 0);
        let cfg = crate::emulate::tests::config_account();
        let view = View { current: cfg.current_vset().unwrap(), next: None, cfg, elector: Cell::default(), storage: storage::read(&data).unwrap(), now: 1_000_300 };
        let (election, c) = view.find(&hash.to_hex_string()).unwrap();
        let lines = summary(&view, &Wallets::default(), election, c);
        assert!(lines[0].starts_with(&format!("Complaint {}: missed blocks, against key ", hash.to_hex_string())), "{lines:#?}");
        assert_eq!(lines[1], "Its evidence: the blocks from 2026-12-08 06:00:00Z to 2026-12-08 07:00:00Z (masterchain blocks 64378224 to 64379353).");
        assert!(lines[2].starts_with("The fine: 101 tokens of its stake of 50,000 tokens"), "{lines:#?}");
        assert!(lines[3].starts_with("Votes: "), "{lines:#?}");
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

    #[test]
    fn a_range_of_more_than_two_rounds_asks_first() {
        let range = (1_796_000_000, 1_796_100_000);
        assert_eq!(reads_question(2, range, 9), None);
        assert_eq!(
            reads_question(3, range, 12).unwrap(),
            "From 2026-11-30 00:53:20Z to 2026-12-01 04:40:00Z is 3 rounds: counting them reads the endpoint about 12 more times and can take minutes. Go on?"
        );
        assert!(ask_reads(9, range, 40, true).is_ok());
    }
}
