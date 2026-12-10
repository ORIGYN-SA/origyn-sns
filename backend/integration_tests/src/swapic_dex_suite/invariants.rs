//! The checks every swapic_dex test ends with, on the installed DEX:
//! - the whole event log, downloaded with `get_event_bytes`, is one hash chain from the first
//!   event to the tip hash, and the IC certificate of the reply, signed for this PocketIC
//!   instance, holds that tip hash as the DEX's certified data;
//! - re-running every engine event of the log with this code gives what the log recorded;
//! - the state rebuilt from the events is the canister's state (`debug_state_dump`), row for row;
//! - that state keeps every invariant of `swapic_dex_core::invariants`;
//! - every approved token is solvent: see `check_solvency`.

use std::time::Duration;

use candid::Principal;
use ic_agent::hash_tree::LookupResult;
use ic_agent::Certificate;
use ic_cbor::CertificateToCbor;
use ic_certificate_verification::VerifyCertificate;
use icrc_ledger_types::icrc1::account::Account;
use swapic_dex_core::events::{self, GENESIS_PARENT};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{TransferKind, TransferRecord};
use swapic_dex_core::replay;
use swapic_dex_core::store::Snapshot;
use swapic_dex_core::types::TokenId;

use crate::client::icrc1_icrc2_token::icrc1_balance_of;
use crate::client::pocket::execute_query;
use crate::swapic_dex_suite::setup::custody::DebugCustody;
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

    let events: Vec<events::Event> = log
        .blocks
        .iter()
        .map(|bytes| events::decode(bytes).expect("a stored event does not decode"))
        .collect();
    let rerun = replay::rerun(&events).expect("the events do not re-run");
    assert_eq!(rerun.divergences, vec![], "a re-run differs from the log");
    let rebuilt = replay::rebuild(events).expect("the events do not rebuild a state");
    let state = Snapshot::decode(&env.state_dump()).expect("the state dump does not decode");
    let diff = replay::diff(&rebuilt, &state);
    assert!(
        diff.is_empty(),
        "the state differs from the one the events build: {diff:?}"
    );
    assert_eq!(invariants::check(&state), vec![]);
    check_solvency(env, &state);
}

/// One token's tokens, in raw units: what the DEX holds on the ledger and what its books and
/// open transfers say it should hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solvency {
    pub ledger: Principal,
    /// The DEX's balance on the ledger.
    pub held: u128,
    /// DEX balances, pool reserves and protocol fees.
    pub books: u128,
    /// `amount + fee` of the open withdrawals: debited from the books, maybe not sent yet.
    pub withdrawing: u128,
    /// The amounts of the open deposits, saved or waiting: maybe received, not credited yet.
    pub depositing: u128,
    /// Whether any transfer of the token is open.
    pub open: bool,
}

/// Every approved token is solvent: with no transfer open, the DEX holds exactly what its
/// books say (`held = books`); with transfers open, `books <= held <= books + withdrawing +
/// depositing`. Tokens in `DexEnv::unchecked` are skipped.
pub fn check_solvency(env: &DexEnv, state: &Snapshot) {
    let unchecked = env.unchecked.borrow().clone();
    for token in solvency(env, state) {
        if unchecked.contains(&token.ledger) {
            continue;
        }
        if token.open {
            assert!(
                token.books <= token.held
                    && token.held <= token.books + token.withdrawing + token.depositing,
                "a token is not solvent: {token:?}"
            );
        } else {
            assert_eq!(token.held, token.books, "a token is not solvent: {token:?}");
        }
    }
}

/// The solvency numbers of every approved token.
pub fn solvency(env: &DexEnv, state: &Snapshot) -> Vec<Solvency> {
    let custody: DebugCustody = execute_query(
        &env.pic.borrow(),
        Principal::anonymous(),
        env.dex,
        "debug_custody",
        &(),
    );
    state
        .tokens
        .iter()
        .map(|(id, info)| {
            let records: Vec<&TransferRecord> = state
                .transfers
                .iter()
                .map(|(_, record)| record)
                .filter(|record| record.token == *id)
                .collect();
            let waiting: Vec<u128> = custody
                .waiting
                .iter()
                .filter(|entry| entry.token == info.ledger)
                .map(|entry| u128::try_from(entry.amount.0.clone()).unwrap())
                .collect();
            Solvency {
                ledger: info.ledger,
                held: held(env, info.ledger),
                books: books(state, *id),
                withdrawing: records
                    .iter()
                    .filter(|record| matches!(record.kind, TransferKind::Withdrawal { .. }))
                    .map(|record| record.amount + record.fee.unwrap_or(0))
                    .sum(),
                depositing: records
                    .iter()
                    .filter(|record| matches!(record.kind, TransferKind::Deposit { .. }))
                    .map(|record| record.amount)
                    .sum::<u128>()
                    + waiting.iter().sum::<u128>(),
                open: !records.is_empty() || !waiting.is_empty(),
            }
        })
        .collect()
}

/// The DEX's balance on `ledger`.
fn held(env: &DexEnv, ledger: Principal) -> u128 {
    let dex = Account {
        owner: env.dex,
        subaccount: None,
    };
    let balance = icrc1_balance_of(&env.pic.borrow(), Principal::anonymous(), ledger, &dex);
    u128::try_from(balance.0).expect("the DEX's balance fits 128 bits")
}

/// DEX balances, pool reserves and protocol fees of token `id`.
fn books(state: &Snapshot, id: TokenId) -> u128 {
    let balances: u128 = state
        .balances
        .iter()
        .filter(|(_, token, _)| *token == id)
        .map(|(_, _, amount)| amount)
        .sum();
    let reserves: u128 = state
        .pools
        .iter()
        .map(|(_, pool)| {
            let reserve0 = if pool.token0 == id { pool.reserve0 } else { 0 };
            let reserve1 = if pool.token1 == id { pool.reserve1 } else { 0 };
            reserve0 + reserve1
        })
        .sum();
    let fees: u128 = state
        .protocol_fees
        .iter()
        .filter(|(token, _)| *token == id)
        .map(|(_, amount)| amount)
        .sum();
    balances + reserves + fees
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
