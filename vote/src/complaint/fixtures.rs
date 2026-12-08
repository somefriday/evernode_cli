//! What the complaint tests share: the electors in `tests/fixtures`, the elector suite's state in which its set
//! validates, a complaint filed in it, and a key ring of the suite's validators.

use std::path::{Path, PathBuf};

use ever_block::{Cell, UInt256};
use tycho_types::prelude::HashBytes;

use super::count::{Evidence, Pin};
use crate::config::ValidatorSet;
use crate::elector::messages;
use crate::elector::sandbox::{Input, Sandbox, masterchain};
use crate::elector_check::states::{State, States, Weights, validators};
use crate::node::Net;

/// The filer of the complaint `filed` files: `-1:4242…`.
pub const FILER: [u8; 32] = [0x42; 32];

/// An elector code from `tests/fixtures`: `elector-2dfaa64c.boc` is the bundled one, `elector-3f9e354f.boc`
/// mainnet's.
pub fn code(name: &str) -> Cell {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    ever_block::read_single_root_boc(std::fs::read(path).unwrap()).unwrap()
}

/// The suite's state in which its set validates, made on the elector `name` under the template network's
/// params: 40 validators, weighted by their stakes.
pub fn active(name: &str) -> (Sandbox, States) {
    let cfg = crate::emulate::tests::config_account();
    let params = crate::proposal::to_ever(cfg.params.root().as_ref().unwrap()).unwrap();
    let mut states = States::new(params, UInt256::from(cfg.address.address.0), code(name), Weights::Spread).unwrap();
    (states.get(State::SetActive).unwrap(), states)
}

/// That state with a complaint of `FILER` against validator 5, for 10,000 tokens: the copy, its param 34, and
/// the complaint's election and hash.
pub fn filed(name: &str) -> (Sandbox, ValidatorSet, u32, UInt256) {
    let (mut sb, states) = active(name);
    let st = sb.storage().unwrap();
    let (election, unfreeze_at) = (st.active_id, st.past.iter().find(|p| p.id == st.active_id).unwrap().unfreeze_at);
    let pin = Pin { seqno: 1, hash: UInt256::default() };
    let evidence = Evidence { from: 0, to: 1, first: pin.clone(), last: pin, mc_made: 0, mc_total: 1, shard_made: 0, shard_total: 1 };
    let body = messages::complaint(election, &states.ctx.validators[5].public, evidence.cell().unwrap(), 10_000 * crate::EVER, 0, 1).unwrap();
    let value = sb.complaint_price(&body, unfreeze_at).unwrap();
    let run = sb.run(&Input::Message { src: Box::new(masterchain(&UInt256::from(FILER)).unwrap()), value, body, bounced: false }, false).unwrap();
    assert_eq!(run.answer(), Some(0xf2676350));
    let chash = sb.storage().unwrap().past.iter().find(|p| p.id == election).unwrap().complaints[0].hash.clone();
    let vset = ValidatorSet::parse(crate::proposal::from_ever(&sb.param(34).unwrap().unwrap()).unwrap()).unwrap();
    (sb, vset, election, chash)
}

/// A net with one node whose key ring, written in `dir`, holds the keys of the suite's validators `which`.
pub fn keyring_net(dir: &Path, which: impl Iterator<Item = usize>) -> Net {
    let b64 = base64::engine::general_purpose::STANDARD;
    let all = validators();
    let ring: serde_json::Map<String, serde_json::Value> = which
        .map(|i| {
            let public = HashBytes(*all[i].key.verifying_key().as_bytes());
            (base64::Engine::encode(&b64, crate::node::key_id(&public).as_slice()), serde_json::json!({ "pvt_key": base64::Engine::encode(&b64, all[i].key.to_bytes()) }))
        })
        .collect();
    let path = dir.join("config.json");
    std::fs::write(&path, serde_json::json!({ "validator_key_ring": ring }).to_string()).unwrap();
    serde_json::from_value(serde_json::json!({ "nodes": [{ "name": "validator01", "keyring": path }] })).unwrap()
}

/// A directory of its own for one test.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("evernode-vote-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
