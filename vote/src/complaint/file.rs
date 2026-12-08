//! Filing a complaint: the accused's blocks counted over the interval, the evidence built from that count,
//! a dry run on a copy of the elector, the question, and the payment from the payer evernode names.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail, ensure};
use ever_block::{Cell, UInt256};

use super::count::{self, Count, Round};
use super::rule::Verdict;
use super::simulate::{self, Plan};
use super::{View, asked, data, find_key, parse_share, parse_tokens, percent, tokens};
use crate::campaign::hold_lock;
use crate::elector::sandbox::Sandbox;
use crate::elector::storage::{self, Complaint};
use crate::elector::{answers, messages};
use crate::node::Net;
use crate::timeline::{parse_utc, utc};
use crate::wallet::{Transfer, Wallet};

/// The elector's answer to a complaint it registers.
const FILED: u32 = 0xf2676350;

/// `complaint file`'s flags.
pub struct Filing {
    pub validator: String,
    pub from: String,
    pub to: String,
    pub fine: Option<String>,
    pub fine_share: Option<String>,
    pub yes: bool,
    pub dry_run: bool,
    pub lock: Option<PathBuf>,
}

/// A complaint ready to send: its message body, what to send, and the complaint as the elector keeps it.
pub struct Prepared {
    pub body: Cell,
    pub send: u128,
    pub complaint: Complaint,
}

/// The complaint against `key` built from `count`, filed on the copy `sb` by `filer`: a refusal of the
/// elector, or an elector that does not save votes, stops it here. TON's lite-client writes severity 2 for a
/// severe case and 1 for any other; the elector keeps it and reads it nowhere.
pub fn prepare(sb: Sandbox, election: u32, key: &UInt256, count: &Count, fine: u128, fine_part: u32, filer: &UInt256) -> Result<Prepared> {
    let severity = if count.verdict() == Some(Verdict::Severe) { 2 } else { 1 };
    let body = messages::complaint(election, key, count.evidence.cell()?, fine, fine_part, severity)?;
    let outcome = simulate::play(sb, Plan::New { election, accused: key.clone(), body: body.clone(), filer: filer.clone() }, false)?;
    let (answer, send) = outcome.filing.context("the copy filed nothing")?;
    ensure!(answer == FILED, "the elector would refuse it: it {} (0x{answer:08x}); nothing sent", answers::words(Some(answer), None, false));
    ensure!(outcome.saves_votes != Some(false), "the elector does not save votes, so no complaint can pass on it; nothing sent");
    Ok(Prepared { body, send, complaint: outcome.complaint.context("the copy holds no complaint")? })
}

/// The wallet that files: the net description's payer, in the masterchain.
fn payer(net: &Net) -> Result<Wallet> {
    let source = net.payer.as_ref().context("nobody pays for the complaint: name the paying wallet (-n NAME or --pay-from FILE), or give --dry-run")?;
    let wallet = Wallet::open(source)?;
    ensure!(
        wallet.address.workchain == -1,
        "{}: not in the masterchain, and the elector takes complaints from nowhere else (a DePool validator's own wallet is in workchain 0)",
        wallet.name
    );
    Ok(wallet)
}

pub fn file(net: &Net, f: Filing) -> Result<()> {
    // the flags first: nothing is read before they are right
    let from = parse_utc(&f.from).map_err(|e| anyhow!("--from: {e}"))?;
    let to = parse_utc(&f.to).map_err(|e| anyhow!("--to: {e}"))?;
    ensure!(from < to, "--to must come after --from");
    ensure!(f.fine.is_some() || f.fine_share.is_some(), "a complaint asks for a fine: --fine TOKENS, --fine-share PERCENT, or both");
    let fine = f.fine.as_deref().map(parse_tokens).transpose()?.unwrap_or(0);
    let fine_part = f.fine_share.as_deref().map(parse_share).transpose()?.unwrap_or(0);
    let payer = if net.payer.is_some() || !f.dry_run { Some(payer(net)?) } else { None };
    let view = View::read(net)?;
    let chain = net.chain()?;
    let round = Round::of(Round::all(&view.cfg)?, from, to)?;
    let key = find_key(&round.set, &f.validator)?;
    let election = view
        .storage
        .past
        .iter()
        .find(|p| p.vset_hash.as_slice() == round.set.id().as_array())
        .with_context(|| format!("the elector no longer holds the stakes of the set of {}", utc(round.start)))?;
    let stake = election.frozen.get(&key).with_context(|| format!("validator {} has no stake frozen in election {}", key.to_hex_string(), election.id))?.stake;
    let count = count::count(chain, &round, &view.cfg.catchain()?, &key, from, to, None)?;
    // the dry run: the complaint filed on a copy by the payer, and two votes of one stand-in key
    let filer = payer.as_ref().map_or(UInt256::from(simulate::FILER), |p| UInt256::from(p.address.address.0));
    let Prepared { body, send, complaint: filed } = prepare(simulate::copy(&view, None)?, election.id, &key, &count, fine, fine_part, &filer)?;
    let at = round.position(&key)?;
    let fine_now = filed.fine_on(stake);
    let [mc, shard] = count.chains();
    let mut lines = vec![
        format!("Complaint against {}: #{} of {} in the set of {}, election {}.", key.to_hex_string(), round.set.list[at].idx, round.set.list.len(), utc(round.start), election.id),
        format!("Its blocks {}:", count.evidence.interval()),
        format!("  masterchain  {mc}"),
        format!("  shardchains  {shard}"),
        format!("Verdict: {}.", count.words()),
    ];
    let mut row = |label: &str, text: String| lines.push(format!("  {label:<12} {text}"));
    row("fine", format!("{}: {} tokens now, {} of its stake of {} tokens", asked(fine, fine_part), tokens(fine_now), percent(fine_now.min(u64::MAX as u128) as u64, stake.min(u64::MAX as u128) as u64), tokens(stake)));
    if fine_now == stake {
        row("WARNING", "the fine takes the whole stake".into());
    }
    let reward = filed.reward(fine_now);
    row("reward", format!("{} tokens, credited to the filer -1:{} once it passes", tokens(reward), filer.to_hex_string()));
    row("the rest", format!("{} tokens, which the elector keeps for later bonuses", tokens(fine_now - reward)));
    let from_whom = payer.as_ref().map_or("the payer".to_string(), |p| p.name.clone());
    row("send", format!("{} tokens from {from_whom}: the elector keeps the price, {} tokens, whatever the outcome, and hands the rest back", tokens(send), tokens(filed.paid)));
    lines.iter().for_each(|line| println!("{line}"));
    if f.dry_run {
        println!("Dry run: nothing sent.");
        return Ok(());
    }
    let payer = payer.expect("a payer unless --dry-run");
    let balance = chain.balance(&payer.address)?;
    ensure!(
        balance >= send + crate::EVER,
        "{} holds {} tokens; filing takes {} tokens and 1 token for fees: {} tokens are missing; nothing sent",
        payer.name,
        tokens(balance),
        tokens(send),
        tokens(send + crate::EVER - balance)
    );
    if !f.yes && !crate::confirm(&format!("Send {} tokens from {} to file the complaint?", tokens(send), payer.name))? {
        bail!("nothing sent: the filing was declined");
    }
    // after the answer, so a question left open holds no election run up, and before the payment
    if let Some(path) = &f.lock {
        hold_lock(path)?;
    }
    let elector = view.cfg.elector_address()?;
    match payer.transfer(chain, &view.cfg, &elector, send, crate::proposal::from_ever(&body)?)? {
        Transfer::Sent(message) => {
            let tx = chain.follow(&message)?;
            let answer = tx.sent_to(&payer.address).and_then(|m| m.op);
            ensure!(answer == Some(FILED), "the elector refused it in transaction {}: it {}; it sends the value back", tx.hash, answers::words(answer, None, false));
            let after = storage::read(&crate::proposal::to_ever(&data(&chain.account_after(&elector, tx.lt)?)?)?)?;
            let hash = after
                .past
                .iter()
                .filter(|p| p.id == election.id)
                .flat_map(|p| &p.complaints)
                .find(|c| c.accused == key && c.created_at == tx.now && c.reward_addr == filer)
                .map(|c| c.hash.to_hex_string())
                .context("the elector accepted the complaint, but its storage holds no such complaint")?;
            println!("Filed in transaction {}: complaint {hash}.", tx.hash);
            println!("evernode complaint show {} shows its votes and recounts its evidence.", &hash[..12]);
        }
        Transfer::Pending { id, received, required } => {
            println!("The Safe's transaction {id:x} holds {received} of the {required} confirmations it needs: the complaint goes once the other custodians confirm it.")
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complaint::count::{Evidence, Pin};
    use crate::complaint::rule::Judged;
    use crate::elector::sandbox::{Input, masterchain};
    use crate::elector_check::states::{State, States, Weights};

    fn fixture(name: &str) -> Cell {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        ever_block::read_single_root_boc(std::fs::read(path).unwrap()).unwrap()
    }

    /// The suite's state in which its set validates, on `code`, with validator 5's key, its election and stake.
    fn active(code: &str) -> (Sandbox, UInt256, u32, u128) {
        let cfg = crate::emulate::tests::config_account();
        let params = crate::proposal::to_ever(cfg.params.root().as_ref().unwrap()).unwrap();
        let mut states = States::new(params, UInt256::from(cfg.address.address.0), fixture(code), Weights::Spread).unwrap();
        let sb = states.get(State::SetActive).unwrap();
        let st = sb.storage().unwrap();
        let key = states.ctx.validators[5].public.clone();
        let stake = st.past.iter().find(|p| p.id == st.active_id).unwrap().frozen[&key].stake;
        (sb, key, st.active_id, stake)
    }

    /// A count in which the validator made no masterchain block: a severe case.
    fn idle() -> Count {
        let evidence = Evidence {
            from: 1_796_709_600,
            to: 1_796_713_200,
            first: Pin { seqno: 64_378_224, hash: UInt256::from([1; 32]) },
            last: Pin { seqno: 64_379_353, hash: UInt256::from([2; 32]) },
            mc_made: 0,
            mc_total: 1_130,
            shard_made: 0,
            shard_total: 1_139,
        };
        let judged = Judged { mc_expected: 28.25, shard_expected: 28.5, by_masterchain: true, chance: 1e-11, verdict: Verdict::Severe };
        Count { evidence, pace: (0.3, 0.3), judged }
    }

    #[test]
    fn an_accepted_complaint_decodes_back_to_what_was_given() {
        let (sb, key, election, stake) = active("elector-2dfaa64c.boc");
        let filer = UInt256::from([0x42; 32]);
        let ready = prepare(sb, election, &key, &idle(), 101 * crate::EVER, 1 << 30, &filer).unwrap();
        let c = &ready.complaint;
        assert_eq!((c.accused.clone(), c.reward_addr.clone(), c.fine, c.fine_part), (key, filer, 101 * crate::EVER, 1 << 30));
        assert_eq!(Evidence::read(&c.description), Some(idle().evidence));
        assert_eq!(c.paid + simulate::RETURNED, ready.send);
        assert_eq!(c.fine_on(stake), 101 * crate::EVER + stake / 4);
        // the severity, which the reader skips, as TON's lite-client writes it for a severe case
        let mut body = ever_block::SliceData::load_cell(ready.body).unwrap();
        body.move_by(32 + 64 + 32 + 8 + 256 + 32).unwrap();
        assert_eq!(body.get_next_byte().unwrap(), 2);
    }

    #[test]
    fn the_elector_s_refusals_stop_it_before_anything_is_sent() {
        let (sb, key, election, stake) = active("elector-2dfaa64c.boc");
        let filer = UInt256::from([0x42; 32]);
        let refused = |sb: Sandbox, fine: u128| format!("{:#}", prepare(sb, election, &key, &idle(), fine, 0, &filer).err().expect("refused"));
        assert!(refused(sb.clone(), stake + 1).contains("the fine above the stake"));
        assert!(refused(sb.clone(), crate::EVER).contains("the fine not above the price"));
        // the same complaint, from the same filer at the same time, is the same cell
        let mut filed = sb.clone();
        let ready = prepare(sb, election, &key, &idle(), 10_000 * crate::EVER, 0, &filer).unwrap();
        filed.run(&Input::Message { src: Box::new(masterchain(&filer).unwrap()), value: ready.send, body: ready.body, bounced: false }, false).unwrap();
        assert!(refused(filed, 10_000 * crate::EVER).contains("already filed"));
    }

    #[test]
    fn on_mainnet_s_elector_it_is_refused_before_anything_is_sent() {
        let (sb, key, election, _) = active("elector-3f9e354f.boc");
        let error = prepare(sb, election, &key, &idle(), 10_000 * crate::EVER, 0, &UInt256::from([0x42; 32])).err().expect("refused");
        assert!(format!("{error:#}").starts_with("the elector does not save votes"), "{error:#}");
    }

    /// Each flag is checked before anything is read: this net names no endpoint and no payer.
    #[test]
    fn wrong_flags_are_refused_naming_the_flag() {
        let net: Net = serde_json::from_str("{}").unwrap();
        let filing = |from: &str, to: &str, fine: Option<&str>, share: Option<&str>| Filing {
            validator: "3f9a1b2c".into(),
            from: from.into(),
            to: to.into(),
            fine: fine.map(Into::into),
            fine_share: share.map(Into::into),
            yes: false,
            dry_run: true,
            lock: None,
        };
        let (from, to) = ("2026-12-08T06:00Z", "2026-12-08T07:00Z");
        for (f, expected) in [
            (filing(from, to, None, None), "a complaint asks for a fine"),
            (filing(from, to, None, Some("150")), "--fine-share: a share above 0 and at most 100 percent"),
            (filing(from, to, Some("ten"), None), "--fine: \"ten\" is not an amount of tokens"),
            (filing("2026-12-08T06:00", to, Some("101"), None), "--from: \"2026-12-08T06:00\" is not a time in UTC"),
            (filing(to, from, Some("101"), None), "--to must come after --from"),
        ] {
            let error = format!("{:#}", file(&net, f).expect_err("refused"));
            assert!(error.starts_with(expected), "{error}");
        }
    }
}
