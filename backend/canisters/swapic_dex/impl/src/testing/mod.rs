//! Native test doubles of the IC seams, for unit tests of every flow: `TestEnv` for `Env` and
//! `TestLedger` for `LedgerClient`; and states over in-memory stable memory, fresh or
//! installed.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use alloy_primitives::U256;
use candid::{Nat, Principal};
use futures::channel::oneshot;
use futures::executor::LocalPool;
use futures::task::LocalSpawnExt;
use futures::FutureExt;
use ic_cdk::call::RejectCode;
use ic_stable_structures::memory_manager::{MemoryId, MemoryManager};
use ic_stable_structures::{Memory, VectorMemory};
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_api_canister::{Args, FeeTier, InitArgs};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::ErrorText;
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{
    EventId, Fee, LedgerKind, PoolId, PoolState, TickSpacing, TokenId, TokenInfo,
};

use crate::env::{Env, Task};
use crate::ledger::{CallTimeout, CanisterInfoResult, LedgerClient, LedgerOutcome, StandardRecord};
use crate::lifecycle::install;
use crate::state::State;

/// 2023-11-14T22:13:20Z, the time every `TestEnv` starts at.
pub const START: u64 = 1_700_000_000_000_000_000;

/// The DEX's principal in a `TestEnv`.
pub const DEX: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0xD0, 0, 1, 1, 1]);

/// A user principal: 29 bytes of `byte`.
pub const fn user(byte: u8) -> Principal {
    Principal::from_slice(&[byte; 29])
}

/// A ledger principal: 10 bytes of `byte`.
pub const fn ledger(byte: u8) -> Principal {
    Principal::from_slice(&[byte; 10])
}

/// SNS governance of test installs.
pub const GOVERNANCE: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0xD0, 0, 2, 1, 1]);

/// The guardian keys of test installs.
pub const GUARDIANS: [Principal; 3] = [user(0xA1), user(0xA2), user(0xA3)];

/// The canister state over in-memory stable memory.
pub type TestState = State<VectorMemory>;

/// An empty state, as before the install.
pub fn fresh_state() -> TestState {
    state_on(&VectorMemory::default())
}

/// The state stored in `memory`, as an upgraded canister opens it. Clones of a
/// `VectorMemory` share their bytes, so a test reopens the memory a state wrote.
pub fn state_on(memory: &VectorMemory) -> TestState {
    State::init(&MemoryManager::init(memory.clone()))
}

/// Test-mode install arguments: `GOVERNANCE`, the three `GUARDIANS`, the fee tiers 0.05%,
/// 0.3% and 1%, and the default limits.
pub fn init_args() -> InitArgs {
    InitArgs {
        test_mode: true,
        version: bity_ic_types::BuildVersion {
            major: 0,
            minor: 1,
            patch: 0,
        },
        commit_hash: "test".to_string(),
        sns_governance: GOVERNANCE,
        guardians: GUARDIANS.to_vec(),
        fee_tiers: vec![
            FeeTier {
                fee: 500,
                tick_spacing: 10,
            },
            FeeTier {
                fee: 3_000,
                tick_spacing: 60,
            },
            FeeTier {
                fee: 10_000,
                tick_spacing: 200,
            },
        ],
        limits: None,
    }
}

/// A state installed with `init_args()`, at `env`'s time and by `env`'s caller.
pub fn installed_state(env: &TestEnv) -> TestState {
    let mut state = fresh_state();
    install(&mut state, env, Args::Init(init_args())).expect("TestEnv: the test install is valid");
    state
}

/// A token row for `ledger`: symbol "TKN", 8 decimals, fee 10, a DFINITY ledger.
pub fn token_info(ledger: Principal) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TKN".to_string(),
        decimals: 8,
        fee: 10,
        minting_account: None,
        approved_event: EventId(0),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        paused_by: None,
    }
}

/// Adds `token_info(ledger)` to `state` with a `TokenApproved` event, as an approval would.
pub fn add_token(state: &mut TestState, env: &TestEnv, ledger: Principal) -> TokenId {
    add_token_info(state, env, token_info(ledger))
}

/// Adds `info` to `state` with a `TokenApproved` event, as an approval would.
pub fn add_token_info<M: Memory>(state: &mut State<M>, env: &TestEnv, info: TokenInfo) -> TokenId {
    let mut overlay = Overlay::new(&state.store);
    let id = overlay.alloc_token_id().expect("TestEnv: token ids left");
    let token = TokenInfo {
        approved_event: EventId(state.log.len()),
        ..info
    };
    overlay.set_token(id, token.clone());
    let changes = overlay.into_changes();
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
    state
        .commit(env, kind, changes)
        .expect("TestEnv: a new ledger is a valid token");
    id
}

/// Adds an empty pool of two tokens (in canonical order) at price 1 with a `PoolCreated`
/// event, as `create_pool` would.
pub fn add_pool(
    state: &mut TestState,
    env: &TestEnv,
    tokens: (TokenId, TokenId),
    fee: u32,
    spacing: i32,
) -> PoolId {
    let mut overlay = Overlay::new(&state.store);
    let id = overlay.alloc_pool_id().expect("TestEnv: pool ids left");
    let fee = Fee::new(fee).expect("TestEnv: a valid fee");
    let tick_spacing = TickSpacing::new(spacing).expect("TestEnv: a valid spacing");
    let sqrt_price_x96 = U256::ONE << 96;
    overlay.set_pool(
        id,
        PoolState {
            token0: tokens.0,
            token1: tokens.1,
            fee,
            tick_spacing,
            sqrt_price_x96,
            tick: 0,
            liquidity: 0,
            fee_growth_global0_x128: U256::ZERO,
            fee_growth_global1_x128: U256::ZERO,
            reserve0: 0,
            reserve1: 0,
            created_event: EventId(state.log.len()),
        },
    );
    let changes = overlay.into_changes();
    let kind = EventKind::PoolCreated {
        pool: id,
        token0: tokens.0,
        token1: tokens.1,
        fee,
        tick_spacing,
        sqrt_price_x96,
        tick: 0,
    };
    state
        .commit(env, kind, changes)
        .expect("TestEnv: a new pool key is a valid pool");
    id
}

/// Stable memory that cannot grow past a cap the test sets, to reach the errors of a full
/// memory. Clones share their bytes and their cap.
#[derive(Clone)]
pub struct CappedMemory {
    inner: VectorMemory,
    max_pages: Rc<Cell<u64>>,
}

impl Default for CappedMemory {
    fn default() -> Self {
        Self {
            inner: VectorMemory::default(),
            max_pages: Rc::new(Cell::new(u64::MAX)),
        }
    }
}

impl CappedMemory {
    /// From now on the memory cannot grow past its current size.
    pub fn freeze(&self) {
        self.max_pages.set(self.inner.size());
    }
}

impl Memory for CappedMemory {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn grow(&self, pages: u64) -> i64 {
        if self.inner.size().saturating_add(pages) > self.max_pages.get() {
            -1
        } else {
            self.inner.grow(pages)
        }
    }

    fn read(&self, offset: u64, dst: &mut [u8]) {
        self.inner.read(offset, dst);
    }

    fn write(&self, offset: u64, src: &[u8]) {
        self.inner.write(offset, src);
    }
}

/// Stable memory as large as the memory manager can address, that keeps only the pages
/// written: the manager's own cap of 32,768 buckets is reached without 256 GiB of bytes.
#[derive(Clone, Default)]
pub struct SparseMemory {
    pages: Rc<RefCell<BTreeMap<u64, Vec<u8>>>>,
    size: Rc<Cell<u64>>,
}

const PAGE: usize = 65_536;

impl Memory for SparseMemory {
    fn size(&self) -> u64 {
        self.size.get()
    }

    fn grow(&self, pages: u64) -> i64 {
        let old = self.size.get();
        self.size.set(old + pages);
        i64::try_from(old).unwrap()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) {
        let pages = self.pages.borrow();
        let mut at = usize::try_from(offset).unwrap();
        for byte in dst.iter_mut() {
            *byte = pages
                .get(&((at / PAGE) as u64))
                .map_or(0, |page| page[at % PAGE]);
            at += 1;
        }
    }

    fn write(&self, offset: u64, src: &[u8]) {
        let mut pages = self.pages.borrow_mut();
        let mut at = usize::try_from(offset).unwrap();
        for byte in src {
            let page = pages
                .entry((at / PAGE) as u64)
                .or_insert_with(|| vec![0; PAGE]);
            page[at % PAGE] = *byte;
            at += 1;
        }
    }
}

/// An event with no changes that the log of `fill_log` still has room for, until it is
/// full.
pub fn cheap_event() -> EventKind {
    EventKind::ProtocolFeeSet { divisor: 0 }
}

/// Fills the event log of `state`, whose memories `manager` holds: a memory the state does
/// not use takes every bucket the manager has left, then events with no changes fill the
/// log until `cheap_event` is refused. Returns how many it committed.
pub fn fill_log<M: Memory>(state: &mut State<M>, env: &TestEnv, manager: &MemoryManager<M>) -> u32 {
    let other = manager.get(MemoryId::new(254));
    while other.grow(128) >= 0 {}
    let config = state.store.config();
    let large = || EventKind::Installed {
        config: config.clone(),
    };
    let mut committed = 0u32;
    let kinds: [&dyn Fn() -> EventKind; 2] = [&large, &cheap_event];
    for kind in kinds {
        while state.commit(env, kind(), Changes::default()).is_ok() {
            committed += 1;
        }
    }
    committed
}

/// In-memory stable memory that counts its reads, to show which rows a query touches.
/// Clones share their bytes and their count.
#[derive(Clone)]
pub struct CountingMemory {
    inner: VectorMemory,
    reads: Rc<Cell<u64>>,
}

impl CountingMemory {
    /// Counts the reads of `memory`, whose bytes it shares.
    pub fn over(memory: &VectorMemory) -> Self {
        Self {
            inner: memory.clone(),
            reads: Rc::new(Cell::new(0)),
        }
    }

    pub fn reads(&self) -> u64 {
        self.reads.get()
    }
}

impl Memory for CountingMemory {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn grow(&self, pages: u64) -> i64 {
        self.inner.grow(pages)
    }

    fn read(&self, offset: u64, dst: &mut [u8]) {
        self.reads.set(self.reads.get() + 1);
        self.inner.read(offset, dst);
    }

    fn write(&self, offset: u64, src: &[u8]) {
        self.inner.write(offset, src);
    }
}

/// The reads of stable memory that `query` makes on the state stored in `memory`, opened the
/// way an upgraded canister opens it.
pub fn reads_of(memory: &VectorMemory, query: impl FnOnce(&State<CountingMemory>)) -> u64 {
    let counting = CountingMemory::over(memory);
    let state = State::init(&MemoryManager::init(counting.clone()));
    let opened = counting.reads();
    query(&state);
    counting.reads() - opened
}

/// A scripted IC. Clones share the same state, so a task can hold one.
#[derive(Clone)]
pub struct TestEnv(Rc<EnvState>);

struct EnvState {
    now: Cell<u64>,
    caller: Cell<Principal>,
    canister_id: Principal,
    certified_data: Cell<Option<[u8; 32]>>,
    certificate: RefCell<Option<Vec<u8>>>,
    timers: RefCell<Vec<(u64, Task)>>,
    started: RefCell<LocalPool>,
    waiting: Rc<Cell<usize>>,
}

impl Default for TestEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl TestEnv {
    /// Time `START`, caller `user(1)`, canister `DEX`, nothing certified, no timers.
    pub fn new() -> Self {
        Self(Rc::new(EnvState {
            now: Cell::new(START),
            caller: Cell::new(user(1)),
            canister_id: DEX,
            certified_data: Cell::new(None),
            certificate: RefCell::new(None),
            timers: RefCell::new(Vec::new()),
            started: RefCell::new(LocalPool::new()),
            waiting: Rc::new(Cell::new(0)),
        }))
    }

    pub fn set_now(&self, now: u64) {
        self.0.now.set(now);
    }

    /// Moves the clock forward. Timers run only through `run_due_timers`.
    pub fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
        self.0.now.set(self.0.now.get().saturating_add(by));
    }

    pub fn set_caller(&self, caller: Principal) {
        self.0.caller.set(caller);
    }

    /// The data last certified, if any.
    pub fn certified_data(&self) -> Option<[u8; 32]> {
        self.0.certified_data.get()
    }

    /// What `data_certificate` returns from now on.
    pub fn set_certificate(&self, certificate: Option<Vec<u8>>) {
        *self.0.certificate.borrow_mut() = certificate;
    }

    /// The due times of the timers not run yet, earliest first.
    pub fn timer_times(&self) -> Vec<u64> {
        let mut times: Vec<u64> = self.0.timers.borrow().iter().map(|(at, _)| *at).collect();
        times.sort_unstable();
        times
    }

    /// Starts every timer due by now, earliest first, including timers those timers schedule.
    /// Each runs until it finishes or waits for a held ledger reply, as a timer on the IC runs
    /// until its first call; a waiting task goes on in `run_started` once its reply is
    /// released. Returns how many timers started.
    pub fn run_due_timers(&self) -> usize {
        let mut started = 0;
        self.run_started();
        while let Some(task) = self.take_due_timer() {
            self.start(task);
            self.run_started();
            started += 1;
        }
        started
    }

    /// Runs the started timer tasks until each has finished or waits for a held reply.
    pub fn run_started(&self) {
        self.0.started.borrow_mut().run_until_stalled();
    }

    /// Timer tasks started and not finished, each waiting for a held reply.
    pub fn waiting_tasks(&self) -> usize {
        self.0.waiting.get()
    }

    fn start(&self, task: Task) {
        let waiting = Rc::clone(&self.0.waiting);
        waiting.set(waiting.get() + 1);
        let counted = async move {
            task.await;
            waiting.set(waiting.get() - 1);
        };
        self.0
            .started
            .borrow()
            .spawner()
            .spawn_local(counted)
            .expect("TestEnv: the pool lives as long as the env");
    }

    fn take_due_timer(&self) -> Option<Task> {
        let now = self.0.now.get();
        let mut timers = self.0.timers.borrow_mut();
        let (index, _) = timers
            .iter()
            .enumerate()
            .filter(|(_, (at, _))| *at <= now)
            .min_by_key(|(_, (at, _))| *at)?;
        Some(timers.remove(index).1)
    }
}

impl Env for TestEnv {
    fn now(&self) -> u64 {
        self.0.now.get()
    }

    fn caller(&self) -> Principal {
        self.0.caller.get()
    }

    fn canister_id(&self) -> Principal {
        self.0.canister_id
    }

    fn set_certified_data(&self, data: &[u8; 32]) {
        self.0.certified_data.set(Some(*data));
    }

    fn data_certificate(&self) -> Option<Vec<u8>> {
        self.0.certificate.borrow().clone()
    }

    fn schedule(&self, delay: Duration, task: Task) {
        let delay = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
        let at = self.0.now.get().saturating_add(delay);
        self.0.timers.borrow_mut().push((at, task));
    }
}

/// A ledger reply that is ready, or that the test releases later.
type Reply<T> = Pin<Box<dyn Future<Output = T>>>;

/// One call a `TestLedger` received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedgerCall {
    Transfer {
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    },
    TransferFrom {
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    },
    Fee {
        ledger: Principal,
        timeout: CallTimeout,
    },
    Allowance {
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    },
    BalanceOf {
        ledger: Principal,
        account: Account,
        timeout: CallTimeout,
    },
    Metadata {
        ledger: Principal,
        timeout: CallTimeout,
    },
    SupportedStandards {
        ledger: Principal,
        timeout: CallTimeout,
    },
    MintingAccount {
        ledger: Principal,
        timeout: CallTimeout,
    },
    CanisterInfo {
        ledger: Principal,
        timeout: CallTimeout,
    },
}

/// A scripted ledger: each method answers with the replies queued for it, in order, and
/// records every call. A call with nothing queued panics, so a test names every reply it
/// expects. Clones share the same script and record.
#[derive(Clone, Default)]
pub struct TestLedger(Rc<LedgerScript>);

/// The replies queued for one method, first one first.
type Queue<T, E = Infallible> = RefCell<VecDeque<Reply<LedgerOutcome<T, E>>>>;

#[derive(Default)]
struct LedgerScript {
    calls: RefCell<Vec<LedgerCall>>,
    transfer: Queue<Nat, TransferError>,
    transfer_from: Queue<Nat, TransferFromError>,
    fee: Queue<Nat>,
    allowance: Queue<Allowance>,
    balance_of: Queue<Nat>,
    metadata: Queue<Vec<(String, MetadataValue)>>,
    supported_standards: Queue<Vec<StandardRecord>>,
    minting_account: Queue<Option<Account>>,
    canister_info: Queue<CanisterInfoResult>,
}

/// Releases a held reply. Dropping it unanswered makes the call end as unknown, like a
/// bounded wait that ran out.
pub type Release<T> = oneshot::Sender<T>;

fn ready<T: 'static>(outcome: T) -> Reply<T> {
    Box::pin(std::future::ready(outcome))
}

/// A reply the test answers later, and the handle that answers it.
type Held<T, E> = (Release<LedgerOutcome<T, E>>, Reply<LedgerOutcome<T, E>>);

fn held<T: 'static, E: 'static>() -> Held<T, E> {
    let (release, reply) = oneshot::channel();
    let reply = reply.map(|answer| {
        answer.unwrap_or_else(|_| LedgerOutcome::Unknown {
            reject_code: RejectCode::SysUnknown as u32,
            message: ErrorText::new("the test dropped the held reply"),
        })
    });
    (release, Box::pin(reply))
}

fn next<T, E>(queue: &Queue<T, E>, method: &str) -> Reply<LedgerOutcome<T, E>> {
    queue
        .borrow_mut()
        .pop_front()
        .unwrap_or_else(|| panic!("TestLedger: no reply queued for {method}"))
}

impl TestLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<LedgerCall> {
        self.0.calls.borrow().clone()
    }

    pub fn reply_transfer(&self, outcome: LedgerOutcome<Nat, TransferError>) {
        self.0.transfer.borrow_mut().push_back(ready(outcome));
    }

    /// The next `icrc1_transfer` waits until the test answers through the returned handle.
    pub fn hold_transfer(&self) -> Release<LedgerOutcome<Nat, TransferError>> {
        let (release, reply) = held();
        self.0.transfer.borrow_mut().push_back(reply);
        release
    }

    pub fn reply_transfer_from(&self, outcome: LedgerOutcome<Nat, TransferFromError>) {
        self.0.transfer_from.borrow_mut().push_back(ready(outcome));
    }

    /// The next `icrc2_transfer_from` waits until the test answers through the returned
    /// handle.
    pub fn hold_transfer_from(&self) -> Release<LedgerOutcome<Nat, TransferFromError>> {
        let (release, reply) = held();
        self.0.transfer_from.borrow_mut().push_back(reply);
        release
    }

    pub fn reply_fee(&self, outcome: LedgerOutcome<Nat>) {
        self.0.fee.borrow_mut().push_back(ready(outcome));
    }

    /// The next `icrc1_fee` waits until the test answers through the returned handle.
    pub fn hold_fee(&self) -> Release<LedgerOutcome<Nat>> {
        let (release, reply) = held();
        self.0.fee.borrow_mut().push_back(reply);
        release
    }

    pub fn reply_allowance(&self, outcome: LedgerOutcome<Allowance>) {
        self.0.allowance.borrow_mut().push_back(ready(outcome));
    }

    /// The next `icrc2_allowance` waits until the test answers through the returned handle.
    pub fn hold_allowance(&self) -> Release<LedgerOutcome<Allowance>> {
        let (release, reply) = held();
        self.0.allowance.borrow_mut().push_back(reply);
        release
    }

    pub fn reply_balance_of(&self, outcome: LedgerOutcome<Nat>) {
        self.0.balance_of.borrow_mut().push_back(ready(outcome));
    }

    pub fn reply_metadata(&self, outcome: LedgerOutcome<Vec<(String, MetadataValue)>>) {
        self.0.metadata.borrow_mut().push_back(ready(outcome));
    }

    pub fn reply_supported_standards(&self, outcome: LedgerOutcome<Vec<StandardRecord>>) {
        self.0
            .supported_standards
            .borrow_mut()
            .push_back(ready(outcome));
    }

    pub fn reply_minting_account(&self, outcome: LedgerOutcome<Option<Account>>) {
        self.0
            .minting_account
            .borrow_mut()
            .push_back(ready(outcome));
    }

    pub fn reply_canister_info(&self, outcome: LedgerOutcome<CanisterInfoResult>) {
        self.0.canister_info.borrow_mut().push_back(ready(outcome));
    }

    /// The next `canister_info` waits until the test answers through the returned handle.
    pub fn hold_canister_info(&self) -> Release<LedgerOutcome<CanisterInfoResult>> {
        let (release, reply) = held();
        self.0.canister_info.borrow_mut().push_back(reply);
        release
    }

    fn record(&self, call: LedgerCall) {
        self.0.calls.borrow_mut().push(call);
    }
}

impl LedgerClient for TestLedger {
    async fn icrc1_transfer(
        &self,
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferError> {
        self.record(LedgerCall::Transfer {
            ledger,
            arg,
            timeout,
        });
        next(&self.0.transfer, "icrc1_transfer").await
    }

    async fn icrc2_transfer_from(
        &self,
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferFromError> {
        self.record(LedgerCall::TransferFrom {
            ledger,
            arg,
            timeout,
        });
        next(&self.0.transfer_from, "icrc2_transfer_from").await
    }

    async fn icrc1_fee(&self, ledger: Principal, timeout: CallTimeout) -> LedgerOutcome<Nat> {
        self.record(LedgerCall::Fee { ledger, timeout });
        next(&self.0.fee, "icrc1_fee").await
    }

    async fn icrc2_allowance(
        &self,
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Allowance> {
        self.record(LedgerCall::Allowance {
            ledger,
            args,
            timeout,
        });
        next(&self.0.allowance, "icrc2_allowance").await
    }

    async fn icrc1_balance_of(
        &self,
        ledger: Principal,
        account: Account,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat> {
        self.record(LedgerCall::BalanceOf {
            ledger,
            account,
            timeout,
        });
        next(&self.0.balance_of, "icrc1_balance_of").await
    }

    async fn icrc1_metadata(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<(String, MetadataValue)>> {
        self.record(LedgerCall::Metadata { ledger, timeout });
        next(&self.0.metadata, "icrc1_metadata").await
    }

    async fn icrc1_supported_standards(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<StandardRecord>> {
        self.record(LedgerCall::SupportedStandards { ledger, timeout });
        next(&self.0.supported_standards, "icrc1_supported_standards").await
    }

    async fn icrc1_minting_account(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Option<Account>> {
        self.record(LedgerCall::MintingAccount { ledger, timeout });
        next(&self.0.minting_account, "icrc1_minting_account").await
    }

    async fn canister_info(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<CanisterInfoResult> {
        self.record(LedgerCall::CanisterInfo { ledger, timeout });
        next(&self.0.canister_info, "canister_info").await
    }
}

#[cfg(test)]
mod tests;
