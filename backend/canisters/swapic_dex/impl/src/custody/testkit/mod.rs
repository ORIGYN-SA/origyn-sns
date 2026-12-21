//! Helpers of the custody unit tests: the canister state installed in this test's thread,
//! test tokens and balances, scripted ledger answers, and futures run step by step.
//!
//! The canister state, the waiting list and the heap are thread locals, and every test runs
//! in its own thread, so each test starts from an empty canister.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;

use candid::{Nat, Principal};
use futures::channel::oneshot;
use futures::executor::LocalPool;
use futures::task::LocalSpawnExt;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account as IcrcAccount;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_api_canister::deposit::DepositArgs;
use swapic_dex_api_canister::withdraw::WithdrawArgs;
use swapic_dex_api_canister::Args;
use swapic_dex_core::events::{self, EventKind, PauseBy, TokenPauseBy};
use swapic_dex_core::journal::{ErrorText, TransferRecord};
use swapic_dex_core::store::{Changes, Overlay, Snapshot, Store, StoreScan};
use swapic_dex_core::types::{
    Account, Config, EventId, LedgerKind, Limits, PauseState, TokenId, TokenInfo,
};

use super::{with_waiting, Custody, WaitingDeposit};
use crate::env::Env;
use crate::ledger::{CallTimeout, CanisterInfoResult, LedgerClient, LedgerOutcome, StandardRecord};
use crate::lifecycle::install;
use crate::state::{mutate_state, read_state};
use crate::testing::{init_args, ledger, token_info, user, TestEnv, TestLedger, DEX, GOVERNANCE};

pub type TestCustody = Custody<TestEnv, TestLedger>;

/// Custody over a fresh install in this test's thread, with its env and ledger.
pub fn setup() -> (TestCustody, TestEnv, TestLedger) {
    let env = TestEnv::new();
    let icrc = TestLedger::new();
    mutate_state(|state| install(state, &env, Args::Init(init_args()))).unwrap();
    (Custody::new(env.clone(), icrc.clone()), env, icrc)
}

/// Commits `changes` with `kind` straight to the state, past custody's counts.
fn commit_direct(env: &TestEnv, kind: EventKind, changes: Changes) {
    mutate_state(|state| state.commit(env, kind, changes)).unwrap();
}

/// Commits `changes` with `kind` as SNS governance, the only caller that may send it; the
/// env's caller is the same afterwards.
fn commit_as_governance(env: &TestEnv, kind: EventKind, changes: Changes) {
    let caller = env.caller();
    env.set_caller(GOVERNANCE);
    commit_direct(env, kind, changes);
    env.set_caller(caller);
}

/// Approves `info` as a token, as the SNS approval would.
pub fn approve_info(env: &TestEnv, info: TokenInfo) -> TokenId {
    let (id, token, changes) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let id = overlay.alloc_token_id().unwrap();
        let token = TokenInfo {
            approved_event: EventId(state.log.len()),
            ..info
        };
        overlay.set_token(id, token.clone());
        (id, token, overlay.into_changes())
    });
    let kind = EventKind::TokenApproved {
        token: id,
        ledger: token.ledger,
        symbol: token.symbol,
        decimals: token.decimals,
        fee: token.fee,
        minting_account: token.minting_account,
        ledger_kind: token.ledger_kind,
        ledger_controllers: token.ledger_controllers,
        ledger_module_hash: token.ledger_module_hash,
    };
    commit_as_governance(env, kind, changes);
    id
}

/// Approves the DFINITY ledger `ledger(byte)`, fee 10.
pub fn approve(env: &TestEnv, byte: u8) -> TokenId {
    approve_info(env, token_info(ledger(byte)))
}

/// Approves `ledger(byte)` as a ledger of another kind, fee 10.
pub fn approve_other(env: &TestEnv, byte: u8) -> TokenId {
    approve_info(
        env,
        TokenInfo {
            ledger_kind: LedgerKind::Other,
            ..token_info(ledger(byte))
        },
    )
}

/// Approves `ledger(byte)` as a ledger of `kind`, fee 10.
pub fn approve_kind(env: &TestEnv, byte: u8, kind: LedgerKind) -> TokenId {
    match kind {
        LedgerKind::Dfinity => approve(env, byte),
        LedgerKind::Other => approve_other(env, byte),
    }
}

/// Runs `case` in a thread of its own, so it starts from an empty canister.
pub fn fresh<T: Send + 'static>(case: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(case)
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The token row of `token`.
pub fn token_row(token: TokenId) -> TokenInfo {
    read_state(|state| state.store.token(token)).unwrap()
}

/// Changes the limits, as an SNS proposal would. Limits the config already holds write
/// nothing, as the proposal's executor skips them.
pub fn set_limits(env: &TestEnv, change: impl FnOnce(&mut Limits)) {
    let mut config = read_state(|state| state.store.config());
    change(&mut config.limits);
    let limits = config.limits;
    if limits != read_state(|state| state.store.config().limits) {
        commit_as_governance(env, EventKind::LimitsSet { limits }, config_changes(config));
    }
}

/// Sets the pause switches, as an SNS proposal would. Switches the config already holds write
/// nothing, as the proposal's executor skips them.
pub fn set_paused(env: &TestEnv, paused: PauseState) {
    let config = read_state(|state| state.store.config());
    if config.paused == paused {
        return;
    }
    let kind = EventKind::PauseChanged {
        by: PauseBy::Sns,
        paused,
    };
    commit_as_governance(env, kind, config_changes(Config { paused, ..config }));
}

fn config_changes(config: Config) -> Changes {
    read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.set_config(config);
        overlay.into_changes()
    })
}

/// Pauses or resumes one token, as an SNS proposal would. A token already in that state
/// writes nothing, as the proposal's executor skips it.
pub fn pause_token(env: &TestEnv, token: TokenId, paused: bool) {
    let row = token_row(token);
    if row.paused == paused {
        return;
    }
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.set_token(token, row.with_pause(paused.then_some(TokenPauseBy::Sns)));
        overlay.into_changes()
    });
    let kind = EventKind::TokenPauseChanged {
        token,
        paused,
        by: TokenPauseBy::Sns,
    };
    commit_as_governance(env, kind, changes);
}

/// `user(1)`'s default account: the caller of every `TestEnv`.
pub fn alice() -> Account {
    Account::new(user(1), None)
}

pub fn bob() -> Account {
    Account::new(user(2), None)
}

/// Credits `amount` of `token` to `account`'s DEX balance, as a landed deposit would.
pub fn fund(env: &TestEnv, account: Account, token: TokenId, amount: u128) {
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.add_balance(&account, token, amount).unwrap();
        overlay.into_changes()
    });
    let kind = EventKind::Deposited {
        token,
        from: account,
        amount,
        memo: [0; 16],
        block_index: 0,
    };
    commit_direct(env, kind, changes);
}

pub fn balance(account: Account, token: TokenId) -> u128 {
    read_state(|state| state.store.balance(&account, token))
}

pub fn protocol_fees(token: TokenId) -> u128 {
    read_state(|state| state.store.protocol_fees(token))
}

pub fn config() -> Config {
    read_state(|state| state.store.config())
}

/// Every open journal record, in id order.
pub fn records() -> Vec<TransferRecord> {
    read_state(|state| state.store.scan_transfers())
        .into_iter()
        .map(|(_, record)| record)
        .collect()
}

/// The only open journal record.
pub fn only_record() -> TransferRecord {
    let mut all = records();
    assert_eq!(all.len(), 1, "one open record expected: {all:?}");
    all.remove(0)
}

/// Every waiting deposit call.
pub fn waiting() -> Vec<(u64, WaitingDeposit)> {
    with_waiting(|waiting| waiting.entries())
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

/// The changes the event `id` wrote.
pub fn changes_of(id: u64) -> Changes {
    event(id).changes
}

/// The whole event log re-runs with no divergence: every commit wrote exactly what the core
/// operations and rules give from its event alone, and every event ran again.
pub fn assert_log_reruns() {
    let log: Vec<events::Event> = (0..log_len()).map(event).collect();
    let report = swapic_dex_core::replay::rerun_all(&log, &DEX).unwrap();
    assert_eq!(report.events, log.len());
    assert_eq!(report.divergences, Vec::new());
    assert_eq!(report.rerun + report.checked, log.len());
}

/// The stored books keep every invariant the core checks.
pub fn assert_invariants() {
    let broken = read_state(|state| swapic_dex_core::invariants::check(&state.store));
    assert_eq!(broken, Vec::new());
}

/// The whole stored state of the books as snapshot bytes.
pub fn dump() -> Vec<u8> {
    read_state(|state| Snapshot::of(&state.store).encode())
}

pub fn withdraw_args(token: Principal, amount: u128) -> WithdrawArgs {
    WithdrawArgs {
        token,
        amount: Nat::from(amount),
        subaccount: None,
        to: None,
    }
}

pub fn deposit_args(token: Principal, amount: u128) -> DepositArgs {
    DepositArgs {
        token,
        amount: Nat::from(amount),
        subaccount: None,
    }
}

/// The ledger executed the call at `block`.
pub fn executed_at<E>(block: u128) -> LedgerOutcome<Nat, E> {
    LedgerOutcome::Ok(Nat::from(block))
}

pub fn refusal<E>(error: E) -> LedgerOutcome<Nat, E> {
    LedgerOutcome::LedgerError(error)
}

/// The bounded wait ended without an answer.
pub fn lost<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::Unknown {
        reject_code: 6,
        message: ErrorText::new("the bounded wait ended"),
    }
}

/// A lost answer closed the switch of `ledger`'s token, as any answer a ledger does not give
/// does. Reopens it as a fee read that answered would, for a test about something else: the
/// settle timer then resends at once instead of one run later.
pub fn reopen(ledger: Principal) {
    let token = super::heap::down_ledgers()
        .into_iter()
        .find_map(|(token, down)| (down == ledger).then_some(token))
        .unwrap_or_else(|| panic!("{ledger} is not down: a lost answer closes its switch"));
    super::heap::reopen_switch(token);
}

/// The IC refused the call before the ledger ran any code.
pub fn not_run<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::Rejected {
        reject_code: Some(2),
        message: ErrorText::new("the ledger's queue is full"),
    }
}

/// The ledger trapped or rejected the call itself.
pub fn callee_failed<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::CalleeFailed {
        reject_code: 5,
        message: ErrorText::new("the ledger trapped"),
    }
}

/// The ledger answered something that does not decode.
pub fn garbled<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::DecodeFailed {
        message: ErrorText::new("not the expected type"),
    }
}

/// An allowance read's answer that covers any deposit.
pub fn allowed() -> LedgerOutcome<Allowance> {
    LedgerOutcome::Ok(Allowance {
        allowance: Nat::from(u128::MAX),
        expires_at: None,
    })
}

/// A future started on a pool of its own and run until it waits for a held ledger reply.
/// Dropping it drops the future, as ic-cdk does after a trap in a callback.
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

/// Runs a future whose ledger replies are all queued.
pub fn run<T>(future: impl Future<Output = T>) -> T {
    futures::executor::block_on(future)
}

/// A `TestLedger` whose fee reads can also be held. Every other call goes to the test ledger.
#[derive(Clone)]
pub struct FeeHoldLedger {
    ledger: TestLedger,
    held_fees: Rc<RefCell<VecDeque<oneshot::Receiver<LedgerOutcome<Nat>>>>>,
}

impl FeeHoldLedger {
    pub fn new(ledger: TestLedger) -> Self {
        Self {
            ledger,
            held_fees: Rc::default(),
        }
    }

    /// The next `icrc1_fee` waits until the test answers through the returned handle. The
    /// test ledger does not record it among its calls.
    pub fn hold_fee(&self) -> oneshot::Sender<LedgerOutcome<Nat>> {
        let (release, reply) = oneshot::channel();
        self.held_fees.borrow_mut().push_back(reply);
        release
    }
}

impl LedgerClient for FeeHoldLedger {
    async fn icrc1_transfer(
        &self,
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferError> {
        self.ledger.icrc1_transfer(ledger, arg, timeout).await
    }

    async fn icrc2_transfer_from(
        &self,
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferFromError> {
        self.ledger.icrc2_transfer_from(ledger, arg, timeout).await
    }

    async fn icrc1_fee(&self, ledger: Principal, timeout: CallTimeout) -> LedgerOutcome<Nat> {
        let held = self.held_fees.borrow_mut().pop_front();
        match held {
            Some(reply) => reply.await.unwrap_or_else(|_| lost()),
            None => self.ledger.icrc1_fee(ledger, timeout).await,
        }
    }

    async fn icrc2_allowance(
        &self,
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Allowance> {
        self.ledger.icrc2_allowance(ledger, args, timeout).await
    }

    async fn icrc1_balance_of(
        &self,
        ledger: Principal,
        account: IcrcAccount,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat> {
        self.ledger.icrc1_balance_of(ledger, account, timeout).await
    }

    async fn icrc1_metadata(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<(String, MetadataValue)>> {
        self.ledger.icrc1_metadata(ledger, timeout).await
    }

    async fn icrc1_supported_standards(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<StandardRecord>> {
        self.ledger.icrc1_supported_standards(ledger, timeout).await
    }

    async fn icrc1_minting_account(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Option<IcrcAccount>> {
        self.ledger.icrc1_minting_account(ledger, timeout).await
    }

    async fn canister_info(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<CanisterInfoResult> {
        self.ledger.canister_info(ledger, timeout).await
    }
}
