//! Helpers of the governance unit tests: the canister installed in this test's thread, a
//! governance over the test doubles called by SNS governance, the answers of an honest
//! ledger, the event log, and futures run step by step.
//!
//! The canister state and the heap are thread locals, and every test runs in its own thread,
//! so each test starts from an empty canister.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use candid::{Nat, Principal};
use futures::executor::LocalPool;
use futures::task::LocalSpawnExt;
use ic_cdk::call::RejectCode;
use ic_stable_structures::DefaultMemoryImpl;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account as IcrcAccount;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::Args;
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::governance::LedgerFacts;
use swapic_dex_core::journal::ErrorText;
use swapic_dex_core::store::{Changes, Overlay, Snapshot, Store};
use swapic_dex_core::types::{Account, EventId, TokenId, TokenInfo};

use super::Governance;
use crate::ledger::{CanisterInfoResult, LedgerOutcome, StandardRecord};
use crate::lifecycle::install;
use crate::state::{mutate_state, read_state, StableStore};
use crate::testing::{add_token, init_args, ledger, user, TestEnv, TestLedger, GOVERNANCE};

pub type TestGovernance = Governance<TestEnv, TestLedger>;

/// Governance over a fresh install in this test's thread, called by SNS governance.
pub fn setup() -> (TestGovernance, TestEnv, TestLedger) {
    let env = TestEnv::new();
    let test = TestLedger::new();
    mutate_state(|state| install(state, &env, Args::Init(init_args()))).unwrap();
    env.set_caller(GOVERNANCE);
    (Governance::new(env.clone(), test.clone()), env, test)
}

/// Approves `ledger(byte)` straight in the state: "TKN", 8 decimals, fee 10.
pub fn approve(env: &TestEnv, byte: u8) -> TokenId {
    mutate_state(|state| add_token(state, env, ledger(byte)))
}

/// Commits `changes` with `kind` straight to the state.
pub fn commit_direct(env: &TestEnv, kind: EventKind, changes: Changes) {
    mutate_state(|state| state.commit(env, kind, changes)).unwrap();
}

/// Writes `change` into the stored books under `kind`, as another flow would.
pub fn change_books(
    env: &TestEnv,
    kind: EventKind,
    change: impl FnOnce(&mut Overlay<'_, StableStore<DefaultMemoryImpl>>),
) {
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        change(&mut overlay);
        overlay.into_changes()
    });
    commit_direct(env, kind, changes);
}

pub fn token_row(token: TokenId) -> TokenInfo {
    read_state(|state| state.store.token(token)).unwrap()
}

pub fn protocol_fees(token: TokenId) -> u128 {
    read_state(|state| state.store.protocol_fees(token))
}

pub fn log_len() -> u64 {
    read_state(|state| state.log.len())
}

fn event(id: u64) -> events::Event {
    read_state(|state| events::decode(&state.log.get(EventId(id)).unwrap()).unwrap())
}

/// The kinds of the events from `start` on.
pub fn events_since(start: u64) -> Vec<EventKind> {
    (start..log_len()).map(|id| event(id).kind).collect()
}

/// The whole stored state of the books as snapshot bytes.
pub fn dump() -> Vec<u8> {
    read_state(|state| Snapshot::of(&state.store).encode())
}

/// The event log rebuilds exactly the stored books.
pub fn assert_log_rebuilds() {
    let log: Vec<events::Event> = (0..log_len()).map(event).collect();
    let rebuilt = swapic_dex_core::replay::rebuild(log).unwrap();
    assert_eq!(Snapshot::of(&rebuilt).encode(), dump());
}

/// Runs a future whose ledger replies are all queued.
pub fn run<T>(future: impl Future<Output = T>) -> T {
    futures::executor::block_on(future)
}

/// A future started on a pool of its own and run until it waits for a held ledger reply.
pub struct Running<T> {
    pool: LocalPool,
    out: Rc<RefCell<Option<T>>>,
}

pub fn start<T: 'static>(future: impl Future<Output = T> + 'static) -> Running<T> {
    let mut pool = LocalPool::new();
    let out = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&out);
    pool.spawner()
        .spawn_local(async move {
            let value = future.await;
            *slot.borrow_mut() = Some(value);
        })
        .unwrap();
    pool.run_until_stalled();
    Running { pool, out }
}

impl<T> Running<T> {
    /// Runs the future on until it finishes or waits again; its output once it finished.
    pub fn poll(&mut self) -> Option<T> {
        self.pool.run_until_stalled();
        self.out.borrow_mut().take()
    }
}

/// An answer lost when the bounded wait ended.
pub fn lost<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::Unknown {
        reject_code: RejectCode::SysUnknown as u32,
        message: ErrorText::new("Call deadline has expired."),
    }
}

/// The metadata of a ledger of `symbol` with `decimals`, as DFINITY's ledger lists it.
pub fn metadata(symbol: &str, decimals: u64) -> Vec<(String, MetadataValue)> {
    vec![
        ("icrc1:name".to_owned(), MetadataValue::from(symbol)),
        ("icrc1:symbol".to_owned(), MetadataValue::from(symbol)),
        ("icrc1:decimals".to_owned(), MetadataValue::from(decimals)),
        ("icrc1:fee".to_owned(), MetadataValue::from(Nat::from(1u8))),
    ]
}

pub fn standards(names: &[&str]) -> Vec<StandardRecord> {
    names
        .iter()
        .map(|name| StandardRecord {
            name: (*name).to_owned(),
            url: "https://github.com/dfinity/ICRC-1".to_owned(),
        })
        .collect()
}

/// The module hash of every honest test ledger.
pub const MODULE_HASH: [u8; 32] = [0xAB; 32];

/// The controllers of every honest test ledger.
pub fn controllers() -> Vec<Principal> {
    vec![user(0xC1), user(0xC2)]
}

/// The management canister's answer for a ledger: `controllers()` and `module_hash`.
pub fn canister_info(module_hash: Option<Vec<u8>>) -> CanisterInfoResult {
    CanisterInfoResult {
        total_num_changes: 3,
        recent_changes: Vec::new(),
        module_hash,
        controllers: controllers(),
    }
}

/// The minting account every honest test ledger answers.
pub fn minter() -> Account {
    Account::new(user(0xEE), Some([7; 32]))
}

/// Queues an honest ledger's answers to every read of one approval: `symbol`, `decimals` and
/// `fee`, ICRC-1 to ICRC-3, the minter, `controllers()`, `MODULE_HASH`, and a refused ICRC-2
/// check.
pub fn honest(test: &TestLedger, symbol: &str, decimals: u8, fee: u128) {
    listing(test, symbol, decimals, fee, &["ICRC-1", "ICRC-2", "ICRC-3"]);
}

/// Queues the answers of `honest`, but with the standard names `names`.
pub fn listing(test: &TestLedger, symbol: &str, decimals: u8, fee: u128, names: &[&str]) {
    let info = canister_info(Some(MODULE_HASH.to_vec()));
    answers(test, (symbol, decimals, fee), names, info);
}

/// Queues the answers of `honest`, but for `symbol`, `decimals` and `fee`, with the standard
/// names `names` and the management canister's answer `info`.
pub fn answers(
    test: &TestLedger,
    (symbol, decimals, fee): (&str, u8, u128),
    names: &[&str],
    info: CanisterInfoResult,
) {
    test.reply_metadata(LedgerOutcome::Ok(metadata(symbol, u64::from(decimals))));
    test.reply_fee(LedgerOutcome::Ok(Nat::from(fee)));
    test.reply_minting_account(LedgerOutcome::Ok(Some(IcrcAccount {
        owner: minter().owner,
        subaccount: minter().wire_subaccount(),
    })));
    test.reply_supported_standards(LedgerOutcome::Ok(standards(names)));
    test.reply_canister_info(LedgerOutcome::Ok(info));
    test.reply_transfer_from(LedgerOutcome::LedgerError(
        TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        },
    ));
}

/// What `honest` makes a ledger answer.
pub fn honest_facts(symbol: &str, decimals: u8, fee: u128) -> LedgerFacts {
    LedgerFacts {
        symbol: symbol.to_owned(),
        decimals,
        fee,
        minting_account: Some(minter()),
        standards: ["ICRC-1", "ICRC-2", "ICRC-3"].map(str::to_owned).to_vec(),
        controllers: controllers(),
        module_hash: Some(MODULE_HASH),
    }
}

/// A principal no test uses for anything else.
pub fn stranger() -> Principal {
    user(0x77)
}
