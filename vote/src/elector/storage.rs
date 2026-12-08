//! The elector's storage read into numbers, in TON's layout: the open election, the credits, the past elections
//! with their frozen stakes and complaints, `grams` and the active set's election.

use std::collections::HashMap;

use anyhow::{Context, Result};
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

pub struct Past {
    pub id: u32,
    pub unfreeze_at: u32,
    /// each frozen stake, by the validator's public key
    pub frozen: HashMap<UInt256, u128>,
    pub total_stake: u128,
    pub bonuses: u128,
    /// each complaint's hash
    pub complaints: Vec<UInt256>,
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
    dict(32, &mut s)?.iterate_slices(|mut key, mut value| {
        let id = key.get_next_u32()?;
        let unfreeze_at = value.get_next_u32()?;
        value.move_by(32 + 256)?; // stake_held, vset_hash
        let mut frozen = HashMap::new();
        dict(256, &mut value)?.iterate_slices(|mut key, mut entry| {
            let public = key.get_next_hash()?;
            entry.move_by(256 + 64)?; // addr, weight
            frozen.insert(public, grams(&mut entry)?);
            Ok(true)
        })?;
        let (total_stake, bonuses) = (grams(&mut value)?, grams(&mut value)?);
        let mut complaints = Vec::new();
        dict(256, &mut value)?.iterate_slices(|mut key, _| {
            complaints.push(key.get_next_hash()?);
            Ok(true)
        })?;
        past.push(Past { id, unfreeze_at, frozen, total_stake, bonuses, complaints });
        Ok(true)
    })?;
    let grams = grams(&mut s)?;
    let active_id = s.get_next_u32()?;
    Ok(Storage { elect, credits, past, grams, active_id })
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
