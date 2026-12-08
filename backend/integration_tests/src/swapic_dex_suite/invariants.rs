//! The checks every swapic_dex test ends with, on the installed DEX:
//! - the whole event log, downloaded with `get_event_bytes`, is one hash chain from the first
//!   event to the tip hash, and the IC certificate of the reply, signed for this PocketIC
//!   instance, holds that tip hash as the DEX's certified data;
//! - the state rebuilt from the events is the canister's state (`debug_state_dump`), row for row;
//! - that state keeps every invariant of `swapic_dex_core::invariants`.

use std::time::Duration;

use ic_agent::hash_tree::LookupResult;
use ic_agent::Certificate;
use ic_cbor::CertificateToCbor;
use ic_certificate_verification::VerifyCertificate;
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
    assert_eq!(
        certified_data(env, &log.certificate),
        Ok(log.tip.to_vec()),
        "the certificate does not certify the tip hash"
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

/// How far the time of a query certificate may be from the PocketIC time.
const CERTIFICATE_TIME_OFFSET: Duration = Duration::from_secs(300);

/// The certified data of the DEX in `certificate`, the certificate of one of its query
/// replies: the value at `/canister/<dex>/certified_data`, once the certificate is known to be
/// signed for this PocketIC instance (its BLS signature, through the subnet's delegation from
/// the root key, with the DEX inside the subnet's canister ranges) and recent.
pub fn certified_data(env: &DexEnv, certificate: &[u8]) -> Result<Vec<u8>, String> {
    let certificate = Certificate::from_cbor(certificate).map_err(|error| error.to_string())?;
    let (root_key, now) = {
        let pic = env.pic.borrow();
        let root_key = pic.root_key().ok_or("PocketIC has no root key")?;
        (root_key, pic.get_time().as_nanos_since_unix_epoch())
    };
    certificate
        .verify(
            env.dex.as_slice(),
            &root_key,
            &u128::from(now),
            &CERTIFICATE_TIME_OFFSET.as_nanos(),
        )
        .map_err(|error| error.to_string())?;
    let path: [&[u8]; 3] = [b"canister", env.dex.as_slice(), b"certified_data"];
    match certificate.tree.lookup_path(path) {
        LookupResult::Found(data) => Ok(data.to_vec()),
        other => Err(format!("no certified data for the DEX: {other:?}")),
    }
}
