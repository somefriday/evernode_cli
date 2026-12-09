//! A validator's blocks over an interval, counted by the endpoint, and the evidence a complaint carries.
//!
//! An interval runs from `from` to before `to`, within one validator set's round. Its masterchain blocks are
//! pinned by the first and the last made in it, by sequence number and hash, so that every count covers the
//! same blocks whenever it runs. Its shardchain blocks are those made in it, by their own time.

use anyhow::{Context, Result, ensure};
use ever_block::{Cell, SliceData, UInt256};
use tycho_types::models::{CatchainConfig, StdAddr};
use tycho_types::prelude::HashBytes;

use super::rule::{self, Estimate, Judged, Place};
use crate::config::ValidatorSet;
use super::history::Whose;
use crate::graphql::{Block, Graphql};
use crate::timeline::{parse_when, utc};

/// An interval must end this long before the endpoint's newest masterchain block, so that every shardchain
/// block made in it has reached the endpoint's database.
const SETTLED: u32 = 60;
/// `blocks_made#45764247`, the evidence's tag.
const TAG: u32 = 0x4576_4247;
/// The evidence's size: the tag and ten numbers, two of them hashes.
const BITS: usize = 32 * 9 + 256 * 2;

/// A masterchain block that pins one end of an interval.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub seqno: u32,
    pub hash: UInt256,
}

/// A complaint's description in the layout this tool reads as evidence:
/// `blocks_made#45764247 from:uint32 to:uint32 first:uint32 first_hash:bits256 last:uint32 last_hash:bits256
/// mc_made:uint32 mc_total:uint32 shard_made:uint32 shard_total:uint32`. The counts are the filer's: the
/// accused's blocks and all blocks of the interval, on the masterchain and on the shardchains.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub from: u32,
    pub to: u32,
    pub first: Pin,
    pub last: Pin,
    pub mc_made: u32,
    pub mc_total: u32,
    pub shard_made: u32,
    pub shard_total: u32,
}

impl Evidence {
    pub fn cell(&self) -> Result<Cell> {
        use ever_block::{BuilderData, IBitstring};
        let mut b = BuilderData::new();
        b.append_u32(TAG)?.append_u32(self.from)?.append_u32(self.to)?;
        for pin in [&self.first, &self.last] {
            b.append_u32(pin.seqno)?.append_raw(pin.hash.as_slice(), 256)?;
        }
        for n in [self.mc_made, self.mc_total, self.shard_made, self.shard_total] {
            b.append_u32(n)?;
        }
        b.into_cell()
    }

    /// The evidence in `cell`; `None` for a description in another layout.
    pub fn read(cell: &Cell) -> Option<Self> {
        if cell.bit_length() != BITS || cell.references_count() != 0 {
            return None;
        }
        let mut s = SliceData::load_cell(cell.clone()).ok()?;
        let mut number = || s.get_next_u32().ok();
        if number()? != TAG {
            return None;
        }
        let (from, to) = (number()?, number()?);
        let mut pin = || Some(Pin { seqno: s.get_next_u32().ok()?, hash: s.get_next_hash().ok()? });
        let (first, last) = (pin()?, pin()?);
        let mut number = || s.get_next_u32().ok();
        Some(Evidence { from, to, first, last, mc_made: number()?, mc_total: number()?, shard_made: number()?, shard_total: number()? })
    }

    /// The counts in a line.
    pub fn numbers(&self) -> String {
        format!("masterchain {} of {} blocks, shardchains {} of {}", self.mc_made, thousands(self.mc_total), self.shard_made, thousands(self.shard_total))
    }

    /// The interval and its masterchain blocks.
    pub fn interval(&self) -> String {
        format!("from {} to {} (masterchain blocks {} to {})", utc(self.from), utc(self.to), self.first.seqno, self.last.seqno)
    }
}

/// One end of an interval as the flags give it: a time, or a masterchain block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When {
    Time(u32),
    Block(u32),
}

impl When {
    /// A UTC date (its midnight) or time, or a masterchain block number. Read before anything else is.
    pub fn parse(text: &str, flag: &str) -> Result<Self> {
        let text = text.trim();
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(When::Block(text.parse().map_err(|_| anyhow::anyhow!("{flag}: {text} is not a masterchain block number"))?));
        }
        parse_when(text).map(When::Time).map_err(|e| anyhow::anyhow!("{flag}: {e}, or a masterchain block number"))
    }

    /// `--from` and `--to` read, and in order where that shows without the chain: two times, or two blocks.
    pub fn flags(from: &str, to: &str) -> Result<(Self, Self)> {
        let (from, to) = (When::parse(from, "--from")?, When::parse(to, "--to")?);
        match (from, to) {
            (When::Time(a), When::Time(b)) => ensure!(a < b, "--to must come after --from"),
            (When::Block(a), When::Block(b)) => ensure!(a <= b, "--to must not name a block before --from's"),
            _ => {}
        }
        Ok((from, to))
    }
}

/// An interval in whole seconds. Blocks become times: the first block's, and the one after the last's, so both
/// end blocks are in it.
pub struct Interval {
    pub from: u32,
    pub to: u32,
    blocks: (Option<u32>, Option<u32>),
}

impl Interval {
    pub fn of(chain: &Graphql, from: When, to: When) -> Result<Self> {
        let wanted: Vec<u32> = [from, to]
            .iter()
            .zip([0, 1])
            .filter_map(|(when, after)| match when {
                When::Block(n) => Some(n + after),
                When::Time(_) => None,
            })
            .collect();
        let mut times = if wanted.is_empty() { vec![] } else { chain.masterchain_times(&wanted)? }.into_iter().zip(wanted);
        let mut time = |when: When| -> Result<u32> {
            match when {
                When::Time(t) => Ok(t),
                When::Block(_) => {
                    let (t, n) = times.next().expect("one time per block asked");
                    t.with_context(|| format!("the endpoint holds no masterchain block {n}"))
                }
            }
        };
        let (start, end) = (time(from)?, time(to)?);
        ensure!(start < end, "--to must come after --from");
        let block = |when: When| match when {
            When::Block(n) => Some(n),
            When::Time(_) => None,
        };
        Ok(Self { from: start, to: end, blocks: (block(from), block(to)) })
    }

    /// The count starts and ends on the blocks the flags name: not so where one shares its second with a
    /// neighbour, since an interval is counted in whole seconds.
    pub fn check(&self, evidence: &Evidence) -> Result<()> {
        self.check_pins(&evidence.first, &evidence.last)
    }

    /// [`Interval::check`], given the interval's first and last masterchain blocks.
    pub fn check_pins(&self, found_first: &Pin, found_last: &Pin) -> Result<()> {
        let shares = |n: u32| format!("masterchain block {n} was made in the same second as its neighbour, and an interval is counted in whole seconds: name another block, or a time");
        if let Some(first) = self.blocks.0 {
            ensure!(found_first.seqno == first, shares(first));
        }
        if let Some(last) = self.blocks.1 {
            ensure!(found_last.seqno == last, shares(last));
        }
        Ok(())
    }
}

/// A validator set's round, as the config still holds it: the current set's from its start on, or the
/// previous set's until the current one began. Only these sets' stakes can still be frozen.
pub struct Round {
    pub set: ValidatorSet,
    pub start: u32,
    pub end: Option<u32>,
}

/// The first and the last masterchain block made from `from` to before `to`, checked: the blocks on both edges
/// bound the interval, and the endpoint holds every masterchain block in it. `pinned`: the blocks a complaint's
/// evidence names, which must be those. Without them, the interval must end a minute or more before the endpoint's
/// newest masterchain block, so that every shardchain block made in it has reached the endpoint. Two queries, one
/// with `pinned`.
pub fn pins(chain: &Graphql, from: u32, to: u32, pinned: Option<(&Pin, &Pin)>) -> Result<(Pin, Pin)> {
    ensure!(from < to, "the interval ends before it starts");
    crate::progress::doing("the interval's ends");
    let (first, last) = match pinned {
        Some((first, last)) => (first.seqno, last.seqno),
        None => {
            let (first, next, newest) = chain.masterchain_at(from, to)?;
            ensure!(newest >= to.saturating_add(SETTLED), "the interval must end {SETTLED} s or more before the endpoint's newest masterchain block, made {}", utc(newest));
            ensure!(next > first, "no masterchain block was made from {} to {}", utc(from), utc(to));
            (first, next - 1)
        }
    };
    let ends = chain.ends(first, last, from, to)?;
    let found = interval_edges(first, last, from, to, &ends.edges)?;
    if let Some((pinned_first, pinned_last)) = pinned {
        for (pinned, found) in [(pinned_first, &found.0), (pinned_last, &found.1)] {
            ensure!(pinned == found, "masterchain block {} on the chain is not the one the evidence names", pinned.seqno);
        }
    }
    let blocks = (last - first + 1) as u64;
    ensure!(ends.mc_blocks == blocks, "the endpoint holds {} of the interval's {blocks} masterchain blocks, so it cannot count them", ends.mc_blocks);
    Ok(found)
}

/// Masterchain blocks `first` and `last`, out of `edges` (blocks `first - 1`, `first`, `last` and `last + 1`, as
/// `Graphql::ends` reads them), checked to be the first made at or after `from` and the last made before `to`.
fn interval_edges(first: u32, last: u32, from: u32, to: u32, edges: &[Option<Block>; 4]) -> Result<(Pin, Pin)> {
    let [before, first_block, last_block, after] = edges;
    let (Some(first_block), Some(last_block)) = (first_block, last_block) else {
        anyhow::bail!("the endpoint lacks masterchain block {first} or {last}")
    };
    // the block before the first shows where the interval starts: an endpoint without it cannot
    let Some(before) = before else {
        anyhow::bail!(
            "the endpoint lacks masterchain block {}, the one before the interval's first: start the interval after {}",
            first - 1,
            utc(first_block.time)
        )
    };
    ensure!(before.time < from && first_block.time >= from, "masterchain block {first} is not the first made at or after {}", utc(from));
    ensure!(last_block.time < to && after.as_ref().is_some_and(|b| b.time >= to), "masterchain block {last} is not the last made before {}", utc(to));
    Ok((Pin { seqno: first, hash: UInt256::from(first_block.hash.0) }, Pin { seqno: last, hash: UInt256::from(last_block.hash.0) }))
}

/// The parts of `rounds` that overlap `from..to`: each round with its part's start and end.
pub fn parts_of<'a>(rounds: impl IntoIterator<Item = &'a Round>, (from, to): (u32, u32)) -> impl Iterator<Item = (&'a Round, u32, u32)> {
    rounds.into_iter().map(move |r| (r, from.max(r.start), r.end.map_or(to, |end| to.min(end)))).filter(|(_, start, end)| start < end)
}

/// The reads [`count_all`] takes: the interval's ends, and one query per 20 keys of each round's part.
pub fn all_reads<'a>(rounds: impl IntoIterator<Item = &'a Round>, range: (u32, u32)) -> usize {
    2 + parts_of(rounds, range).map(|(r, _, _)| r.set.list.len().div_ceil(KEYS_PER_QUERY).max(1)).sum::<usize>()
}

/// One round's part of a range: the round, and the count of each key counted in it, with the key's position in
/// the set; none where no key counted was in the set.
pub struct Part<'a> {
    pub round: &'a Round,
    pub counts: Vec<(usize, Count)>,
    /// what the keys counted earned in the part, in nanotokens
    pub reward: u128,
}

/// The reward the keys at `at` in `round`'s set earned from `fees` the elector took while it validated: the
/// elector adds the fees to the set's bonuses and pays them out by stake, and a weight is in proportion to
/// its stake.
pub(super) fn reward(round: &Round, at: impl IntoIterator<Item = usize>, fees: u128) -> u128 {
    let weight: u128 = at.into_iter().map(|i| round.set.list[i].weight as u128).sum();
    fees * weight / (round.set.total_weight as u128).max(1)
}

/// The blocks of the keys `counted` over `from..to`, round by round, and their sum, judged as one count: by the
/// masterchain's blocks where every key counted validated the masterchain, else by the shardchains'.
pub fn count_range<'a>(
    chain: &Graphql,
    rounds: &'a [Round],
    cc: &CatchainConfig,
    elector: &StdAddr,
    counted: impl Fn(&HashBytes) -> bool,
    (from, to): (u32, u32),
    pinned: Option<(&Pin, &Pin)>,
) -> Result<(Vec<Part<'a>>, Count, u128)> {
    let (first, last) = pins(chain, from, to, pinned)?;
    let mut parts = Vec::new();
    // made, all blocks, expected
    let (mut mc, mut shard) = ((0u32, 0u32, 0.0f64), (0u32, 0u32, 0.0f64));
    let (mut by_masterchain, mut chunks) = (true, 0.0);
    let n = parts_of(rounds, (from, to)).count();
    for (i, (round, start, end)) in parts_of(rounds, (from, to)).enumerate() {
        let at: Vec<usize> = round.set.list.iter().enumerate().filter(|(_, v)| counted(&v.public_key)).map(|(i, _)| i).collect();
        if at.is_empty() {
            parts.push(Part { round, counts: vec![], reward: 0 });
            continue;
        }
        let keys: Vec<HashBytes> = at.iter().map(|i| round.set.list[*i].public_key).collect();
        crate::progress::doing(format!("round {} of {n}: counting blocks", i + 1));
        let t = tally(chain, elector, start, end, &keys)?;
        let mut counts = Vec::new();
        for (i, (mc_made, shard_made)) in at.iter().zip(t.made.iter().copied()) {
            let place = Place::of(&round.set, *i, cc);
            let judged = place.judge(mc_made, t.mc_total, shard_made, t.shard_total);
            mc.0 += mc_made;
            mc.2 += judged.mc_expected;
            shard.0 += shard_made;
            shard.2 += judged.shard_expected;
            by_masterchain &= judged.by_masterchain;
            chunks += judged.shard_expected * place.chunk;
            let evidence = Evidence { from: start, to: end, first: first.clone(), last: last.clone(), mc_made, mc_total: t.mc_total, shard_made, shard_total: t.shard_total };
            counts.push((*i, Count { evidence, judged }));
        }
        mc.1 += t.mc_total;
        shard.1 += t.shard_total;
        parts.push(Part { round, counts, reward: reward(round, at, t.fees) });
    }
    ensure!(parts.iter().any(|p| !p.counts.is_empty()), "the validator was in no set from {} to {}", utc(from), utc(to));
    let chunk = if shard.2 > 0.0 { chunks / shard.2 } else { 1.0 };
    let judged = rule::judged(by_masterchain, (mc.0, mc.2), (shard.0, shard.2), chunk);
    let evidence = Evidence {
        from,
        to,
        first,
        last,
        mc_made: mc.0,
        mc_total: mc.1,
        shard_made: shard.0,
        shard_total: shard.1,
    };
    let earned = parts.iter().map(|p| p.reward).sum();
    Ok((parts, Count { evidence, judged }, earned))
}

/// One validator's sums over a range, as the table shows them.
pub struct Row {
    pub who: Whose,
    /// the rounds it was in the set
    pub rounds: u32,
    /// it held several keys in one set
    pub several: bool,
    pub count: Count,
    /// what it earned in the range, in nanotokens
    pub reward: u128,
}

/// Every validator elected in a round of `from..to`, with its sums over the rounds it was in the set: each key
/// counted for the validator `whose` names. Also the range's first and last masterchain blocks and all its blocks
/// on each chain.
pub fn count_all(
    chain: &Graphql,
    rounds: &[Round],
    cc: &CatchainConfig,
    elector: &StdAddr,
    whose: impl Fn(&HashBytes) -> Whose,
    from: u32,
    to: u32,
) -> Result<(Evidence, Vec<Row>)> {
    #[derive(Default)]
    struct Sum {
        reward: u128,
        rounds: u32,
        several: bool,
        mc: (u32, u32, f64),
        shard: (u32, u32, f64),
        shard_only: bool,
        chunks: f64,
    }
    let mut order: Vec<Whose> = Vec::new();
    let mut sums: Vec<Sum> = Vec::new();
    let (first, last) = pins(chain, from, to, None)?;
    let (mut mc_all, mut shard_all) = (0u32, 0u32);
    let n = parts_of(rounds, (from, to)).count();
    for (i, (round, start, end)) in parts_of(rounds, (from, to)).enumerate() {
        let keys: Vec<HashBytes> = round.set.list.iter().map(|v| v.public_key).collect();
        crate::progress::doing(format!("round {} of {n}: counting blocks", i + 1));
        let tally = tally(chain, elector, start, end, &keys)?;
        let fees = tally.fees;
        mc_all += tally.mc_total;
        shard_all += tally.shard_total;
        let mut seen: Vec<usize> = Vec::new();
        for (at, (key, (mc_made, shard_made))) in keys.iter().zip(tally.made.iter().copied()).enumerate() {
            let who = whose(key);
            let i = match order.iter().position(|w| *w == who) {
                Some(i) => i,
                None => {
                    order.push(who);
                    sums.push(Sum::default());
                    order.len() - 1
                }
            };
            let place = Place::of(&round.set, at, cc);
            let s = &mut sums[i];
            s.reward += reward(round, [at], fees);
            if seen.contains(&i) {
                s.several = true;
            } else {
                seen.push(i);
                s.rounds += 1;
                s.mc.1 += tally.mc_total;
                s.shard.1 += tally.shard_total;
            }
            s.mc.0 += mc_made;
            s.mc.2 += place.mc_share * tally.mc_total as f64;
            s.shard.0 += shard_made;
            let shard_expected = place.shard_share * tally.shard_total as f64;
            s.shard.2 += shard_expected;
            s.chunks += shard_expected * place.chunk;
            s.shard_only |= place.mc_share == 0.0;
        }
    }
    ensure!(!order.is_empty(), "no validator set covers {} to {}", utc(from), utc(to));
    let range = Evidence { from, to, first: first.clone(), last: last.clone(), mc_made: 0, mc_total: mc_all, shard_made: 0, shard_total: shard_all };
    let mut rows: Vec<Row> = order
        .into_iter()
        .zip(sums)
        .map(|(who, s)| {
            let chunk = if s.shard.2 > 0.0 { s.chunks / s.shard.2 } else { 1.0 };
            let judged = rule::judged(!s.shard_only, (s.mc.0, s.mc.2), (s.shard.0, s.shard.2), chunk);
            let evidence = Evidence { from, to, first: first.clone(), last: last.clone(), mc_made: s.mc.0, mc_total: s.mc.1, shard_made: s.shard.0, shard_total: s.shard.1 };
            Row { who, rounds: s.rounds, several: s.several, count: Count { evidence, judged }, reward: s.reward }
        })
        .collect();
    // worst first: the smallest part of its share made, on the chain it is judged by
    let part = |r: &Row| {
        let (made, expected) = if r.count.judged.by_masterchain { (r.count.evidence.mc_made, r.count.judged.mc_expected) } else { (r.count.evidence.shard_made, r.count.judged.shard_expected) };
        if expected > 0.0 { made as f64 / expected } else { f64::INFINITY }
    };
    rows.sort_by(|a, b| part(a).total_cmp(&part(b)));
    Ok((range, rows))
}

impl Row {
    /// The table's cells after the validator: rounds, then made, missed and percent on each chain, and the
    /// estimate.
    pub fn cells(&self) -> Vec<String> {
        let (e, j) = (&self.count.evidence, &self.count.judged);
        let chain = |made: u32, expected: f64| -> [String; 3] {
            if expected > 0.0 {
                [thousands(made), tenths((expected - made as f64).max(0.0)), format!("{:.0}%", made as f64 * 100.0 / expected)]
            } else {
                [thousands(made), "-".into(), "-".into()]
            }
        };
        let word = match j.estimate {
            Estimate::Severe => "severe",
            Estimate::Moderate => "moderate",
            Estimate::Fine => "none",
        };
        let mut cells = vec![self.rounds.to_string()];
        cells.extend(chain(e.mc_made, j.mc_expected));
        cells.extend(chain(e.shard_made, j.shard_expected));
        cells.push(tokens_tenth(self.reward));
        cells.push(word.into());
        cells
    }
}

/// A count of one validator's blocks, with its estimate.
pub struct Count {
    pub evidence: Evidence,
    pub judged: Judged,
}

/// A round's part counted for some keys: all blocks on each chain, each key's in the order the keys were given, and
/// the fees the elector took meanwhile, in nanotokens.
pub struct Tally {
    pub mc_total: u32,
    pub shard_total: u32,
    pub made: Vec<(u32, u32)>,
    pub fees: u128,
}

/// How many keys one query counts.
pub const KEYS_PER_QUERY: usize = 20;

/// Counts the blocks `keys` made from `from` to before `to`: one query per 20 keys, the first of which also counts
/// all blocks and sums the fees the masterchain handed `elector`.
pub fn tally(chain: &Graphql, elector: &StdAddr, from: u32, to: u32, keys: &[HashBytes]) -> Result<Tally> {
    let small = |n: u64| u32::try_from(n).context("a count past 2^32");
    let mut made = Vec::with_capacity(keys.len());
    let mut totals = None;
    for (i, chunk) in keys.chunks(KEYS_PER_QUERY).enumerate() {
        let counted = chain.count_blocks(from, to, chunk, (i == 0).then_some(elector))?;
        made.extend(counted.made);
        totals = totals.or(counted.totals);
    }
    if keys.is_empty() {
        totals = chain.count_blocks(from, to, &[], Some(elector))?.totals;
    }
    let (mc, shard, fees) = totals.expect("the first query counts all blocks");
    Ok(Tally {
        mc_total: small(mc)?,
        shard_total: small(shard)?,
        made: made.into_iter().map(|(m, s)| Ok((small(m)?, small(s)?))).collect::<Result<_>>()?,
        fees,
    })
}

impl Count {
    /// The estimate.
    pub fn estimate(&self) -> Estimate {
        self.judged.estimate
    }

    /// Each chain's counts against the validator's share.
    pub fn chains(&self) -> [String; 2] {
        let (e, j) = (&self.evidence, &self.judged);
        let line = |made: u32, total: u32, expected: f64| {
            if expected > 0.0 {
                let missed = expected - made as f64;
                let missed = if missed > 0.0 { format!(", {} missed", tenths(missed)) } else { String::new() };
                format!("{} of {} blocks; its share {}, so {:.0}%{missed}", thousands(made), thousands(total), tenths(expected), made as f64 * 100.0 / expected)
            } else {
                format!("{made} of {} blocks; it has no share of them", thousands(total))
            }
        };
        [line(e.mc_made, e.mc_total, j.mc_expected), line(e.shard_made, e.shard_total, j.shard_expected)]
    }

    /// Each chain's counts in short, for a line per round: `0 of 4,007 (share 105.4)`.
    pub fn brief(&self) -> [String; 2] {
        let (e, j) = (&self.evidence, &self.judged);
        let line = |made: u32, total: u32, expected: f64| format!("{} of {} (share {})", thousands(made), thousands(total), tenths(expected));
        [line(e.mc_made, e.mc_total, j.mc_expected), line(e.shard_made, e.shard_total, j.shard_expected)]
    }

    /// The estimate in words.
    pub fn words(&self) -> String {
        let j = &self.judged;
        let (made, expected, chain) = match j.by_masterchain {
            true => (self.evidence.mc_made, j.mc_expected, "masterchain"),
            false => (self.evidence.shard_made, j.shard_expected, "shardchain"),
        };
        if expected <= 0.0 {
            return format!("none: it has no share of the {chain}'s blocks");
        }
        let share = format!("it made {:.0}% of its share of the {chain}'s blocks", made as f64 * 100.0 / expected);
        if made as f64 >= 0.9 * expected {
            return format!("none: {share}, 90% or more");
        }
        let word = match self.estimate() {
            Estimate::Severe => "severe",
            Estimate::Moderate => "moderate",
            Estimate::Fine => "none",
        };
        format!("{word}: {share}. With 90% of its share expected, so few or fewer come by chance with a probability of {}; under 0.5% is moderate, under 0.001% severe", chance(j.chance))
    }
}

/// A probability as a percentage, in scientific notation when tiny, or `under 1e-300` when too small to show.
fn chance(p: f64) -> String {
    if p >= 0.001 {
        format!("{:.2}%", p * 100.0)
    } else if p < 1e-300 {
        "under 1e-300".into()
    } else {
        format!("{p:.1e}")
    }
}

/// Nanotokens as tokens to a tenth, with thousands separators: `1,930.5`.
pub fn tokens_tenth(nano: u128) -> String {
    let tenths = (nano + 50_000_000) / 100_000_000;
    format!("{}.{}", super::grouped(tenths / 10), tenths % 10)
}

/// A count expected, to a tenth, with thousands separators: `3,845.5`.
fn tenths(x: f64) -> String {
    let shown = format!("{x:.1}");
    let (whole, tenth) = shown.split_once('.').expect("a tenth is shown");
    format!("{}.{tenth}", whole.parse::<u128>().map_or(whole.to_string(), super::grouped))
}

fn thousands(n: u32) -> String {
    super::grouped(n as u128)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ever_block::{BuilderData, IBitstring};

    fn evidence() -> Evidence {
        Evidence {
            from: 1_796_730_000,
            to: 1_796_733_600,
            first: Pin { seqno: 64_384_710, hash: UInt256::from([1; 32]) },
            last: Pin { seqno: 64_385_869, hash: UInt256::from([2; 32]) },
            mc_made: 0,
            mc_total: 1_160,
            shard_made: 3,
            shard_total: 1_215,
        }
    }

    #[test]
    fn a_row_shows_made_missed_and_the_part_of_its_share() {
        let judged = Judged { mc_expected: 770.1, shard_expected: 1_135.2, by_masterchain: true, chance: 1e-300, estimate: Estimate::Severe };
        let mut evidence = evidence();
        (evidence.mc_made, evidence.shard_made) = (0, 1_200);
        let row = Row { who: Whose::Key(HashBytes([7; 32])), rounds: 3, several: false, count: Count { evidence, judged }, reward: 1_930_549_999_999 };
        assert_eq!(row.cells(), ["3", "0", "770.1", "0%", "1,200", "0.0", "106%", "1,930.5", "severe"]);
    }

    #[test]
    fn an_end_is_a_date_a_time_or_a_block() {
        assert_eq!(When::parse(" 64388506 ", "--from").unwrap(), When::Block(64_388_506));
        assert_eq!(When::parse("2026-12-08", "--from").unwrap(), When::Time(1_796_688_000));
        assert_eq!(When::parse("2026-12-08T15:00:00Z", "--to").unwrap(), When::Time(1_796_742_000));
        let wrong = When::parse("yesterday", "--from").unwrap_err().to_string();
        assert!(wrong.starts_with("--from: ") && wrong.ends_with(", or a masterchain block number"), "{wrong}");
    }

    #[test]
    fn an_interval_is_bounded_by_the_blocks_around_it() {
        let block = |time| Some(Block { hash: HashBytes::default(), time });
        let edges = |first_time, after_time| [block(99), block(first_time), block(199), block(after_time)];
        let (first, last) = interval_edges(5, 9, 100, 200, &edges(100, 200)).unwrap();
        assert_eq!((first.seqno, last.seqno), (5, 9));
        let early = interval_edges(5, 9, 100, 200, &edges(99, 200)).unwrap_err().to_string();
        assert!(early.starts_with("masterchain block 5 is not the first made at or after"), "{early}");
        let late = interval_edges(5, 9, 100, 200, &edges(100, 199)).unwrap_err().to_string();
        assert!(late.starts_with("masterchain block 9 is not the last made before"), "{late}");
        // an endpoint holding nothing before the first block says where an interval can start
        let [_, first, last, after] = edges(100, 200);
        let oldest = interval_edges(5, 9, 100, 200, &[None, first, last, after]).unwrap_err().to_string();
        assert_eq!(oldest, format!("the endpoint lacks masterchain block 4, the one before the interval's first: start the interval after {}", utc(100)));
    }

    #[test]
    fn a_block_range_starts_and_ends_on_its_blocks() {
        let blocks = Interval { from: 1_796_730_000, to: 1_796_733_600, blocks: (Some(64_384_710), Some(64_385_869)) };
        let mut found = evidence();
        blocks.check(&found).unwrap();
        // a neighbour made in the same second moves an end
        found.first.seqno -= 1;
        let refused = blocks.check(&found).unwrap_err().to_string();
        assert!(refused.starts_with("masterchain block 64384710 was made in the same second as its neighbour"), "{refused}");
        // times are what they are
        Interval { blocks: (None, None), ..blocks }.check(&found).unwrap();
    }

    #[test]
    fn the_evidence_reads_back_and_fits_one_cell() {
        let e = evidence();
        let cell = e.cell().unwrap();
        assert_eq!((cell.bit_length(), cell.references_count()), (800, 0));
        assert_eq!(Evidence::read(&cell), Some(e));
        // another tool's description is not read as evidence
        let other = BuilderData::with_raw(vec![0x45, 0x0e, 0x8b, 0xd9], 32).unwrap().into_cell().unwrap();
        assert_eq!(Evidence::read(&other), None);
        let mut wrong_tag = BuilderData::new();
        wrong_tag.append_u32(TAG + 1).unwrap().append_raw(&[0; 96], 768).unwrap();
        assert_eq!(Evidence::read(&wrong_tag.into_cell().unwrap()), None);
    }

    #[test]
    fn an_estimate_reads_as_its_chance() {
        let judged = Judged { mc_expected: 29.0, shard_expected: 30.4, by_masterchain: true, chance: 1e-12, estimate: Estimate::Severe };
        let count = Count { evidence: evidence(), judged };
        assert_eq!(count.estimate(), Estimate::Severe);
        assert!(count.words().starts_with("severe: it made 0% of its share of the masterchain's blocks."), "{}", count.words());
        assert_eq!((chance(0.0123), chance(1.24e-285), chance(0.0)), ("1.23%".into(), "1.2e-285".into(), "under 1e-300".into()));
    }
}
