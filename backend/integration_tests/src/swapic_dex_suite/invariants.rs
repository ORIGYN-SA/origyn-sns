//! The checks every swapic_dex test ends with, on the installed DEX:
//! - the whole event log, downloaded with `get_event_bytes`, is one hash chain from the first
//!   event to the tip hash, and the IC certificate of the reply holds that tip hash;
//! - the state rebuilt from the events is the canister's state (`debug_state_dump`), row for row;
//! - that state keeps every invariant of `swapic_dex_core::invariants`.

use swapic_dex_core::events::{self, GENESIS_PARENT};
use swapic_dex_core::invariants;
use swapic_dex_core::replay;
use swapic_dex_core::store::Snapshot;

use crate::swapic_dex_suite::setup::DexEnv;

/// Every stored event, with the tip hash and the certificate the last page came with.
pub struct EventLog {
    pub blocks: Vec<Vec<u8>>,
    pub tip: [u8; 32],
    pub certificate: Vec<u8>,
}

pub fn check(env: &DexEnv) {
    let log = download_event_log(env);
    assert_eq!(
        env.config().event_count,
        log.blocks.len() as u64,
        "get_config counts another number of events than the log holds"
    );
    replay::verify_chain(&log.blocks, GENESIS_PARENT, log.tip)
        .expect("the event log is not one hash chain ending at the tip hash");
    assert!(
        certifies(&log.certificate, &log.tip),
        "the certificate does not hold the tip hash"
    );

    let events = log
        .blocks
        .iter()
        .map(|bytes| events::decode(bytes).expect("a stored event does not decode"));
    let rebuilt = replay::rebuild(events).expect("the events do not rebuild a state");
    let state = Snapshot::decode(&env.state_dump()).expect("the state dump does not decode");
    let diff = replay::diff(&rebuilt, &state);
    assert!(
        diff.is_empty(),
        "the state differs from the one the events build: {diff:?}"
    );
    assert_eq!(invariants::check(&state), vec![]);
}

/// Downloads every event, page by page.
pub fn download_event_log(env: &DexEnv) -> EventLog {
    let mut blocks = Vec::new();
    loop {
        let start = blocks.len() as u64;
        let page = env.event_bytes(start, u32::MAX);
        assert_eq!(page.start, start);
        let tip: [u8; 32] = page
            .tip_hash
            .as_slice()
            .try_into()
            .expect("the tip hash has 32 bytes");
        let certificate = page
            .certificate
            .expect("a query reply comes with a certificate");
        if page.blocks.is_empty() {
            assert_eq!(start, page.log_length, "a page stopped before the log ends");
            return EventLog {
                blocks,
                tip,
                certificate,
            };
        }
        blocks.extend(page.blocks);
    }
}

/// Whether `certificate` holds `hash` as a leaf of its hash tree, the CBOR `[3, h'<hash>']`.
/// The tree of a query certificate holds the canister's certified data and the time; the time
/// is not 32 bytes long, so a 32-byte leaf equal to the tip hash is the certified data.
pub fn certifies(certificate: &[u8], hash: &[u8; 32]) -> bool {
    let mut leaf = vec![0x82, 0x03, 0x58, 0x20];
    leaf.extend_from_slice(hash);
    certificate.windows(leaf.len()).any(|window| window == leaf)
}
