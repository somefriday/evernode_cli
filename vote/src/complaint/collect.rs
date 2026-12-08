//! Collecting what the elector owes the filing wallet. A passed complaint credits the filer's reward to its
//! account in the elector, and `recover_stake` from that account pays the credit out.

use std::path::PathBuf;

use anyhow::{Result, bail, ensure};
use ever_block::{AccountId, MsgAddressInt, UInt256};
use tycho_types::models::StdAddr;

use super::file::payer;
use super::{View, simulate, tokens};
use crate::campaign::hold_lock;
use crate::elector::sandbox::{Input, Sandbox};
use crate::elector::{answers, messages};
use crate::node::Net;
use crate::wallet::Transfer;

/// The elector's answer that carries a credit out.
const PAID: u32 = 0xf96f7324;
/// What `recover_stake` carries: the elector sends it back with the credit, less any fees.
const VALUE: u128 = crate::EVER;

/// `complaint collect`'s flags.
pub struct Collecting {
    pub yes: bool,
    pub dry_run: bool,
    pub lock: Option<PathBuf>,
}

fn recover_stake() -> Result<ever_block::Cell> {
    messages::query(messages::RECOVER_STAKE, crate::now())
}

/// `recover_stake` from `wallet` on the copy `sb`: the elector's answer, and what it sends back.
pub fn try_collect(sb: &mut Sandbox, wallet: &StdAddr) -> Result<(Option<u32>, u128)> {
    let src = MsgAddressInt::with_standart(None, wallet.workchain, AccountId::from(UInt256::from(wallet.address.0)))?;
    let run = sb.run(&Input::Message { src: Box::new(src), value: VALUE, body: recover_stake()?, bounced: false }, false)?;
    ensure!(run.success, "recover_stake fails on a copy of the elector (exit {})", run.exit);
    Ok((run.answer(), run.sent.first().map_or(0, |m| m.value)))
}

pub fn collect(net: &Net, c: Collecting) -> Result<()> {
    let wallet = payer(net, "nobody collects: name the wallet the elector owes (-n NAME or --pay-from FILE)")?;
    let view = View::read(net)?;
    let owed = view.storage.credits.get(&UInt256::from(wallet.address.address.0)).copied().unwrap_or(0);
    if owed == 0 {
        println!("The elector owes {} nothing: nothing is owed.", wallet.name);
        return Ok(());
    }
    println!("The elector owes {} {} tokens: the rewards of its complaints that passed, and any stake the elector returned to it.", wallet.name, tokens(owed));
    let (answer, back) = try_collect(&mut simulate::copy(&view, None)?, &wallet.address)?;
    ensure!(answer == Some(PAID), "the elector would not pay it: it {}; nothing sent", answers::words(answer, None, false));
    println!("recover_stake carries 1 token, which comes back with the credit: {} tokens in all.", tokens(back));
    if c.dry_run {
        println!("Dry run: nothing sent.");
        return Ok(());
    }
    let chain = net.chain()?;
    let balance = chain.balance(&wallet.address)?;
    ensure!(balance >= VALUE + crate::EVER, "{} holds {} tokens; recover_stake needs 2: 1 carried and 1 for fees; nothing sent", wallet.name, tokens(balance));
    if !c.yes && !crate::confirm(&format!("Send recover_stake from {}?", wallet.name))? {
        bail!("nothing sent: the collection was declined");
    }
    // after the answer, so a question left open holds no election run up, and before the request
    if let Some(path) = &c.lock {
        hold_lock(path)?;
    }
    let elector = view.cfg.elector_address()?;
    match wallet.transfer(chain, &view.cfg, &elector, VALUE, crate::proposal::from_ever(&recover_stake()?)?)? {
        Transfer::Sent(message) => {
            let tx = chain.follow(&message)?;
            let answer = tx.sent_to(&wallet.address);
            match answer.and_then(|m| m.op) {
                Some(PAID) => println!("The elector sent {} tokens to {} in transaction {}.", tokens(answer.map_or(0, |m| m.value)), wallet.name, tx.hash),
                other => bail!("the elector {} in transaction {}", answers::words(other, None, false), tx.hash),
            }
        }
        Transfer::Pending { id, received, required } => {
            println!("The Safe's transaction {id:x} holds {received} of the {required} confirmations it needs: recover_stake goes once the other custodians confirm it.")
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complaint::fixtures::{FILER, filed, keyring_net, scratch};
    use crate::complaint::vote::{sign, try_votes};
    use std::collections::HashMap;
    use tycho_types::prelude::HashBytes;

    #[test]
    fn the_reward_is_paid_once_and_then_nothing_is_owed() {
        let (mut sb, vset, election, chash) = filed("elector-2dfaa64c.boc");
        let dir = scratch("collect");
        let net = keyring_net(&dir, 0..40);
        let keys = crate::campaign::held_keys(&net, &vset, &mut HashMap::new());
        let signed = sign(&net, &keys.ours, &vset.id(), election, &chash).unwrap();
        let statuses = try_votes(&mut sb, &StdAddr::new(-1, HashBytes([0x33; 32])), &signed).unwrap();
        assert!(statuses.contains(&2), "the votes pass it: {statuses:?}");
        let filer = StdAddr::new(-1, HashBytes(FILER));
        let reward = sb.storage().unwrap().credits[&UInt256::from(FILER)];
        assert!(reward > 0);
        let (answer, back) = try_collect(&mut sb, &filer).unwrap();
        assert_eq!(answer, Some(PAID));
        // the credit, and what the request carried, less any fees
        assert!(back > reward && back <= reward + VALUE, "{back} for a reward of {reward}");
        assert!(!sb.storage().unwrap().credits.contains_key(&UInt256::from(FILER)));
        let (answer, _) = try_collect(&mut sb, &filer).unwrap();
        assert_eq!(answers::words(answer, None, false), "refuses it");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
