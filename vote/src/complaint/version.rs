//! The outdated-node reason: the rounds in which a validator's blocks carried an older node version than the one
//! the filer names. ever-node writes its protocol version into every block it makes (`gen_software_version`).
//! A round in which it made no blocks shows no version: that is the missed-blocks reason.

use anyhow::{Context, Result, ensure};
use ever_block::{Cell, SliceData};
use tycho_types::models::StdAddr;
use tycho_types::prelude::HashBytes;

use super::count::{self, Pin, Round};
use super::history::Whose;
use crate::graphql::Graphql;
use crate::timeline::utc;

/// The evidence's tag: `node_versions`.
pub const TAG: u32 = 0x4576_4e56;
/// tag, from, to, two pinned blocks, the version, three round counts, the highest version seen
const BITS: usize = 32 * 3 + (32 + 256) * 2 + 32 + 16 * 3 + 32;

/// A complaint's evidence for this reason: the interval pinned to its first and last masterchain blocks, the
/// version named, and the accused's rounds: in the set, behind that version, without blocks; and the highest
/// version its blocks carried.
#[derive(Clone, Debug, PartialEq)]
pub struct Versions {
    pub from: u32,
    pub to: u32,
    pub first: Pin,
    pub last: Pin,
    pub version: u32,
    pub rounds: u16,
    pub behind: u16,
    pub silent: u16,
    pub highest: u32,
}

impl Versions {
    pub fn cell(&self) -> Result<Cell> {
        use ever_block::{BuilderData, IBitstring};
        let mut b = BuilderData::new();
        b.append_u32(TAG)?.append_u32(self.from)?.append_u32(self.to)?;
        for pin in [&self.first, &self.last] {
            b.append_u32(pin.seqno)?.append_raw(pin.hash.as_slice(), 256)?;
        }
        b.append_u32(self.version)?.append_u16(self.rounds)?.append_u16(self.behind)?.append_u16(self.silent)?.append_u32(self.highest)?;
        b.into_cell()
    }

    /// The evidence in `cell`; `None` for a description in another layout.
    pub fn read(cell: &Cell) -> Option<Self> {
        if cell.bit_length() != BITS || cell.references_count() != 0 {
            return None;
        }
        let mut s = SliceData::load_cell(cell.clone()).ok()?;
        if s.get_next_u32().ok()? != TAG {
            return None;
        }
        let (from, to) = (s.get_next_u32().ok()?, s.get_next_u32().ok()?);
        let mut pin = || Some(Pin { seqno: s.get_next_u32().ok()?, hash: s.get_next_hash().ok()? });
        let (first, last) = (pin()?, pin()?);
        Some(Versions {
            from,
            to,
            first,
            last,
            version: s.get_next_u32().ok()?,
            rounds: s.get_next_u16().ok()?,
            behind: s.get_next_u16().ok()?,
            silent: s.get_next_u16().ok()?,
            highest: s.get_next_u32().ok()?,
        })
    }

    /// The counts in a line.
    pub fn numbers(&self) -> String {
        let highest = if self.highest > 0 { format!(", the highest version seen {}", self.highest) } else { String::new() };
        format!("in the set in {} rounds, behind version {} in {}, without blocks in {}{highest}", self.rounds, self.version, self.behind, self.silent)
    }

    /// The interval and its masterchain blocks.
    pub fn interval(&self) -> String {
        format!("from {} to {} (masterchain blocks {} to {})", utc(self.from), utc(self.to), self.first.seqno, self.last.seqno)
    }
}

/// One validator's versions in one round: its blocks, and the lowest and highest version among them.
#[derive(Clone, Copy, Default)]
pub struct Seen {
    pub blocks: u64,
    pub lowest: Option<u32>,
    pub highest: Option<u32>,
}

impl Seen {
    fn add(&mut self, other: Seen) {
        self.blocks += other.blocks;
        self.lowest = self.lowest.into_iter().chain(other.lowest).min();
        self.highest = self.highest.into_iter().chain(other.highest).max();
    }

    /// The versions in words: `60`, `59 to 60`, or `no blocks`.
    pub fn words(&self) -> String {
        match (self.lowest, self.highest) {
            (Some(lo), Some(hi)) if lo == hi => hi.to_string(),
            (Some(lo), Some(hi)) => format!("{lo} to {hi}"),
            _ => "no blocks".into(),
        }
    }
}

/// One round's part of a range, read for every key of its set: each key's versions, and the part of the set's
/// weight whose blocks carried `version` or newer.
pub struct Part<'a> {
    pub round: &'a Round,
    pub seen: Vec<Seen>,
    pub newer: f64,
    pub fees: u128,
}

/// The reads [`parts`] takes: one query per 20 keys of each round's part.
pub fn reads<'a>(rounds: impl IntoIterator<Item = &'a Round>, range: (u32, u32)) -> usize {
    count::parts_of(rounds, range).map(|(r, _, _)| r.set.list.len().div_ceil(count::KEYS_PER_QUERY).max(1)).sum()
}

/// The versions of every key of each round's part of `from..to`, with the fees the elector took meanwhile.
pub fn parts<'a>(chain: &Graphql, rounds: &'a [Round], elector: &StdAddr, version: u32, from: u32, to: u32) -> Result<Vec<Part<'a>>> {
    let mut parts = Vec::new();
    let n = count::parts_of(rounds, (from, to)).count();
    for (i, (round, start, end)) in count::parts_of(rounds, (from, to)).enumerate() {
        crate::progress::doing(format!("round {} of {n}: reading versions", i + 1));
        let keys: Vec<HashBytes> = round.set.list.iter().map(|v| v.public_key).collect();
        let mut seen = Vec::with_capacity(keys.len());
        let mut fees = 0;
        for (i, chunk) in keys.chunks(count::KEYS_PER_QUERY).enumerate() {
            let (versions, sum) = chain.versions(start, end, chunk, (i == 0).then_some(elector))?;
            seen.extend(versions.into_iter().map(|(blocks, lowest, highest)| Seen { blocks, lowest, highest }));
            fees += sum.unwrap_or(0);
        }
        let newer: u128 = round.set.list.iter().zip(&seen).filter(|(_, s)| s.highest.is_some_and(|h| h >= version)).map(|(v, _)| v.weight as u128).sum();
        let newer = newer as f64 / (round.set.total_weight as f64).max(1.0);
        parts.push(Part { round, seen, newer, fees });
    }
    ensure!(!parts.is_empty(), "no validator set covers {} to {}", utc(from), utc(to));
    Ok(parts)
}

/// One validator's rounds over a range: in the set, behind `version`, without blocks; its versions; and what
/// its pool earned.
#[derive(Default)]
pub struct Tally {
    pub rounds: u16,
    pub behind: u16,
    pub silent: u16,
    pub seen: Seen,
    pub reward: u128,
    /// it held several keys in one set
    pub several: bool,
}

/// The tally of the keys `counted` over the parts, and each part's versions of those keys (`None` where none
/// was in the set).
pub fn tally(parts: &[Part], counted: impl Fn(&HashBytes) -> bool, version: u32) -> (Tally, Vec<Option<Seen>>) {
    let mut t = Tally::default();
    let mut each = Vec::new();
    for part in parts {
        let at: Vec<usize> = part.round.set.list.iter().enumerate().filter(|(_, v)| counted(&v.public_key)).map(|(i, _)| i).collect();
        if at.is_empty() {
            each.push(None);
            continue;
        }
        let mut seen = Seen::default();
        at.iter().for_each(|i| seen.add(part.seen[*i]));
        t.rounds += 1;
        t.several |= at.len() > 1;
        if seen.blocks == 0 {
            t.silent += 1;
        } else if seen.highest.is_some_and(|h| h < version) {
            t.behind += 1;
        }
        t.seen.add(seen);
        t.reward += count::reward(part.round, at, part.fees);
        each.push(Some(seen));
    }
    (t, each)
}

/// The evidence for the keys `counted` over `from..to`, pinned to its first and last masterchain blocks; `pinned`:
/// the blocks a complaint's evidence names, which must be those.
pub fn evidence(chain: &Graphql, t: &Tally, version: u32, from: u32, to: u32, pinned: Option<(&Pin, &Pin)>) -> Result<Versions> {
    let (first, last) = count::pins(chain, from, to, pinned)?;
    Ok(Versions { from, to, first, last, version, rounds: t.rounds, behind: t.behind, silent: t.silent, highest: t.seen.highest.unwrap_or(0) })
}

/// Every validator of the parts, by owner, with its tally: the most rounds behind first, then the most without
/// blocks.
pub fn rows(parts: &[Part], whose: impl Fn(&HashBytes) -> Whose, version: u32) -> Vec<(Whose, Tally)> {
    let mut owners: Vec<Whose> = Vec::new();
    for part in parts {
        for v in &part.round.set.list {
            let who = whose(&v.public_key);
            if !owners.contains(&who) {
                owners.push(who);
            }
        }
    }
    let mut rows: Vec<(Whose, Tally)> = owners
        .into_iter()
        .map(|who| {
            let (t, _) = tally(parts, |key| whose(key) == who, version);
            (who, t)
        })
        .collect();
    rows.sort_by_key(|(_, t)| std::cmp::Reverse((t.behind, t.silent)));
    rows
}

/// The table's cells after the validator: rounds, behind, without blocks, versions, reward.
pub fn cells(t: &Tally) -> Vec<String> {
    vec![t.rounds.to_string(), t.behind.to_string(), t.silent.to_string(), t.seen.words(), count::tokens_tenth(t.reward)]
}

/// `--version`: needed with this reason, refused with the other.
pub fn named(version: Option<u32>) -> Result<u32> {
    version.context("--reason outdated-node needs --version N: the node version the validators should have run")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ever_block::UInt256;

    #[test]
    fn the_evidence_reads_back_and_fits_one_cell() {
        let versions = Versions {
            from: 1_796_730_000,
            to: 1_796_733_600,
            first: Pin { seqno: 64_384_710, hash: UInt256::from([1; 32]) },
            last: Pin { seqno: 64_385_869, hash: UInt256::from([2; 32]) },
            version: 61,
            rounds: 9,
            behind: 7,
            silent: 1,
            highest: 60,
        };
        let cell = versions.cell().unwrap();
        assert_eq!(cell.bit_length(), BITS);
        assert_eq!(Versions::read(&cell), Some(versions.clone()));
        // the other reason's evidence is not this one
        assert_eq!(count::Evidence::read(&cell), None);
        assert_eq!(versions.numbers(), "in the set in 9 rounds, behind version 61 in 7, without blocks in 1, the highest version seen 60");
    }

    #[test]
    fn versions_read_as_one_number_a_range_or_none() {
        assert_eq!(Seen { blocks: 5, lowest: Some(60), highest: Some(60) }.words(), "60");
        assert_eq!(Seen { blocks: 5, lowest: Some(59), highest: Some(60) }.words(), "59 to 60");
        assert_eq!(Seen::default().words(), "no blocks");
        let mut seen = Seen { blocks: 5, lowest: Some(60), highest: Some(60) };
        seen.add(Seen { blocks: 2, lowest: Some(59), highest: Some(61) });
        assert_eq!((seen.blocks, seen.lowest, seen.highest), (7, Some(59), Some(61)));
        assert!(named(None).is_err());
    }
}
