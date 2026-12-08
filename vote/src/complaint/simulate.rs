//! A complaint played to its end on a copy of the live elector: the answer to filing, the votes it needs,
//! the fine, the reward, the rest and its election's payout. Nothing is sent.
//!
//! The votes are signed by stand-in keys: the copy's param 34 keeps each validator's index and weight, with
//! its key replaced. The elector checks a vote against param 34's key at the vote's index and counts that
//! entry's weight, so the stand-ins vote as the set would.

use anyhow::{Context, Result, bail, ensure};
use ed25519_dalek::SigningKey;
use ever_block::{BuilderData, Cell, ConfigParams, HashmapE, HashmapType, IBitstring, Serializable, SliceData, UInt256};
use sha2::{Digest, Sha256};
use tycho_types::models::{AccountState, OptionalAccount};

use super::View;
use super::count::{Evidence, Pin};
use crate::EVER;
use crate::elector::sandbox::{Input, Sandbox, dict, masterchain, store_dict};
use crate::elector::storage::{Complaint, Storage};
use crate::elector::{answers, messages};

/// The copy's filer, `-1:7777…`, and where its votes come from, `-1:7878…`.
pub const FILER: [u8; 32] = [0x77; 32];
const VOTER: [u8; 32] = [0x78; 32];
/// What a filer sends on top of the price, which the elector hands back: `complaint_storage_price` includes it.
pub const RETURNED: u128 = 1 << 30;
/// The elector's answer to a complaint it registers.
const FILED: u32 = 0xf2676350;
/// The elector answers a vote with `VOTED + status`.
const VOTED: u32 = 0xd6745240;
/// Ticks the copy runs to reach a payout: each runs one of the elector's jobs.
const TICKS: usize = 8;

/// A copy of the live elector under the network's config; with `code`, the copy installs it first, as an
/// accepted upgrade proposal would.
pub fn copy(view: &View, code: Option<&Cell>) -> Result<Sandbox> {
    let to = crate::proposal::to_ever;
    let account = view.elector.parse::<OptionalAccount>()?.0.context("the elector's account does not exist")?;
    let AccountState::Active(state) = account.state else { bail!("the elector's account is not active") };
    let live = to(&state.code.context("the elector has no code")?)?;
    let data = to(&state.data.context("the elector has no data")?)?;
    let params = to(view.cfg.params.root().as_ref().context("the config has no params")?)?;
    let params = ConfigParams::with_address_and_params(UInt256::from(view.cfg.address.address.0), Some(params));
    let mut sb = Sandbox::new(params, live, data, account.balance.tokens.into_inner(), view.now)?;
    if let Some(code) = code {
        let body = messages::upgrade_code(code, Some(&messages::empty()?))?;
        let run = sb.run(&Input::Message { src: Box::new(sb.config.clone()), value: EVER, body, bounced: false }, false)?;
        ensure!(
            run.success && sb.code()?.repr_hash() == code.repr_hash(),
            "the copy of the elector does not install the code: it {} (exit {})",
            answers::words(run.answer(), None, false),
            run.exit
        );
    }
    Ok(sb)
}

/// One stand-in validator: its index and weight in param 34, and the key that signs for it.
struct StandIn {
    idx: u16,
    weight: u64,
    key: SigningKey,
}

/// Param 34 with each key replaced by a stand-in's, the stand-ins heaviest first, and the total weight.
fn stand_ins(vset: &Cell) -> Result<(Cell, Vec<StandIn>, u64)> {
    let mut s = SliceData::load_cell(vset.clone())?;
    ensure!(s.get_next_byte()? == 0x12, "param 34 is not validators_ext#12");
    let mut set = BuilderData::new();
    set.append_u8(0x12)?.append_u32(s.get_next_u32()?)?.append_u32(s.get_next_u32()?)?;
    set.append_u16(s.get_next_u16()?)?.append_u16(s.get_next_u16()?)?;
    let total = s.get_next_u64()?;
    set.append_u64(total)?;
    let mut list = HashmapE::with_bit_len(16);
    let mut stand_ins = Vec::new();
    dict(16, &mut s)?.iterate_slices(|mut index, mut entry| {
        let idx = index.get_next_u16()?;
        let (tag, magic) = (entry.get_next_byte()?, entry.get_next_u32()?);
        entry.move_by(256)?; // the validator's key
        let weight = entry.get_next_u64()?;
        let key = SigningKey::from_bytes(&Sha256::digest(format!("stand-in validator {idx}")).into());
        let mut descr = BuilderData::new();
        descr.append_u8(tag)?.append_u32(magic)?.append_raw(&key.verifying_key().to_bytes(), 256)?.append_u64(weight)?;
        // the rest as it is: the ADNL address
        descr.checked_append_references_and_data(&entry)?;
        list.set_builder(SliceData::load_builder(idx.write_to_new_cell()?)?, &descr)?;
        stand_ins.push(StandIn { idx, weight, key });
        Ok(true)
    })?;
    store_dict(&mut set, &list)?;
    stand_ins.sort_by(|a, b| b.weight.cmp(&a.weight).then(a.idx.cmp(&b.idx)));
    Ok((set.into_cell()?, stand_ins, total))
}

/// A stand-in's vote for complaint `chash`; the status the elector answers: 2 accepted, 1 registered, 0 voted
/// already, below 0 refused.
fn vote(sb: &mut Sandbox, voter: &StandIn, election: u32, chash: &UInt256) -> Result<i32> {
    let body = messages::vote(&voter.key, messages::VOTE_TAG, voter.idx, election, chash, false)?;
    let run = sb.run(&Input::Message { src: Box::new(masterchain(&UInt256::from(VOTER))?), value: EVER, body, bounced: false }, false)?;
    ensure!(run.success, "a vote fails on the copy (exit {})", run.exit);
    Ok(run.answer().context("the elector does not answer a vote")?.wrapping_sub(VOTED) as i32)
}

/// A complaint's description the size of the evidence this tool builds: the elector prices a complaint by
/// its size and never reads it.
pub fn placeholder() -> Result<Cell> {
    let pin = Pin { seqno: 0, hash: UInt256::default() };
    Evidence { from: 0, to: 0, first: pin.clone(), last: pin, mc_made: 0, mc_total: 0, shard_made: 0, shard_total: 0 }.cell()
}

/// What to play: a filed complaint, or a new one: its message body, sent by `filer`.
pub enum Plan {
    Filed(UInt256),
    New { election: u32, accused: UInt256, body: Cell, filer: UInt256 },
}

/// A new complaint on the copy, filed by the copy's own filer with a description of the evidence's size.
pub fn plan(election: u32, accused: UInt256, fine: u128, fine_part: u32) -> Result<Plan> {
    let body = messages::complaint(election, &accused, placeholder()?, fine, fine_part, 1)?;
    Ok(Plan::New { election, accused, body, filer: UInt256::from(FILER) })
}

/// A complaint played on the copy.
pub struct Outcome {
    pub election: u32,
    pub accused: UInt256,
    /// the accused's frozen stake, before the complaint
    pub stake: u128,
    /// a new complaint: the elector's answer to filing, and what was sent: `complaint_storage_price`'s answer
    pub filing: Option<(u32, u128)>,
    /// the complaint as the elector stores it; `None` when it was refused
    pub complaint: Option<Complaint>,
    /// the fewest validators, heaviest first, whose votes pass it, and their weight, of the set's total
    pub needed: (usize, u64, u64),
    /// a second vote of the same key is refused: the elector saves votes
    pub saves_votes: Option<bool>,
    /// why it did not pass, in words
    pub stopped: Option<String>,
    pub passed: Option<Passed>,
}

/// What passing did on the copy.
pub struct Passed {
    /// the stake taken, the filer's credit and the elector's own share
    pub fine: u128,
    pub reward: u128,
    pub rest: u128,
    pub payout: Option<Payout>,
}

/// The accused's payout when the elector releases the election.
pub struct Payout {
    pub at: u32,
    /// the election's set validates now: the payout follows its planned end, and moves if it ends later
    pub planned: bool,
    pub addr: UInt256,
    pub credited: u128,
    /// the stake left plus its share of the election's bonuses, as `unfreeze_with_bonuses` computes it
    pub expected: u128,
}

/// Plays `plan` on the copy `sb`: to its end, or, without `whole`, until it is known whether the elector
/// saves votes.
pub fn play(mut sb: Sandbox, plan: Plan, whole: bool) -> Result<Outcome> {
    let before = sb.storage()?;
    let (election, chash, filing) = match plan {
        Plan::Filed(hash) => {
            let past = before.past.iter().find(|p| p.complaints.iter().any(|c| c.hash == hash)).context("the elector holds no such complaint")?;
            (past.id, hash, None)
        }
        Plan::New { election, accused, body, filer } => {
            let past = before.past.iter().find(|p| p.id == election).with_context(|| format!("the elector holds no stakes of election {election}"))?;
            // exactly what the getter asks: mainnet's elector refuses more (TON's 2020 code), TON's current one less
            let send = sb.complaint_price(&body, past.unfreeze_at)?;
            let run = sb.run(&Input::Message { src: Box::new(masterchain(&filer)?), value: send, body, bounced: false }, false)?;
            let answer = run.answer().filter(|_| run.success).with_context(|| format!("the complaint fails on the copy (exit {})", run.exit))?;
            let stake = past.frozen.get(&accused).map_or(0, |f| f.stake);
            if answer != FILED {
                return Ok(Outcome {
                    election,
                    accused,
                    stake,
                    filing: Some((answer, send)),
                    complaint: None,
                    needed: (0, 0, 0),
                    saves_votes: None,
                    stopped: Some(answers::words(Some(answer), None, false)),
                    passed: None,
                });
            }
            let filed = sb.storage()?;
            let added = filed.past.iter().find(|p| p.id == election).into_iter().flat_map(|p| &p.complaints).find(|c| !past.complaints.iter().any(|o| o.hash == c.hash));
            (election, added.context("the elector accepted the complaint but holds no new one")?.hash.clone(), Some((answer, send)))
        }
    };
    let st = sb.storage()?;
    let past = st.past.iter().find(|p| p.id == election).context("no such election")?;
    let complaint = past.complaints.iter().find(|c| c.hash == chash).context("no such complaint")?.clone();
    let stake = past.frozen.get(&complaint.accused).map_or(0, |f| f.stake);
    let (standin, voters, total) = stand_ins(&sb.param(34)?.context("no param 34")?)?;
    let mut outcome = Outcome {
        election,
        accused: complaint.accused.clone(),
        stake,
        filing,
        complaint: Some(complaint.clone()),
        needed: needed(&voters, total),
        saves_votes: None,
        stopped: None,
        passed: None,
    };
    if complaint.accepted() {
        outcome.stopped = Some("it was accepted already: the fine was taken".into());
        return Ok(outcome);
    }
    sb.set_param(34, Some(&standin))?;
    let first = vote(&mut sb, &voters[0], election, &chash)?;
    if first < 1 {
        outcome.stopped = Some(answers::words(Some(VOTED.wrapping_add(first as u32)), None, false));
        return Ok(outcome);
    }
    let again = vote(&mut sb, &voters[0], election, &chash)?;
    outcome.saves_votes = Some(again == 0);
    if !whole {
        return Ok(outcome);
    }
    if again != 0 {
        outcome.stopped = Some(format!("the elector does not save votes: the same key's second vote {}", answers::words(Some(VOTED.wrapping_add(again as u32)), None, false)));
        return Ok(outcome);
    }
    let (mut status, mut cast) = (first, 1);
    for voter in &voters[1..] {
        if status == 2 {
            break;
        }
        status = vote(&mut sb, voter, election, &chash)?;
        cast += 1;
        ensure!(status >= 1, "a stand-in's vote is refused on the copy: the elector {}", answers::words(Some(VOTED.wrapping_add(status as u32)), None, false));
    }
    ensure!(status == 2, "every stand-in voted and the complaint did not pass");
    ensure!(cast == outcome.needed.0, "the copy passed it with {cast} votes, where the weights call for {}", outcome.needed.0);
    let after = sb.storage()?;
    let left = after.past.iter().find(|p| p.id == election).and_then(|p| p.frozen.get(&complaint.accused)).map_or(0, |f| f.stake);
    let credit = |s: &Storage| s.credits.get(&complaint.reward_addr).copied().unwrap_or(0);
    let addr = past.frozen.get(&complaint.accused).map(|f| f.addr.clone());
    let payout = match addr {
        Some(addr) => payout(&mut sb, election, &complaint.accused, &addr)?,
        None => None,
    };
    outcome.passed = Some(Passed { fine: stake - left, reward: credit(&after) - credit(&st), rest: after.grams - st.grams, payout });
    Ok(outcome)
}

/// The fewest stand-ins, heaviest first, whose weight passes a complaint: more than `muldiv(total, 2, 3)`.
fn needed(voters: &[StandIn], total: u64) -> (usize, u64, u64) {
    let threshold = (total as u128 * 2 / 3) as u64;
    let mut weight = 0;
    for (n, v) in voters.iter().enumerate() {
        weight += v.weight;
        if weight > threshold {
            return (n + 1, weight, total);
        }
    }
    (voters.len(), weight, total)
}

/// Runs the elector's ticks until it releases `election`, moving the copy's clock to the election's
/// payout; the accused's payout then. The copy's param 34 is the stand-ins', a set the elector did not
/// elect, so an election whose set validates now retires on the first tick.
fn payout(sb: &mut Sandbox, election: u32, accused: &UInt256, addr: &UInt256) -> Result<Option<Payout>> {
    // a set that validates now retires at its planned end, which the copy's param 34 keeps
    let planned = sb.storage()?.active_id == election;
    if planned {
        let mut set = SliceData::load_cell(sb.param(34)?.context("no param 34")?)?;
        set.move_by(8 + 32)?;
        sb.now = sb.now.max(set.get_next_u32()?);
    }
    for _ in 0..TICKS {
        let st = sb.storage()?;
        let past = st.past.iter().find(|p| p.id == election).context("the election was paid out unseen")?;
        let stake = past.frozen.get(accused).map_or(0, |f| f.stake);
        let expected = if past.bonuses > 0 { stake + past.bonuses * stake / past.total_stake.max(1) } else { stake };
        if st.active_id != election {
            sb.now = sb.now.max(past.unfreeze_at);
        }
        let credited = st.credits.get(addr).copied().unwrap_or(0);
        let run = sb.run(&Input::Tick, false)?;
        ensure!(run.success, "the elector's tick fails on the copy (exit {})", run.exit);
        let now = sb.storage()?;
        if !now.past.iter().any(|p| p.id == election) {
            let credited = now.credits.get(addr).copied().unwrap_or(0) - credited;
            return Ok(Some(Payout { at: sb.now, planned, addr: addr.clone(), credited, expected }));
        }
    }
    Ok(None)
}

/// Whether the elector saves votes, found on a copy: a complaint against the largest stake of the newest
/// election, then two votes of one key. `None` when the elector holds no stake to complain about.
pub fn saves_votes(view: &View) -> Result<Option<bool>> {
    let sb = copy(view, None)?;
    let st = sb.storage()?;
    let Some(past) = st.past.iter().max_by_key(|p| p.id) else { return Ok(None) };
    let Some((accused, frozen)) = past.frozen.iter().max_by_key(|(_, f)| f.stake) else { return Ok(None) };
    let outcome = play(sb, plan(past.id, accused.clone(), frozen.stake, 0)?, false)?;
    Ok(outcome.saves_votes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elector_check::states::{State, States, Weights};

    fn fixture(name: &str) -> Cell {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        ever_block::read_single_root_boc(std::fs::read(path).unwrap()).unwrap()
    }

    /// The suite's state in which its set validates, made on `code` under the template network's params:
    /// 40 validators, of whom the three heaviest hold 70% of the weight.
    fn active(code: Cell) -> (Sandbox, States) {
        let cfg = crate::emulate::tests::config_account();
        let params = crate::proposal::to_ever(cfg.params.root().as_ref().unwrap()).unwrap();
        let mut states = States::new(params, UInt256::from(cfg.address.address.0), code, Weights::Spread).unwrap();
        (states.get(State::SetActive).unwrap(), states)
    }

    /// A quarter of validator 5's stake, in the election whose set validates; and the stake.
    fn quarter(sb: &Sandbox, states: &States) -> (Plan, u128) {
        let st = sb.storage().unwrap();
        let accused = states.ctx.validators[5].public.clone();
        let stake = st.past.iter().find(|p| p.id == st.active_id).unwrap().frozen[&accused].stake;
        (plan(st.active_id, accused, 0, 1 << 30).unwrap(), stake)
    }

    /// The same complaint, filed on `sb` as the copy files it; its hash.
    fn file(sb: &mut Sandbox, plan: &Plan) -> UInt256 {
        let Plan::New { election, body, .. } = plan else { unreachable!() };
        let unfreeze_at = sb.storage().unwrap().past.iter().find(|p| p.id == *election).unwrap().unfreeze_at;
        let value = sb.complaint_price(body, unfreeze_at).unwrap();
        let run = sb.run(&Input::Message { src: Box::new(masterchain(&UInt256::from([0x55; 32])).unwrap()), value, body: body.clone(), bounced: false }, false).unwrap();
        assert_eq!(run.answer(), Some(FILED));
        sb.storage().unwrap().past.iter().find(|p| p.id == *election).unwrap().complaints[0].hash.clone()
    }

    #[test]
    fn a_complaint_plays_to_its_payout_on_the_bundled_elector() {
        let (sb, states) = active(fixture("elector-2dfaa64c.boc"));
        let (plan, stake) = quarter(&sb, &states);
        let mut filed = sb.clone();
        let hash = file(&mut filed, &plan);
        let o = play(sb, plan, true).unwrap();
        let (answer, sent) = o.filing.unwrap();
        let c = o.complaint.clone().unwrap();
        assert_eq!(answer, FILED);
        // the getter's amount: the price the elector keeps, and what it hands back
        assert_eq!(c.paid + RETURNED, sent);
        assert_eq!(o.saves_votes, Some(true));
        let (n, weight, total) = o.needed;
        assert!(n > 1 && weight * 3 > total * 2, "{n} validators, {weight} of {total}");
        let p = o.passed.as_ref().expect("it passes");
        assert_eq!(p.fine, c.fine_on(stake));
        assert_eq!(p.fine, stake / 4);
        assert_eq!(p.reward, c.reward(p.fine));
        assert_eq!(p.rest, p.fine - p.reward);
        let pay = p.payout.as_ref().expect("the copy reaches the payout");
        assert!(pay.planned);
        assert_eq!(pay.credited, pay.expected);
        // filed before, it plays the same from there: the reward goes to its own filer
        let again = play(filed, Plan::Filed(hash), true).unwrap();
        assert!(again.filing.is_none());
        let p2 = again.passed.expect("it passes");
        assert_eq!((p2.fine, p2.reward, p2.rest), (p.fine, p.reward, p.rest));
    }

    #[test]
    fn mainnet_s_elector_does_not_save_votes() {
        let (sb, states) = active(fixture("elector-3f9e354f.boc"));
        let (plan, _) = quarter(&sb, &states);
        let o = play(sb, plan, true).unwrap();
        assert_eq!(o.filing.map(|(answer, _)| answer), Some(FILED));
        assert_eq!(o.saves_votes, Some(false));
        assert!(o.passed.is_none());
        assert!(o.stopped.unwrap().starts_with("the elector does not save votes"));
    }

    #[test]
    fn stand_ins_keep_each_index_and_weight() {
        let (sb, _) = active(fixture("elector-2dfaa64c.boc"));
        let real = sb.param(34).unwrap().unwrap();
        let (set, voters, total) = stand_ins(&real).unwrap();
        assert_eq!(voters.len(), 40);
        assert_ne!(set.repr_hash(), real.repr_hash());
        // the same header, and the same bits after each key
        let (mut a, mut b) = (SliceData::load_cell(real).unwrap(), SliceData::load_cell(set).unwrap());
        assert_eq!(a.get_next_bits(8 + 32 + 32 + 16 + 16 + 64).unwrap(), b.get_next_bits(8 + 32 + 32 + 16 + 16 + 64).unwrap());
        let (real, standin) = (dict(16, &mut a).unwrap(), dict(16, &mut b).unwrap());
        for v in &voters {
            let key = SliceData::load_builder(v.idx.write_to_new_cell().unwrap()).unwrap();
            let (mut r, mut s) = (real.get(key.clone()).unwrap().unwrap(), standin.get(key).unwrap().unwrap());
            assert_eq!(r.get_next_bits(40).unwrap(), s.get_next_bits(40).unwrap());
            assert_eq!(s.get_next_bits(256).unwrap(), v.key.verifying_key().to_bytes().to_vec());
            r.move_by(256).unwrap();
            assert_eq!(r, s, "the weight and the ADNL address of #{}", v.idx);
        }
        assert!(voters.windows(2).all(|w| w[0].weight >= w[1].weight));
        assert_eq!(voters.iter().map(|v| v.weight).sum::<u64>(), total);
    }
}
