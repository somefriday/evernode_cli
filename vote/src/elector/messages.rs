//! The elector's messages, in the reference's own formats, each built by one function.

use anyhow::Result;
use ed25519_dalek::{Signer, SigningKey};
use ever_block::{BuilderData, Cell, Grams, IBitstring, Serializable, UInt256};

pub const NEW_STAKE: u32 = 0x4e73744b;
pub const RECOVER_STAKE: u32 = 0x47657424;
pub const UPGRADE_CODE: u32 = 0x4e436f64;
pub const CONFIG_ACCEPTED: u32 = 0xee764f4b;
pub const CONFIG_REJECTED: u32 = 0xee764f6f;
pub const COMPLAINT: u32 = 0x52674370;
pub const VOTE: u32 = 0x56744370;
/// What a vote's signature covers starts with this tag.
pub const VOTE_TAG: u32 = 0x56744350;
/// What a stake's signature covers starts with this tag.
const STAKE_TAG: u32 = 0x654c5074;
/// The elector's new validator set, to the config contract.
pub const NEW_VSET: u32 = 0x4e565354;

/// A bid: `new_stake` signed by a validator key for `wallet`.
pub struct Bid {
    pub wallet: UInt256,
    pub stake_at: u32,
    pub max_factor: u32,
    pub query: u64,
    /// the signature cell's length: 512 bits, or another length made of the signature repeated
    pub signature_bits: usize,
    pub forged: bool,
}

/// `new_stake`: op, query, public key, `stake_at`, `max_factor`, ADNL, and ^signature over
/// `0x654c5074 stake_at max_factor wallet ADNL`.
pub fn new_stake(key: &SigningKey, adnl: &UInt256, bid: &Bid) -> Result<Cell> {
    let mut signed = BuilderData::new();
    signed.append_u32(STAKE_TAG)?.append_u32(bid.stake_at)?.append_u32(bid.max_factor)?;
    signed.append_raw(bid.wallet.as_slice(), 256)?.append_raw(adnl.as_slice(), 256)?;
    let mut signature = key.sign(signed.data()).to_bytes();
    if bid.forged {
        signature[0] ^= 1;
    }
    let mut cell = BuilderData::new();
    cell.append_raw(&[signature, signature].concat(), bid.signature_bits)?;
    let mut body = BuilderData::new();
    body.append_u32(NEW_STAKE)?.append_u64(bid.query)?.append_raw(key.verifying_key().as_bytes(), 256)?;
    body.append_u32(bid.stake_at)?.append_u32(bid.max_factor)?.append_raw(adnl.as_slice(), 256)?;
    body.checked_append_reference(cell.into_cell()?)?;
    body.into_cell()
}

/// An op and a query id, the form of `recover_stake` and of the config contract's answers.
pub fn query(op: u32, query: u64) -> Result<Cell> {
    let mut body = BuilderData::new();
    body.append_u32(op)?.append_u64(query)?;
    body.into_cell()
}

/// 32 bits alone: op 0 is a transfer with a comment; any other op is too short for its query id.
pub fn op(op: u32) -> Result<Cell> {
    let mut body = BuilderData::new();
    body.append_u32(op)?;
    body.into_cell()
}

pub fn empty() -> Result<Cell> {
    BuilderData::new().into_cell()
}

/// `upgrade_code`: op, query, ^code, then ^data for the upgrade hook, or nothing.
pub fn upgrade_code(code: &Cell, data: Option<&Cell>) -> Result<Cell> {
    let mut body = BuilderData::new();
    body.append_u32(UPGRADE_CODE)?.append_u64(1)?;
    body.checked_append_reference(code.clone())?;
    if let Some(data) = data {
        body.checked_append_reference(data.clone())?;
    }
    body.into_cell()
}

/// A complaint's description: a 32-bit tag, under `depth - 1` cells.
pub fn description(tag: u32, depth: usize) -> Result<Cell> {
    let mut cell = BuilderData::new();
    cell.append_u32(tag)?;
    let mut cell = cell.into_cell()?;
    for _ in 1..depth {
        let mut b = BuilderData::new();
        b.checked_append_reference(cell)?;
        cell = b.into_cell()?;
    }
    Ok(cell)
}

/// `complaint`: op, query, election id, then `validator_complaint#bc` against `pubkey` with ^description,
/// asking for `fine` and `fine_part`/2^32 of the stake. The elector keeps `severity` as given, and ignores it;
/// TON's lite-client writes 2 for a severe case and 1 for any other.
pub fn complaint(election: u32, pubkey: &UInt256, description: Cell, fine: u128, fine_part: u32, severity: u8) -> Result<Cell> {
    let mut body = BuilderData::new();
    body.append_u32(COMPLAINT)?.append_u64(4)?.append_u32(election)?;
    body.append_u8(0xbc)?.append_raw(pubkey.as_slice(), 256)?;
    body.checked_append_reference(description)?;
    // created_at and reward_addr: the elector writes its own
    body.append_u32(0)?.append_u8(severity)?.append_raw(&[0; 32], 256)?;
    Grams::zero().write_to(&mut body)?;
    Grams::new(fine)?.write_to(&mut body)?;
    body.append_u32(fine_part)?;
    body.into_cell()
}

/// What the elector prices a complaint by: the bits and the cells of what follows the election id.
pub fn complaint_size(body: &Cell) -> Result<(usize, usize)> {
    fn add(cell: &Cell, bits: &mut usize, refs: &mut usize) {
        for i in 0..cell.references_count() {
            let child = cell.reference(i).unwrap();
            *bits += child.bit_length();
            *refs += 1;
            add(&child, bits, refs);
        }
    }
    let (mut bits, mut refs) = (body.bit_length() - 32 - 64 - 32, 0);
    add(body, &mut bits, &mut refs);
    Ok((bits, refs))
}

/// What a validator signs to vote for complaint `chash`: `tag idx election_id chash`, 42 bytes. The elector
/// checks the signature over these bytes (`check_data_signature`) with param 34's key at `idx`.
pub fn vote_signed(tag: u32, idx: u16, election: u32, chash: &UInt256) -> Result<BuilderData> {
    let mut signed = BuilderData::new();
    signed.append_u32(tag)?.append_u16(idx)?.append_u32(election)?.append_raw(chash.as_slice(), 256)?;
    Ok(signed)
}

/// `vote` with its signature: op, query, signature, then the signed part.
pub fn vote_body(query: u64, signature: &[u8; 64], signed: &BuilderData) -> Result<Cell> {
    let mut body = BuilderData::new();
    body.append_u32(VOTE)?.append_u64(query)?.append_raw(signature, 512)?.append_builder(signed)?;
    body.into_cell()
}

/// `vote`, signed with `key`; `forged` spoils the signature.
pub fn vote(key: &SigningKey, tag: u32, idx: u16, election: u32, chash: &UInt256, forged: bool) -> Result<Cell> {
    let signed = vote_signed(tag, idx, election, chash)?;
    let mut signature = key.sign(signed.data()).to_bytes();
    if forged {
        signature[5] ^= 2;
    }
    vote_body(6, &signature, &signed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complaint_is_priced_by_what_follows_its_election_id() {
        let body = complaint(7, &UInt256::from([1; 32]), description(0xA, 1).unwrap(), 101, 0, 1).unwrap();
        // 0xbc, key, created_at, severity, reward address, paid (4 bits), fine (4 + 8 bits), fine part; the description's 32
        assert_eq!(complaint_size(&body).unwrap(), (8 + 256 + 32 + 8 + 256 + 4 + 12 + 32 + 32, 1));
    }
}
