//! The elector's storage read into numbers, in TON's layout: the open election, the credits, the past elections
//! with their frozen stakes and complaints, `grams` and the active set's election.

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use ever_block::{Cell, Deserializable, Grams, HashmapType, SliceData, UInt256};

use super::sandbox::dict;

pub struct Storage {
    pub elect: Option<Elect>,
    /// what the elector owes each masterchain address, by its account id
    pub credits: HashMap<UInt256, u128>,
    /// in the order of their ids
    pub past: Vec<Past>,
    /// what belongs to no one yet: each new validator set takes an eighth of it as bonuses
    pub grams: u128,
    pub active_id: u32,
}

pub struct Elect {
    pub elect_at: u32,
    pub elect_close: u32,
    pub total_stake: u128,
    /// set once the election is held: its stakes are then frozen or credited
    pub finished: bool,
}

/// An election whose stakes the elector still holds.
pub struct Past {
    pub id: u32,
    /// when the elector pays the stakes out, set when it sees the set retire
    pub unfreeze_at: u32,
    /// the hash of the validator set this election elected: the cell the config holds as param 34, later 32
    pub vset_hash: UInt256,
    /// each frozen stake, by the validator's public key
    pub frozen: HashMap<UInt256, Frozen>,
    pub total_stake: u128,
    pub bonuses: u128,
    /// in the order of their hashes
    pub complaints: Vec<Complaint>,
}

/// One frozen stake: the account it is paid back to, and the stake.
pub struct Frozen {
    pub addr: UInt256,
    pub stake: u128,
}

/// A complaint and the votes for it (`complaint_status#2d`).
#[derive(Clone)]
pub struct Complaint {
    /// the complaint cell's hash: the complaint's id
    pub hash: UInt256,
    /// the accused validator's public key
    pub accused: UInt256,
    pub description: Cell,
    pub created_at: u32,
    /// the filer's masterchain account, which the reward is credited to
    pub reward_addr: UInt256,
    /// what filing cost: the elector keeps it whatever the outcome
    pub paid: u128,
    pub fine: u128,
    /// a share of the stake, in units of 1/2^32
    pub fine_part: u32,
    /// the indexes, in the set `vset_id` names, of the validators that voted
    pub voters: Vec<u16>,
    /// the hash of the validator set the votes were cast in; 0 before the first vote
    pub vset_id: UInt256,
    /// the weight still needed, less one: below 0 once the complaint is accepted
    pub weight_remaining: i64,
}

fn grams(s: &mut SliceData) -> ever_block::Result<u128> {
    Ok(Grams::construct_from(s)?.as_u128())
}

/// Reads `data`, the elector's storage.
pub fn read(data: &Cell) -> Result<Storage> {
    let mut s = SliceData::load_cell(data.clone())?;
    let elect = match s.get_next_bit()? {
        true => {
            let mut e = SliceData::load_cell(s.checked_drain_reference()?)?;
            let (elect_at, elect_close) = (e.get_next_u32()?, e.get_next_u32()?);
            grams(&mut e)?; // min_stake
            let total_stake = grams(&mut e)?;
            dict(256, &mut e)?; // members
            e.get_next_bit()?; // failed
            let finished = e.get_next_bit()?;
            Some(Elect { elect_at, elect_close, total_stake, finished })
        }
        false => None,
    };
    let mut credits = HashMap::new();
    dict(256, &mut s)?.iterate_slices(|mut key, mut value| {
        credits.insert(key.get_next_hash()?, grams(&mut value)?);
        Ok(true)
    })?;
    let mut past = Vec::new();
    let mut failed = None;
    dict(32, &mut s)?.iterate_slices(|mut key, mut value| {
        let id = key.get_next_u32()?;
        let unfreeze_at = value.get_next_u32()?;
        value.move_by(32)?; // stake_held
        let vset_hash = value.get_next_hash()?;
        let mut frozen = HashMap::new();
        dict(256, &mut value)?.iterate_slices(|mut key, mut entry| {
            let public = key.get_next_hash()?;
            let addr = entry.get_next_hash()?;
            entry.move_by(64)?; // weight
            frozen.insert(public, Frozen { addr, stake: grams(&mut entry)? });
            Ok(true)
        })?;
        let (total_stake, bonuses) = (grams(&mut value)?, grams(&mut value)?);
        let mut complaints = Vec::new();
        dict(256, &mut value)?.iterate_slices(|mut key, status| {
            let hash = key.get_next_hash()?;
            match complaint(hash, status) {
                Ok(c) => complaints.push(c),
                Err(e) => failed = Some(e.context(format!("election {id}: a complaint cannot be read"))),
            }
            Ok(true)
        })?;
        past.push(Past { id, unfreeze_at, vset_hash, frozen, total_stake, bonuses, complaints });
        Ok(true)
    })?;
    if let Some(e) = failed {
        return Err(e);
    }
    let grams = grams(&mut s)?;
    let active_id = s.get_next_u32()?;
    Ok(Storage { elect, credits, past, grams, active_id })
}

/// `complaint_status#2d complaint:^ValidatorComplaint voters:(HashmapE 16 True) vset_id:uint256
/// weight_remaining:int64`, with `validator_complaint#bc validator_pubkey:bits256 description:^ComplaintDescr
/// created_at:uint32 severity:uint8 reward_addr:uint256 paid:Grams suggested_fine:Grams suggested_fine_part:uint32`.
fn complaint(hash: UInt256, mut status: SliceData) -> Result<Complaint> {
    ensure!(status.get_next_byte()? == 0x2d, "not a complaint_status");
    let cell = status.checked_drain_reference()?;
    let mut voters = Vec::new();
    dict(16, &mut status)?.iterate_slices(|mut key, _| {
        voters.push(key.get_next_u16()?);
        Ok(true)
    })?;
    let vset_id = status.get_next_hash()?;
    let weight_remaining = status.get_next_u64()? as i64;
    let mut c = SliceData::load_cell(cell)?;
    ensure!(c.get_next_byte()? == 0xbc, "not a validator_complaint");
    let accused = c.get_next_hash()?;
    let description = c.checked_drain_reference()?;
    let created_at = c.get_next_u32()?;
    c.get_next_byte()?; // severity: the elector ignores it
    let reward_addr = c.get_next_hash()?;
    let (paid, fine, fine_part) = (grams(&mut c)?, grams(&mut c)?, c.get_next_u32()?);
    Ok(Complaint { hash, accused, description, created_at, reward_addr, paid, fine, fine_part, voters, vset_id, weight_remaining })
}

impl Storage {
    pub fn elect(&self) -> Result<&Elect> {
        self.elect.as_ref().context("no election open")
    }

    /// The first past election; in the review's states, the only one.
    pub fn election(&self) -> Result<&Past> {
        self.past.first().context("no past election")
    }

    /// What the elector owes: its credits, the open election's stakes, the frozen stakes, their bonuses and
    /// `grams`.
    pub fn owed(&self) -> u128 {
        let open = self.elect.as_ref().filter(|e| !e.finished).map_or(0, |e| e.total_stake);
        self.credits.values().sum::<u128>() + open + self.past.iter().map(|p| p.total_stake + p.bonuses).sum::<u128>() + self.grams
    }
}

impl Complaint {
    /// The fine on `stake`, the stake frozen now: what the elector takes if the complaint passes now
    /// (`punish`), capped at the stake.
    pub fn fine_on(&self, stake: u128) -> u128 {
        stake.min(self.fine + ((stake * self.fine_part as u128) >> 32))
    }

    /// The filer's reward for `fine`: an eighth of it, at most eight times what filing cost.
    pub fn reward(&self, fine: u128) -> u128 {
        (fine >> 3).min(self.paid * 8)
    }

    pub fn accepted(&self) -> bool {
        self.weight_remaining < 0
    }
}
