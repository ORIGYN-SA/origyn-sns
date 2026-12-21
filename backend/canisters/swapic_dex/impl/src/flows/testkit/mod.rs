//! Helpers of the trading flow tests: the canister installed in this test's thread, tokens,
//! pools and positions made through the flows themselves, scripted ledger answers, and the
//! checks of the books every test ends with.
//!
//! The canister state, the waiting list and the heap are thread locals, and every test runs
//! in its own thread, so each test starts from an empty canister.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use alloy_primitives::U256;
use candid::{Nat, Principal};
use futures::executor::LocalPool;
use futures::task::LocalSpawnExt;
use ic_stable_structures::DefaultMemoryImpl;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::create_pool::CreatePoolArgs;
use swapic_dex_api_canister::open_position::{AddLiquidityOk, OpenPositionArgs};
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::Args;
use swapic_dex_core::events::{self, EventKind, PauseBy, TokenPauseBy};
use swapic_dex_core::journal::{ErrorText, TransferRecord};
use swapic_dex_core::store::{Changes, Overlay, Store, StoreScan};
use swapic_dex_core::types::{
    Account, Config, EventId, IdCounters, Limits, PauseSwitch, PoolId, PoolState, PositionId,
    PositionState, TickInfo, TokenId, TokenInfo, TransferId,
};

use crate::custody::{with_waiting, Custody};
use crate::env::Env;
use crate::ledger::LedgerOutcome;
use crate::lifecycle::install;
use crate::state::{mutate_state, read_state, StableStore};
use crate::testing::{init_args, ledger, token_info, user, TestEnv, TestLedger, GOVERNANCE};

pub type TestCustody = Custody<TestEnv, TestLedger>;

/// Price 1 (token1 per token0) as a square root in Q64.96.
pub const PRICE_ONE: U256 = U256::from_limbs([0, 1 << 32, 0, 0]);

/// The widest range of a 0.3% pool (tick spacing 60).
pub const FULL_RANGE: (i32, i32) = (-887_220, 887_220);

/// The liquidity providers' amount of each token in each pool of a `market`.
pub const DEPTH: u128 = 1_000_000_000;

/// Custody over a fresh install in this test's thread, with its env and ledger. The env's
/// caller is `alice()`.
pub fn setup() -> (TestCustody, TestEnv, TestLedger) {
    let env = TestEnv::new();
    let icrc = TestLedger::new();
    mutate_state(|state| install(state, &env, Args::Init(init_args()))).unwrap();
    (Custody::new(env.clone(), icrc.clone()), env, icrc)
}

/// Five DFINITY tokens `ledger(1)` to `ledger(5)` (fee 10) and the 0.3% pools 1/2, 2/3, 3/4
/// and 4/5 at price 1, each with `DEPTH` of both tokens over the full range from `bob()`.
pub struct Market {
    pub custody: TestCustody,
    pub env: TestEnv,
    pub icrc: TestLedger,
    /// `tokens[i]` is the token of `ledger(i + 1)`.
    pub tokens: [TokenId; 5],
}

pub fn market() -> Market {
    let (custody, env, icrc) = setup();
    let tokens = [1, 2, 3, 4, 5].map(|byte| approve(&env, byte));
    for pair in [(1, 2), (2, 3), (3, 4), (4, 5)] {
        create_pool(&custody, pair.0, pair.1);
        provide(&custody, &env, pair, DEPTH);
    }
    Market {
        custody,
        env,
        icrc,
        tokens,
    }
}

/// Commits `changes` with `kind` straight to the state, as another call would.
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

fn changes(write: impl FnOnce(&mut Overlay<'_, StableStore<DefaultMemoryImpl>>)) -> Changes {
    read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        write(&mut overlay);
        overlay.into_changes()
    })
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

/// `user(1)`'s default account: the caller of every `TestEnv`.
pub fn alice() -> Account {
    Account::new(user(1), None)
}

pub fn bob() -> Account {
    Account::new(user(2), None)
}

/// Credits `amount` of `token` to `account`'s DEX balance, as a landed deposit would.
pub fn fund(env: &TestEnv, account: Account, token: TokenId, amount: u128) {
    let changes = changes(|overlay| overlay.add_balance(&account, token, amount).unwrap());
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

pub fn config() -> Config {
    read_state(|state| state.store.config())
}

/// Pauses or resumes one switch, as an SNS proposal would.
pub fn set_paused(env: &TestEnv, switch: PauseSwitch, paused: bool) {
    let mut config = config();
    config.paused.set(switch, paused);
    let kind = EventKind::PauseChanged {
        by: PauseBy::Sns,
        paused: config.paused,
    };
    commit_as_governance(env, kind, changes(|overlay| overlay.set_config(config)));
}

/// Pauses or resumes one token, as an SNS proposal would.
pub fn pause_token(env: &TestEnv, token: TokenId, paused: bool) {
    let row = read_state(|state| state.store.token(token)).unwrap();
    let by = paused.then_some(TokenPauseBy::Sns);
    let changes = changes(|overlay| overlay.set_token(token, row.with_pause(by)));
    let kind = EventKind::TokenPauseChanged {
        token,
        paused,
        by: TokenPauseBy::Sns,
    };
    commit_as_governance(env, kind, changes);
}

/// Changes the limits, as an SNS proposal would.
pub fn set_limits(env: &TestEnv, change: impl FnOnce(&mut Limits)) {
    let mut config = config();
    change(&mut config.limits);
    let limits = config.limits;
    commit_as_governance(
        env,
        EventKind::LimitsSet { limits },
        changes(|overlay| overlay.set_config(config)),
    );
}

/// The key of the 0.3% pool of `ledger(a)` and `ledger(b)`, as given.
pub fn key(a: u8, b: u8) -> api::PoolKey {
    api::PoolKey {
        token0: ledger(a),
        token1: ledger(b),
        fee: 3_000,
    }
}

/// Creates the 0.3% pool of `ledger(a)` and `ledger(b)` at price 1 through `create_pool`.
pub fn create_pool(custody: &TestCustody, a: u8, b: u8) -> api::PoolView {
    create_pool_at(custody, a, b, PRICE_ONE)
}

/// Creates the 0.3% pool of `ledger(a)` and `ledger(b)` at `sqrt_price_x96` through
/// `create_pool`.
pub fn create_pool_at(custody: &TestCustody, a: u8, b: u8, sqrt_price_x96: U256) -> api::PoolView {
    let args = CreatePoolArgs {
        pool: key(a, b),
        sqrt_price_x96: crate::wire::nat_from_u256(sqrt_price_x96),
    };
    super::create_pool(custody, &args).unwrap()
}

/// Sets the protocol's share of the LP fees to one `divisor`th, as an SNS proposal would.
pub fn set_protocol_fee(env: &TestEnv, divisor: u8) {
    let mut config = config();
    config.protocol_fee_divisor = divisor;
    commit_as_governance(
        env,
        EventKind::ProtocolFeeSet { divisor },
        changes(|overlay| overlay.set_config(config)),
    );
}

/// Every stored row, for before and after comparisons of the whole store.
#[derive(Debug, PartialEq, Eq)]
pub struct StoreRows {
    pub config: Config,
    pub counters: IdCounters,
    pub tokens: Vec<(TokenId, TokenInfo)>,
    pub pools: Vec<(PoolId, PoolState)>,
    pub ticks: Vec<(PoolId, i32, TickInfo)>,
    pub words: Vec<(PoolId, i16, U256)>,
    pub positions: Vec<(PositionId, PositionState)>,
    pub position_index: Vec<(Account, PositionId)>,
    pub balances: Vec<(Account, TokenId, u128)>,
    pub protocol_fees: Vec<(TokenId, u128)>,
    pub transfers: Vec<(TransferId, TransferRecord)>,
    pub transfer_index: Vec<(Account, TransferId)>,
}

pub fn store_rows() -> StoreRows {
    read_state(|state| {
        let store = &state.store;
        StoreRows {
            config: store.config(),
            counters: store.counters(),
            tokens: store.scan_tokens(),
            pools: store.scan_pools(),
            ticks: store.scan_ticks(),
            words: store.scan_words(),
            positions: store.scan_positions(),
            position_index: store.scan_position_index(),
            balances: store.scan_balances(),
            protocol_fees: store.scan_protocol_fees(),
            transfers: store.scan_transfers(),
            transfer_index: store.scan_transfer_index(),
        }
    })
}

/// The stored row of the pool with the wire key `key`.
pub fn pool_row(key: &api::PoolKey) -> PoolState {
    read_state(|state| {
        let token = |ledger| state.store.token_by_ledger(ledger).unwrap();
        let tokens = (token(&key.token0), token(&key.token1));
        let found =
            state.store.scan_pools().into_iter().find(|(_, pool)| {
                (pool.token0, pool.token1) == tokens && pool.fee.pips() == key.fee
            });
        found.unwrap().1
    })
}

/// Liquidity amounts with no minimums.
pub fn amounts(amount0: u128, amount1: u128) -> api::LiquidityAmounts {
    api::LiquidityAmounts {
        amount0_desired: Nat::from(amount0),
        amount1_desired: Nat::from(amount1),
        amount0_min: Nat::from(0u8),
        amount1_min: Nat::from(0u8),
    }
}

pub fn dex_balance() -> api::Source {
    api::Source::DexBalance { subaccount: None }
}

pub fn wallet() -> api::Source {
    api::Source::Wallet { subaccount: None }
}

/// Where the output goes: the caller's own DEX balance or wallet.
pub fn to_dex() -> api::Destination {
    api::Destination::DexBalance { account: None }
}

pub fn to_wallet() -> api::Destination {
    api::Destination::Wallet { account: None }
}

/// `open_position` args of the 0.3% pool `ledger(a)`/`ledger(b)` over the full range.
pub fn open_args(
    pair: (u8, u8),
    amount0: u128,
    amount1: u128,
    from: api::Source,
) -> OpenPositionArgs {
    OpenPositionArgs {
        pool: key(pair.0, pair.1),
        tick_lower: FULL_RANGE.0,
        tick_upper: FULL_RANGE.1,
        amounts: amounts(amount0, amount1),
        from,
        deadline: None,
    }
}

/// `bob()` funds `amount` of both tokens and opens a full-range position with them from his
/// DEX balance. The env's caller is `alice()` again afterwards.
pub fn provide(
    custody: &TestCustody,
    env: &TestEnv,
    pair: (u8, u8),
    amount: u128,
) -> AddLiquidityOk {
    let token = |byte| read_state(|state| state.store.token_by_ledger(&ledger(byte))).unwrap();
    fund(env, bob(), token(pair.0), amount);
    fund(env, bob(), token(pair.1), amount);
    env.set_caller(bob().owner);
    let added = run(super::open_position(
        custody,
        &open_args(pair, amount, amount, dex_balance()),
    ));
    env.set_caller(alice().owner);
    added.unwrap()
}

/// An exact input swap along `ledgers` (as bytes), all at 0.3%.
pub fn exact_input(
    ledgers: &[u8],
    amount_in: u128,
    amount_out_minimum: u128,
    from: api::Source,
    to: api::Destination,
) -> SwapArgs {
    let (first, rest) = ledgers.split_first().unwrap();
    SwapArgs {
        route: api::SwapRoute::ExactInput(api::ExactInputParams {
            token_in: ledger(*first),
            path: path(rest),
            amount_in: Nat::from(amount_in),
            amount_out_minimum: Nat::from(amount_out_minimum),
        }),
        from,
        to,
        deadline: None,
    }
}

/// An exact output swap along `ledgers` (as bytes, in swap order), all at 0.3%.
pub fn exact_output(
    ledgers: &[u8],
    amount_out: u128,
    amount_in_maximum: u128,
    from: api::Source,
    to: api::Destination,
) -> SwapArgs {
    let (last, rest) = ledgers.split_last().unwrap();
    SwapArgs {
        route: api::SwapRoute::ExactOutput(api::ExactOutputParams {
            token_out: ledger(*last),
            path: path(rest),
            amount_out: Nat::from(amount_out),
            amount_in_maximum: Nat::from(amount_in_maximum),
        }),
        from,
        to,
        deadline: None,
    }
}

/// Path keys at 0.3% through `ledgers` (as bytes).
pub fn path(ledgers: &[u8]) -> Vec<api::PathKey> {
    ledgers
        .iter()
        .map(|byte| api::PathKey {
            intermediary_token: ledger(*byte),
            fee: 3_000,
        })
        .collect()
}

/// An allowance read's answer that covers any deposit.
pub fn allowed() -> LedgerOutcome<icrc_ledger_types::icrc2::allowance::Allowance> {
    LedgerOutcome::Ok(icrc_ledger_types::icrc2::allowance::Allowance {
        allowance: Nat::from(u128::MAX),
        expires_at: None,
    })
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

/// The IC refused the call before the ledger ran any code.
pub fn not_run<T, E>() -> LedgerOutcome<T, E> {
    LedgerOutcome::Rejected {
        reject_code: Some(2),
        message: ErrorText::new("the ledger's queue is full"),
    }
}

/// Every open journal record, in id order.
pub fn records() -> Vec<TransferRecord> {
    read_state(|state| state.store.scan_transfers())
        .into_iter()
        .map(|(_, record)| record)
        .collect()
}

/// How many deposit calls wait for their answers.
pub fn waiting() -> usize {
    with_waiting(|waiting| waiting.entries().len())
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

/// The caller the event `id` records.
pub fn caller_of(id: u64) -> Principal {
    event(id).caller
}

/// The books every test ends with: the log re-runs with no divergence, and the stored state
/// keeps every invariant.
pub fn assert_books() {
    let log: Vec<events::Event> = (0..log_len()).map(event).collect();
    let report = swapic_dex_core::replay::rerun(&log).unwrap();
    assert_eq!(report.events, log.len());
    assert_eq!(report.divergences, Vec::new());
    let broken = read_state(|state| swapic_dex_core::invariants::check(&state.store));
    assert_eq!(broken, Vec::new());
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

/// Runs a future whose ledger replies are all queued.
pub fn run<T>(future: impl Future<Output = T>) -> T {
    futures::executor::block_on(future)
}

/// Runs `call` and returns its result with the error lines it wrote to the canister log, in
/// order.
pub fn error_lines<T>(call: impl FnOnce() -> T) -> (T, Vec<String>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let result = tracing::subscriber::with_default(ErrorLines(Arc::clone(&lines)), call);
    let lines = lines.lock().unwrap().clone();
    (result, lines)
}

/// A log that keeps the message of each error line.
struct ErrorLines(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for ErrorLines {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::ERROR
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut message = Message(String::new());
        event.record(&mut message);
        self.0.lock().unwrap().push(message.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// The message field of a log line.
struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}
