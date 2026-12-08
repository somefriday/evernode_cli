//! Voting for a complaint: after the voter's own count of its evidence, with the current validator keys of the
//! nodes evernode names, carried by a wallet as internal messages. The elector takes a vote no other way, and
//! from any workchain.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail, ensure};
use ever_block::{AccountId, Cell, MsgAddressInt, UInt256};
use sha2::{Digest, Sha256};
use tycho_types::models::StdAddr;
use tycho_types::prelude::HashBytes;

use super::rule::Estimate;
use super::{View, Votes, ask_recount, describe, percent, short, simulate};
use crate::campaign::{self, VOTE_VALUE, hold_lock};
use crate::elector::sandbox::{Input, Sandbox};
use crate::elector::{answers, messages};
use crate::node::Net;
use crate::wallet::{Transfer, Wallet};

/// The elector answers a vote with `VOTED + status`: 2 accepted, 1 registered, 0 voted already, below 0
/// refused.
const VOTED: u32 = 0xd6745240;

/// `complaint vote`'s flags.
pub struct Voting {
    pub hash: String,
    pub yes: bool,
    pub dry_run: bool,
    pub lock: Option<PathBuf>,
}

/// One validator's vote, signed: its index, the node that signed it, and the message body.
#[derive(Clone)]
pub struct Signed {
    pub idx: u16,
    pub node: String,
    pub body: Cell,
}

fn words(status: i32) -> String {
    answers::words(Some(VOTED.wrapping_add(status as u32)), None, false)
}

/// The wallet that carries the votes: the net description's relay.
fn carrier(net: &Net) -> Result<Wallet> {
    let source = net.relay.as_ref().context("no wallet carries the votes, and the elector takes them only as internal messages: name one (-n NAME's Safe, or --relay FILE)")?;
    Wallet::open(source)
}

/// The votes of `ours`, the current validator keys the listed nodes hold, for complaint `chash` of `election`
/// in the set `vset`: each signed by its node, offline from a key ring or by the node itself.
pub fn sign(net: &Net, ours: &[(usize, u16, HashBytes)], vset: &HashBytes, election: u32, chash: &UInt256) -> Result<Vec<Signed>> {
    ours.iter()
        .map(|(node, idx, key)| {
            let node = &net.nodes[*node];
            let signed = messages::vote_signed(messages::VOTE_TAG, *idx, election, chash)?;
            let signature = node.sign(key, signed.data())?;
            // the same query id at every try, so that a multisig carrier finds its own pending transaction
            let digest = Sha256::new().chain_update(chash.as_slice()).chain_update(vset.as_slice()).chain_update(idx.to_be_bytes()).finalize();
            let query = u64::from_be_bytes(digest[..8].try_into().expect("a sha256 has 8 bytes"));
            Ok(Signed { idx: *idx, node: node.name.clone(), body: messages::vote_body(query, &signature, &signed)? })
        })
        .collect()
}

/// The votes run one after another on the copy `sb`, sent by `carrier`: the status the elector answers each.
pub fn try_votes(sb: &mut Sandbox, carrier: &StdAddr, votes: &[Signed]) -> Result<Vec<i32>> {
    let src = MsgAddressInt::with_standart(None, carrier.workchain, AccountId::from(UInt256::from(carrier.address.0)))?;
    votes
        .iter()
        .map(|v| {
            let run = sb.run(&Input::Message { src: Box::new(src.clone()), value: VOTE_VALUE, body: v.body.clone(), bounced: false }, false)?;
            ensure!(run.success, "#{}'s vote fails on a copy of the elector (exit {})", v.idx, run.exit);
            Ok(run.answer().context("the elector does not answer a vote")?.wrapping_sub(VOTED) as i32)
        })
        .collect()
}

pub fn vote(net: &Net, v: Voting) -> Result<()> {
    let view = View::read(net)?;
    let chain = net.chain()?;
    let (election, c) = view.find(&v.hash)?;
    ask_recount(&view, c, v.yes)?;
    let (lines, recounted) = describe(&view, chain, election, c, None);
    lines.iter().for_each(|line| println!("{line}"));
    ensure!(!c.accepted(), "it was accepted already: the fine was taken; nothing sent");
    let count = recounted.map_err(|e| anyhow!("it cannot be recounted ({e:#}), and a voter that cannot recount does not vote; nothing sent"))?;
    ensure!(simulate::saves_votes(&view)? != Some(false), "the elector does not save votes, so no complaint can pass on it; nothing sent");
    let keys = campaign::held_keys(net, &view.current, &mut HashMap::new());
    keys.unreadable.iter().chain(&keys.unvotable).for_each(|line| println!("{line}"));
    keys.keyless.iter().for_each(|name| println!("{name}: holds no key of the current set"));
    ensure!(!keys.ours.is_empty(), "no key here is in the current set; nothing sent");
    let voted = match Votes::of(c, &view.current) {
        Votes::Counting { voters, .. } => voters,
        _ => vec![],
    };
    let (done, todo): (Vec<_>, Vec<_>) = keys.ours.into_iter().partition(|(_, idx, _)| voted.contains(idx));
    done.iter().for_each(|(node, idx, _)| println!("#{idx} ({}) has voted on it in this set already", net.nodes[*node].name));
    ensure!(!todo.is_empty(), "every key here has voted on it in this set already; nothing sent");
    let carrier = carrier(net)?;
    let signed = sign(net, &todo, &view.current.id(), election.id, &c.hash)?;
    // the dry run, on a copy of the elector as it is now
    let statuses = try_votes(&mut simulate::copy(&view, None)?, &carrier.address, &signed)?;
    let weight = |idx: u16| view.current.list.iter().find(|x| x.idx == idx).map_or(0, |x| x.weight);
    for (s, status) in signed.iter().zip(&statuses) {
        println!("#{} ({}), {} of the weight: the elector {}", s.idx, s.node, percent(weight(s.idx), view.current.total_weight), words(*status));
    }
    if let Some((s, status)) = signed.iter().zip(&statuses).find(|(_, status)| **status < 1) {
        bail!("the elector would refuse #{}'s vote: it {}; nothing sent", s.idx, words(*status));
    }
    println!("{}", if statuses.contains(&2) { "With these votes it passes, and the fine is taken." } else { "With these votes it still needs more." });
    if v.yes && !std::io::stdin().is_terminal() && !matches!(count.estimate(), Estimate::Severe | Estimate::Moderate) {
        bail!("without a terminal, --yes votes only when this voter's own estimate is moderate or severe, and it is none; nothing sent");
    }
    if v.dry_run {
        println!("Dry run: nothing sent.");
        return Ok(());
    }
    let question = format!("Vote for complaint {} with {} key(s), carried by {}?", short(&c.hash), signed.len(), carrier.name);
    if !v.yes && !crate::confirm(&question)? {
        bail!("nothing sent: the vote was declined");
    }
    // after the answer, so a question left open holds no election run up, and before the votes go
    if let Some(path) = &v.lock {
        hold_lock(path)?;
    }
    let elector = view.cfg.elector_address()?;
    for s in &signed {
        match carrier.transfer(chain, &view.cfg, &elector, VOTE_VALUE, crate::proposal::from_ever(&s.body)?)? {
            Transfer::Sent(message) => {
                let tx = chain.follow(&message)?;
                let answer = tx.sent_to(&carrier.address).and_then(|m| m.op);
                println!("#{} ({}): the elector {} in transaction {}", s.idx, s.node, answers::words(answer, None, false), tx.hash);
            }
            Transfer::Pending { id, received, required } => {
                println!("#{}: the relay's transaction {id:x} holds {received} of the {required} confirmations it needs; the vote goes once they are in", s.idx)
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complaint::fixtures::{filed, keyring_net, scratch};

    #[test]
    fn a_key_ring_s_votes_reach_acceptance_on_a_copy() {
        let (sb, vset, election, chash) = filed("elector-2dfaa64c.boc");
        let dir = scratch("ring");
        let net = keyring_net(&dir, 0..40);
        let keys = campaign::held_keys(&net, &vset, &mut HashMap::new());
        assert_eq!(keys.ours.len(), 40);
        // heaviest first, as a quorum of many nodes would come in
        let mut ours = keys.ours;
        ours.sort_by_key(|(_, idx, _)| std::cmp::Reverse(vset.list.iter().find(|v| v.idx == *idx).unwrap().weight));
        let signed = sign(&net, &ours, &vset.id(), election, &chash).unwrap();
        let carrier = StdAddr::new(0, HashBytes([0x33; 32]));
        let statuses = try_votes(&mut sb.clone(), &carrier, &signed).unwrap();
        // one vote passes it; the set's votes after it are registered, and take nothing more
        assert_eq!(statuses.iter().filter(|s| **s == 2).count(), 1, "{statuses:?}");
        assert!(statuses.iter().all(|s| *s == 1 || *s == 2), "{statuses:?}");
        // the same key's vote again is refused: voted already
        let again = try_votes(&mut sb.clone(), &carrier, &[signed[0].clone(), signed[0].clone()]).unwrap();
        assert_eq!(again, vec![1, 0]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_key_outside_the_current_set_signs_nothing() {
        let (_, vset, ..) = filed("elector-2dfaa64c.boc");
        let dir = scratch("stranger");
        let net = keyring_net(&dir, std::iter::empty());
        let keys = campaign::held_keys(&net, &vset, &mut HashMap::new());
        assert!(keys.ours.is_empty());
        assert_eq!(keys.keyless, vec!["validator01".to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn on_mainnet_s_elector_a_vote_is_registered_again_and_again() {
        let (sb, vset, election, chash) = filed("elector-3f9e354f.boc");
        let dir = scratch("mainnet");
        let net = keyring_net(&dir, 0..1);
        let keys = campaign::held_keys(&net, &vset, &mut HashMap::new());
        let signed = sign(&net, &keys.ours, &vset.id(), election, &chash).unwrap();
        let carrier = StdAddr::new(-1, HashBytes([0x33; 32]));
        assert_eq!(try_votes(&mut sb.clone(), &carrier, &[signed[0].clone(), signed[0].clone()]).unwrap(), vec![1, 1]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
