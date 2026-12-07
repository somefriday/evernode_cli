//! The states the cases start from. Each starts at genesis and is made by messages and ticks on the
//! baseline's code, in a function named for the state; the candidate takes a state over by the upgrade.

use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use ed25519_dalek::SigningKey;
use ever_block::{BuilderData, Cell, ConfigParams, Deserializable, Grams, HashmapE, HashmapType, IBitstring, MsgAddressInt, Serializable, SliceData, UInt256};
use sha2::{Digest, Sha256};

use super::messages::{self, Bid};
use super::sandbox::{EVER, Input, Sandbox, dict, masterchain, store_dict};

pub const VALIDATORS: usize = 40;
/// When the genesis validator set starts.
pub const GENESIS: u32 = 1_000_000;
/// The elector's balance at genesis; its `grams` field starts at 0.
const BALANCE: u128 = 1_000 * EVER;
/// What each block brings the elector from `-1:000…0`.
const FEES: u128 = 3 * EVER;
/// Every bid's `max_factor`: 3.
pub const MAX_FACTOR: u32 = 3 << 16;
/// Seconds between the sandbox's blocks.
pub const BLOCK: u32 = 60;
/// The weight of each genesis validator but validator 0, which holds 3/4 of the set's weight: one vote of
/// its passes a complaint on any code, since the reference never saves a vote (see `complaint_filed`).
const GENESIS_WEIGHT: u64 = 1_000_000;

/// A state the network's params rule out, with the reason: its cases do not run.
#[derive(Debug)]
pub struct Unreachable(pub String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

/// The reason, when `error` says a state is ruled out by the network's params.
pub fn unreachable(error: &anyhow::Error) -> Option<String> {
    error.downcast_ref::<Unreachable>().map(|u| u.0.clone())
}

pub fn seed(label: &str) -> [u8; 32] {
    Sha256::digest(format!("evernode elector check: {label}")).into()
}

/// A test validator: its key, its masterchain wallet, its ADNL address and its stake.
pub struct Validator {
    pub i: usize,
    pub key: SigningKey,
    pub public: UInt256,
    pub wallet: UInt256,
    pub adnl: UInt256,
    pub stake: u128,
}

/// Validator `i`'s key comes from the seed `evernode elector check: validator i`, and its wallet from
/// `wallet i`; it stakes `300000 + (i × 7919 mod 700000)` tokens.
pub fn validators() -> Vec<Validator> {
    (0..VALIDATORS)
        .map(|i| {
            let key = SigningKey::from_bytes(&seed(&format!("validator {i}")));
            Validator {
                i,
                public: UInt256::from(*key.verifying_key().as_bytes()),
                key,
                wallet: UInt256::from(seed(&format!("wallet {i}"))),
                adnl: UInt256::from(seed(&format!("adnl {i}"))),
                stake: (300_000 + (i as u128 * 7919) % 700_000) * EVER,
            }
        })
        .collect()
}

/// What the cases use besides the states: the validators and the other senders.
pub struct Ctx {
    pub validators: Vec<Validator>,
    /// `-1:cdcd…cd`: anyone
    pub stranger: MsgAddressInt,
    /// `-1:000…0`, which brings the fees
    pub zero: MsgAddressInt,
    /// a `0:` address: from the basechain
    pub basechain: MsgAddressInt,
    /// the baseline's code, which `upgrade_code` cases install
    pub baseline: Cell,
    /// p15's `validators_elected_for` and p16's `max_main_validators`, for the suite's own sets
    elected_for: u32,
    main: u16,
}

impl Ctx {
    /// The test validators as a set the elector did not elect, valid from `since`: the genesis set's weights.
    pub fn set_from(&self, since: u32) -> Result<Cell> {
        validator_set(&self.validators, since, self.elected_for, self.main)
    }
}

/// The states, by the function that makes each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Genesis,
    GenesisRecorded,
    ElectionOpen,
    StakesIn,
    ElectionsClosed,
    ElectionsFinished,
    SetInstalled,
    SetKnown,
    SetActive,
    SetRetired,
    UnfreezeDue,
    StakesCredited,
    ComplaintFiled,
    EmptyClosed,
    FewBidsClosed,
    ElectionsFailed,
    EditedActiveElectionMissing,
}

/// What the cases read from the elector's storage (TON's FunC layout).
pub struct Storage {
    pub elect: Option<Elect>,
    pub past: Vec<Past>,
    pub active_id: u32,
}

pub struct Elect {
    pub elect_at: u32,
    pub elect_close: u32,
}

pub struct Past {
    pub id: u32,
    pub unfreeze_at: u32,
    pub complaints: Vec<UInt256>,
}

pub fn storage(sb: &Sandbox) -> Result<Storage> {
    let mut s = SliceData::load_cell(sb.data()?)?;
    let elect = match s.get_next_bit()? {
        true => {
            let mut e = SliceData::load_cell(s.checked_drain_reference()?)?;
            Some(Elect { elect_at: e.get_next_u32()?, elect_close: e.get_next_u32()? })
        }
        false => None,
    };
    dict(256, &mut s)?;
    let mut past = Vec::new();
    dict(32, &mut s)?.iterate_slices(|mut key, mut value| {
        let id = key.get_next_u32()?;
        let unfreeze_at = value.get_next_u32()?;
        value.get_next_u32()?;
        value.get_next_hash()?;
        dict(256, &mut value)?;
        Grams::construct_from(&mut value)?;
        Grams::construct_from(&mut value)?;
        let mut complaints = Vec::new();
        dict(256, &mut value)?.iterate_slices(|mut key, _| {
            complaints.push(key.get_next_hash()?);
            Ok(true)
        })?;
        past.push(Past { id, unfreeze_at, complaints });
        Ok(true)
    })?;
    Grams::construct_from(&mut s)?;
    let active_id = s.get_next_u32()?;
    Ok(Storage { elect, past, active_id })
}


impl Storage {
    pub fn elect(&self) -> Result<&Elect> {
        self.elect.as_ref().context("no election open")
    }

    /// The past election the suite's elections made: the only one.
    pub fn election(&self) -> Result<&Past> {
        self.past.first().context("no past election")
    }
}

/// The elector's storage as TON's elector starts: no election, no credits, no past elections, 0 tokens,
/// no active set.
fn genesis_data() -> Result<Cell> {
    let mut b = BuilderData::new();
    b.append_bit_zero()?.append_bit_zero()?.append_bit_zero()?;
    Grams::zero().write_to(&mut b)?;
    b.append_u32(0)?.append_raw(&[0; 32], 256)?;
    b.into_cell()
}

/// A validator set of the 40 test validators (`validators_ext#12`, every entry `validator_addr#73`) from
/// `since`, for as long as param 15 elects a set for. The genesis set is one, from time 1,000,000.
fn validator_set(validators: &[Validator], since: u32, elected_for: u32, main: u16) -> Result<Cell> {
    let mut list = HashmapE::with_bit_len(16);
    let others = GENESIS_WEIGHT * (validators.len() as u64 - 1);
    let mut total = 0;
    for v in validators {
        let weight = if v.i == 0 { 3 * others } else { GENESIS_WEIGHT };
        total += weight;
        let mut d = BuilderData::new();
        d.append_u8(0x73)?.append_u32(0x8e81278a)?.append_raw(v.public.as_slice(), 256)?.append_u64(weight)?.append_raw(v.adnl.as_slice(), 256)?;
        let key = SliceData::load_builder((v.i as u16).write_to_new_cell()?)?;
        list.set_builder(key, &d)?;
    }
    let mut b = BuilderData::new();
    b.append_u8(0x12)?.append_u32(since)?.append_u32(since + elected_for)?;
    b.append_u16(validators.len() as u16)?.append_u16(main.min(validators.len() as u16))?.append_u64(total)?;
    store_dict(&mut b, &list)?;
    b.into_cell()
}

/// p15: elected_for, elections_start_before, elections_end_before, stake_held_for.
pub fn timing(sb: &Sandbox) -> Result<[u32; 4]> {
    let mut s = SliceData::load_cell(sb.param(15)?.context("no config param 15")?)?;
    Ok([s.get_next_u32()?, s.get_next_u32()?, s.get_next_u32()?, s.get_next_u32()?])
}

/// The `utime_since` of a validator set cell.
fn set_since(set: &Cell) -> Result<u32> {
    let mut s = SliceData::load_cell(set.clone())?;
    s.move_by(8)?;
    s.get_next_u32()
}

pub struct States {
    pub ctx: Ctx,
    genesis: Sandbox,
    built: HashMap<State, Sandbox>,
}

impl States {
    /// The genesis state under the network's params (`params`, with `config` the config contract's
    /// account), the baseline's `code` at param 1's address, and params 34 and 36 the suite's own.
    pub fn new(params: Cell, config: UInt256, code: Cell) -> Result<Self> {
        let validators = validators();
        let params = ConfigParams::with_address_and_params(config, Some(params));
        let mut sb = Sandbox::new(params, code.clone(), genesis_data()?, BALANCE, GENESIS)?;
        let [elected_for, ..] = timing(&sb)?;
        let main = SliceData::load_cell(sb.param(16)?.context("no config param 16")?)?.get_next_u16()?.max(1);
        let set = validator_set(&validators, GENESIS, elected_for, main)?;
        sb.set_param(34, Some(&set))?;
        sb.set_param(36, None)?;
        let ctx = Ctx {
            validators,
            stranger: masterchain(&UInt256::from([0xcd; 32]))?,
            zero: masterchain(&UInt256::default())?,
            basechain: MsgAddressInt::with_standart(None, 0, UInt256::from(seed("basechain wallet")).into())?,
            baseline: code,
            elected_for,
            main,
        };
        Ok(Self { ctx, genesis: sb, built: HashMap::new() })
    }

    /// The state, made once.
    pub fn get(&mut self, state: State) -> Result<Sandbox> {
        if let Some(sb) = self.built.get(&state) {
            return Ok(sb.clone());
        }
        let sb = self.make(state).with_context(|| format!("the state {state:?} cannot be made"))?;
        self.built.insert(state, sb.clone());
        Ok(sb)
    }

    fn make(&mut self, state: State) -> Result<Sandbox> {
        use State::*;
        Ok(match state {
            Genesis => self.genesis.clone(),
            // the first tick records the genesis set as the current one
            GenesisRecorded => {
                let mut sb = self.get(Genesis)?;
                self.block(&mut sb, vec![])?;
                sb
            }
            ElectionOpen => {
                let mut sb = self.get(GenesisRecorded)?;
                let [elected_for, begin_before, ..] = timing(&sb)?;
                sb.now = GENESIS + elected_for - begin_before;
                self.block(&mut sb, vec![])?;
                storage(&sb)?.elect().context("the elector announced no election")?;
                sb
            }
            StakesIn => self.bids(VALIDATORS)?,
            ElectionsClosed => {
                let mut sb = self.get(StakesIn)?;
                sb.now = storage(&sb)?.elect()?.elect_close;
                sb
            }
            ElectionsFinished => {
                let mut sb = self.get(ElectionsClosed)?;
                self.block(&mut sb, vec![])?;
                ensure!(sb.to_config.len() == 1, "the elections sent no validator set to the config contract");
                sb
            }
            // the config contract accepts the set and publishes it as param 36
            SetInstalled => {
                let mut sb = self.get(ElectionsFinished)?;
                let set = new_set(&sb)?;
                let elect_at = storage(&sb)?.elect()?.elect_at;
                let answer = Input::Message { src: Box::new(sb.config.clone()), value: EVER, body: messages::query(messages::CONFIG_ACCEPTED, elect_at as u64)?, bounced: false };
                sb.run(&answer, false)?;
                sb.set_param(36, Some(&set))?;
                sb
            }
            SetKnown => {
                let mut sb = self.get(SetInstalled)?;
                self.block(&mut sb, vec![])?;
                ensure!(storage(&sb)?.elect.is_none(), "the elector did not see its set installed");
                sb
            }
            // the set's start: the config contract moves param 36 to param 34
            SetActive => {
                let mut sb = self.get(SetKnown)?;
                activate(&mut sb)?;
                self.block(&mut sb, vec![])?;
                ensure!(storage(&sb)?.active_id != 0, "the elector did not record its set as the active one");
                sb
            }
            // the config contract publishes a set the elector did not elect
            SetRetired => {
                let mut sb = self.get(SetActive)?;
                sb.now += BLOCK;
                sb.set_param(34, Some(&self.ctx.set_from(sb.now)?))?;
                self.block(&mut sb, vec![])?;
                ensure!(storage(&sb)?.active_id == 0, "the elector did not retire its set");
                sb
            }
            UnfreezeDue => {
                let mut sb = self.get(SetRetired)?;
                sb.now = storage(&sb)?.election()?.unfreeze_at;
                sb
            }
            // the config contract rejects the set, which credits every stake back
            StakesCredited => {
                let mut sb = self.get(ElectionsFinished)?;
                let elect_at = storage(&sb)?.elect()?.elect_at;
                let answer = Input::Message { src: Box::new(sb.config.clone()), value: EVER, body: messages::query(messages::CONFIG_REJECTED, elect_at as u64)?, bounced: false };
                sb.run(&answer, false)?;
                sb
            }
            // A complaint against validator 5 at its price (`complaint_fine`), while the elected set is published but the genesis
            // set still current: votes then count the genesis set's weights.
            ComplaintFiled => {
                let mut sb = self.get(SetInstalled)?;
                let body = complaint_against(&self.ctx, &sb, 5, complaint_fine(&self.ctx, &sb)?)?;
                let value = complaint_price(&sb, &body)?;
                let run = sb.run(&Input::Message { src: Box::new(self.ctx.stranger.clone()), value, body, bounced: false }, false)?;
                ensure!(run.answer() == Some(0xf2676350), "the elector refused the complaint");
                sb
            }
            EmptyClosed => {
                let mut sb = self.get(ElectionOpen)?;
                sb.now = storage(&sb)?.elect()?.elect_close;
                sb
            }
            // one bid fewer than param 16's minimum number of validators
            FewBidsClosed => {
                let sb = self.get(ElectionOpen)?;
                let mut p16 = SliceData::load_cell(sb.param(16)?.context("no config param 16")?)?;
                p16.move_by(32)?;
                let min = p16.get_next_u16()? as usize;
                if min < 2 {
                    return Err(Unreachable(format!("param 16's minimum number of validators is {min}")).into());
                }
                ensure!(min <= VALIDATORS, "param 16 asks for {min} validators: the suite has {VALIDATORS}");
                let mut sb = self.bids(min - 1)?;
                sb.now = storage(&sb)?.elect()?.elect_close;
                sb
            }
            ElectionsFailed => {
                let mut sb = self.get(FewBidsClosed)?;
                self.block(&mut sb, vec![])?;
                sb
            }
            // edited: no message removes the active election from the past ones
            EditedActiveElectionMissing => {
                let mut sb = self.get(SetActive)?;
                let id = storage(&sb)?.active_id;
                let mut s = SliceData::load_cell(sb.data()?)?;
                let elect = dict(32, &mut s)?;
                let credits = dict(256, &mut s)?;
                let mut past = dict(32, &mut s)?;
                past.remove(SliceData::load_builder(id.write_to_new_cell()?)?)?;
                let mut b = BuilderData::new();
                store_dict(&mut b, &elect)?;
                store_dict(&mut b, &credits)?;
                store_dict(&mut b, &past)?;
                b.checked_append_references_and_data(&s)?;
                sb.set_data(b.into_cell()?)?;
                sb
            }
        })
    }

    /// The election open, then the first `n` validators' bids, in one block.
    fn bids(&mut self, n: usize) -> Result<Sandbox> {
        let mut sb = self.get(State::ElectionOpen)?;
        let stake_at = storage(&sb)?.elect()?.elect_at;
        sb.now += BLOCK;
        let mut inputs = Vec::new();
        for v in &self.ctx.validators[..n] {
            let bid = Bid { wallet: v.wallet.clone(), stake_at, max_factor: MAX_FACTOR, query: 1000 + v.i as u64, signature_bits: 512, forged: false };
            inputs.push(Input::Message { src: Box::new(masterchain(&v.wallet)?), value: v.stake + EVER, body: messages::new_stake(v, &bid)?, bounced: false });
        }
        self.block(&mut sb, inputs)?;
        Ok(sb)
    }

    /// A block: the elector's tick, the fees, then the messages in order; each must succeed.
    fn block(&self, sb: &mut Sandbox, inputs: Vec<Input>) -> Result<()> {
        let fees = Input::Message { src: Box::new(self.ctx.zero.clone()), value: FEES, body: messages::empty()?, bounced: false };
        for input in [Input::Tick, fees].iter().chain(&inputs) {
            let run = sb.run(input, false)?;
            if !run.success {
                bail!("a transaction fails with exit code {}", run.exit);
            }
        }
        Ok(())
    }
}

/// The validator set the elector sent the config contract.
pub fn new_set(sb: &Sandbox) -> Result<Cell> {
    let message = sb.to_config.last().context("the elector sent the config contract nothing")?;
    let mut body = message.body().context("an empty message to the config contract")?;
    ensure!(body.get_next_u32()? == messages::NEW_VSET, "the elector sent the config contract something else");
    body.checked_drain_reference()
}

/// The set's start: param 36 moves to param 34.
pub fn activate(sb: &mut Sandbox) -> Result<()> {
    let set = sb.param(36)?.context("no next validator set")?;
    sb.now = sb.now.max(set_since(&set)?);
    sb.set_param(34, Some(&set))?;
    sb.set_param(36, None)
}

/// A complaint against validator `target` in the suite's election.
pub fn complaint_against(ctx: &Ctx, sb: &Sandbox, target: usize, fine: u128) -> Result<Cell> {
    let election = storage(sb)?.election()?.id;
    messages::complaint(election, &ctx.validators[target].public, messages::description(0xA, 1)?, fine)
}

/// The fine every complaint of the suite asks for: twice what the same complaint costs, so above its price on
/// any network (p13 sets the deposit), and far below any test validator's stake.
pub fn complaint_fine(ctx: &Ctx, sb: &Sandbox) -> Result<u128> {
    Ok(2 * complaint_price(sb, &complaint_against(ctx, sb, 5, 0)?)?)
}

/// What the elector's own `complaint_storage_price` asks for `body`, kept until the election unfreezes.
pub fn complaint_price(sb: &Sandbox, body: &Cell) -> Result<u128> {
    use super::sandbox::Arg;
    let unfreeze_at = storage(sb)?.election()?.unfreeze_at;
    let (bits, refs) = messages::complaint_size(body)?;
    let expire_in = unfreeze_at.saturating_sub(sb.now) as i64;
    let mut sb = sb.clone();
    let run = sb.run(&Input::Get { method: "complaint_storage_price", args: vec![Arg::Int(bits as i64), Arg::Int(refs as i64), Arg::Int(expire_in)] }, false)?;
    let price = run.values.filter(|_| run.success).context("complaint_storage_price fails")?;
    price.parse().with_context(|| format!("complaint_storage_price returns {price}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The suite skips a ruled-out state's cases even when the state is made from it through other states.
    #[test]
    fn a_ruled_out_state_is_known_through_the_states_made_from_it() {
        let error = anyhow::Error::new(Unreachable("param 16's minimum number of validators is 1".into()))
            .context("the state FewBidsClosed cannot be made")
            .context("the state ElectionsFailed cannot be made");
        assert_eq!(unreachable(&error).as_deref(), Some("param 16's minimum number of validators is 1"));
        assert_eq!(unreachable(&anyhow::anyhow!("the elector announced no election")), None);
    }
}
