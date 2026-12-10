//! The world of the trading tests: the custody world with pools between its tokens, a
//! provider's liquidity in them, the trading calls, and the cycles a call costs the DEX.

use candid::{CandidType, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::common::rest::RawMessageId;
use swapic_dex_api_canister::add_liquidity::{self, AddLiquidityArgs, AddLiquidityOk};
use swapic_dex_api_canister::collect_fees::{self, CollectFeesArgs};
use swapic_dex_api_canister::create_pool::{self, CreatePoolArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::open_position::{self, OpenPositionArgs};
use swapic_dex_api_canister::remove_liquidity::{self, RemoveLiquidityArgs};
use swapic_dex_api_canister::swap::{self, SwapArgs, SwapOk};
use swapic_dex_api_canister::{
    quote, quote_many, Delivery, Destination, ExactInputParams, ExactOutputParams, LedgerKind,
    LiquidityAmounts, PathKey, PoolKey, PoolView, PositionView, QuoteArgs, Source, SwapRoute,
    Withdrawal, WithdrawalStatus,
};
use swapic_dex_core::events::{Event, EventKind};
use swapic_dex_core::store::Snapshot;
use swapic_dex_core::types::{Account as CoreAccount, TokenId};

use crate::swapic_dex_suite::setup::custody::{user, wire, CustodyEnv, Token};
use crate::swapic_dex_suite::setup::fake_ledger::FakeLedger;
use crate::swapic_dex_suite::setup::ledgers::LedgerCode;

/// The fee tiers `init_args` installs, in pips.
pub const FEE_LOWEST: u32 = 100;
pub const FEE_LOW: u32 = 500;
pub const FEE_MEDIUM: u32 = 3_000;
pub const FEE_HIGH: u32 = 10_000;

/// The highest tick of the engine.
pub const MAX_TICK: i32 = 887_272;

/// What the provider puts in a liquid pool, of each token.
pub const DEPTH: u128 = 1_000_000_000_000;

/// Calls submitted together by `submit_all`.
const BATCH: usize = 500;

/// What the IC charges a canister on a 13-node application subnet, in cycles: one cycle per
/// instruction, 5 M for each message it executes (a call, and each reply to a call it made),
/// 1.2 M and 2,000 per byte (method name and argument) for an ingress message, and 260 K and
/// 1,000 per byte each way for a call to another canister.
pub const EXECUTION_CYCLES: u128 = 5_000_000;
pub const INGRESS_CYCLES: u128 = 1_200_000;
pub const INGRESS_BYTE_CYCLES: u128 = 2_000;
/// One ledger call: its fee, the execution of its reply, and about 300 bytes each way.
pub const LEDGER_CALL_CYCLES: u128 = 260_000 + EXECUTION_CYCLES + 600 * 1_000;

/// The tick spacing of tier `fee`, as `init_args` installs it.
pub fn spacing(fee: u32) -> i32 {
    match fee {
        FEE_LOWEST => 1,
        FEE_LOW => 10,
        FEE_MEDIUM => 60,
        FEE_HIGH => 200,
        other => panic!("no tier {other}"),
    }
}

/// The widest range of tier `fee`: its outermost usable ticks.
pub fn full_range(fee: u32) -> (i32, i32) {
    let max = MAX_TICK / spacing(fee) * spacing(fee);
    (-max, max)
}

/// The square root of price 1 (token1 per token0), Q64.96.
pub fn price_one() -> Nat {
    Nat::from(1u128 << 96)
}

/// The account that provides the liquidity of the tests' pools.
pub fn provider() -> Account {
    Account {
        owner: user(9),
        subaccount: None,
    }
}

pub fn nat(amount: u128) -> Nat {
    Nat::from(amount)
}

/// A reply's amount as a number.
pub fn raw(amount: &Nat) -> u128 {
    u128::try_from(amount.0.clone()).expect("the amount fits 128 bits")
}

/// A pool of the tests: its key and its tokens, `token0` first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pool {
    pub key: PoolKey,
    pub token0: Token,
    pub token1: Token,
}

impl Pool {
    /// The pool of `a` and `b` on tier `fee`, its tokens in principal order.
    pub fn new(a: Token, b: Token, fee: u32) -> Self {
        let (token0, token1) = if a.ledger < b.ledger { (a, b) } else { (b, a) };
        Self {
            key: PoolKey {
                token0: token0.ledger,
                token1: token1.ledger,
                fee,
            },
            token0,
            token1,
        }
    }

    pub fn fee(&self) -> u32 {
        self.key.fee
    }

    /// The pool's token that is not `token`.
    pub fn other(&self, token: Token) -> Token {
        if token == self.token0 {
            self.token1
        } else {
            assert_eq!(token, self.token1, "the token is not in the pool");
            self.token0
        }
    }
}

/// What `view` holds of `token` for its liquidity providers.
pub fn reserve(view: &PoolView, token: Token) -> u128 {
    if token.ledger == view.pool.token0 {
        raw(&view.reserve0)
    } else {
        assert_eq!(
            token.ledger, view.pool.token1,
            "the token is not in the pool"
        );
        raw(&view.reserve1)
    }
}

fn subaccount(account: Account) -> Option<Vec<u8>> {
    account.subaccount.map(|bytes| bytes.to_vec())
}

/// Paid from `account`'s DEX balance.
pub fn from_dex(account: Account) -> Source {
    Source::DexBalance {
        subaccount: subaccount(account),
    }
}

/// Paid from `account`'s wallet, by an ICRC-2 deposit.
pub fn from_wallet(account: Account) -> Source {
    Source::Wallet {
        subaccount: subaccount(account),
    }
}

pub fn to_dex(account: Account) -> Destination {
    Destination::DexBalance {
        account: Some(wire(account)),
    }
}

pub fn to_wallet(account: Account) -> Destination {
    Destination::Wallet {
        account: Some(wire(account)),
    }
}

/// Path keys: each hop's token and tier, in swap order.
pub fn path(hops: &[(Token, u32)]) -> Vec<PathKey> {
    hops.iter()
        .map(|(token, fee)| PathKey {
            intermediary_token: token.ledger,
            fee: *fee,
        })
        .collect()
}

/// Exactly `amount_in` of `token_in` through `hops` (each hop's output token and tier).
pub fn exact_input(
    token_in: Token,
    hops: &[(Token, u32)],
    amount_in: u128,
    minimum: u128,
) -> SwapRoute {
    SwapRoute::ExactInput(ExactInputParams {
        token_in: token_in.ledger,
        path: path(hops),
        amount_in: nat(amount_in),
        amount_out_minimum: nat(minimum),
    })
}

/// Exactly `amount_out` of `token_out` through `hops` (each hop's input token and tier).
pub fn exact_output(
    token_out: Token,
    hops: &[(Token, u32)],
    amount_out: u128,
    maximum: u128,
) -> SwapRoute {
    SwapRoute::ExactOutput(ExactOutputParams {
        token_out: token_out.ledger,
        path: path(hops),
        amount_out: nat(amount_out),
        amount_in_maximum: nat(maximum),
    })
}

pub fn swap_args(route: SwapRoute, from: Source, to: Destination) -> SwapArgs {
    SwapArgs {
        route,
        from,
        to,
        deadline: None,
    }
}

/// The quote of `route`: its path and amount, without its limit.
pub fn quote_of(route: &SwapRoute) -> QuoteArgs {
    match route {
        SwapRoute::ExactInput(params) => QuoteArgs::ExactInput {
            token_in: params.token_in,
            path: params.path.clone(),
            amount_in: params.amount_in.clone(),
        },
        SwapRoute::ExactOutput(params) => QuoteArgs::ExactOutput {
            token_out: params.token_out,
            path: params.path.clone(),
            amount_out: params.amount_out.clone(),
        },
    }
}

/// The desired amounts, with no minimums.
pub fn amounts(amount0: u128, amount1: u128) -> LiquidityAmounts {
    LiquidityAmounts {
        amount0_desired: nat(amount0),
        amount1_desired: nat(amount1),
        amount0_min: nat(0),
        amount1_min: nat(0),
    }
}

pub fn open_args(
    pool: &Pool,
    (tick_lower, tick_upper): (i32, i32),
    amounts: LiquidityAmounts,
    from: Source,
) -> OpenPositionArgs {
    OpenPositionArgs {
        pool: pool.key,
        tick_lower,
        tick_upper,
        amounts,
        from,
        deadline: None,
    }
}

pub fn add_args(position_id: u64, amounts: LiquidityAmounts, from: Source) -> AddLiquidityArgs {
    AddLiquidityArgs {
        position_id,
        amounts,
        from,
        deadline: None,
    }
}

/// Removes `liquidity` (all of it for `None`) with no minimums.
pub fn remove_args(
    position_id: u64,
    liquidity: Option<u128>,
    to: Destination,
) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        position_id,
        liquidity: liquidity.map(nat),
        amount0_min: nat(0),
        amount1_min: nat(0),
        to,
        deadline: None,
    }
}

pub fn collect_args(position_id: u64, to: Destination) -> CollectFeesArgs {
    CollectFeesArgs { position_id, to }
}

/// `account` as the DEX's books and events name it.
pub fn core_account(account: Account) -> CoreAccount {
    CoreAccount::new(account.owner, account.subaccount)
}

/// The events of `events` whose kind `pick` takes, with what it took.
pub fn picked<T>(events: Vec<Event>, pick: impl Fn(EventKind) -> Option<T>) -> Vec<T> {
    events
        .into_iter()
        .filter_map(|event| pick(event.kind))
        .collect()
}

/// What one account holds of a pool's two tokens, in its wallet and in its DEX balance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holdings {
    pub wallet: [u128; 2],
    pub balance: [u128; 2],
}

pub fn holdings(c: &CustodyEnv, pool: &Pool, account: Account) -> Holdings {
    let tokens = [pool.token0, pool.token1];
    Holdings {
        wallet: tokens.map(|token| c.wallet(token, account)),
        balance: tokens.map(|token| c.balance(account, token)),
    }
}

pub fn reserves(c: &CustodyEnv, pool: &Pool) -> [u128; 2] {
    let view = c.pool_view(pool);
    [raw(&view.reserve0), raw(&view.reserve1)]
}

/// Where an amount of one token lands, by the delivery rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lands {
    Nothing,
    /// In full, in this account's DEX balance.
    Credit(Account, u128),
    /// In this wallet, after the ledger fee.
    Wallet(Account, u128),
}

/// Where `total` of `token` lands: in full in `to`'s DEX balance; in `to`'s wallet less the
/// ledger fee when above the fee, otherwise in full in `owner`'s DEX balance.
pub fn lands(token: Token, total: u128, to: Account, to_wallet: bool, owner: Account) -> Lands {
    match () {
        _ if total == 0 => Lands::Nothing,
        _ if !to_wallet => Lands::Credit(to, total),
        _ if total > token.fee => Lands::Wallet(to, total - token.fee),
        _ => Lands::Credit(owner, total),
    }
}

/// Checks that `deliveries` are `landings` (token0's, then token1's), all to one account, and
/// returns what that account holds after them, from `before`.
pub fn delivered(
    pool: &Pool,
    deliveries: &[Delivery],
    landings: [Lands; 2],
    before: Holdings,
) -> Holdings {
    let mut after = before;
    let mut rest = deliveries.iter();
    for (i, (token, landing)) in [pool.token0, pool.token1]
        .into_iter()
        .zip(landings)
        .enumerate()
    {
        match landing {
            Lands::Nothing => {}
            Lands::Credit(account, amount) => {
                after.balance[i] += amount;
                let Some(Delivery::DexBalance(credit)) = rest.next() else {
                    panic!("no credit of {amount} in {deliveries:?}");
                };
                assert_eq!(credit.account, wire(account));
                assert_eq!((credit.token, raw(&credit.amount)), (token.ledger, amount));
            }
            Lands::Wallet(account, amount) => {
                after.wallet[i] += amount;
                let Some(Delivery::Wallet(withdrawal)) = rest.next() else {
                    panic!("no withdrawal of {amount} in {deliveries:?}");
                };
                assert_eq!(withdrawal.to, wire(account));
                assert_eq!(
                    (withdrawal.token, raw(&withdrawal.amount)),
                    (token.ledger, amount)
                );
                assert_eq!(raw(&withdrawal.fee), token.fee);
                assert!(
                    matches!(withdrawal.status, WithdrawalStatus::Completed { .. }),
                    "{withdrawal:?}"
                );
            }
        }
    }
    assert!(rest.next().is_none(), "more deliveries: {deliveries:?}");
    after
}

/// Puts `desired` of the pool's tokens where `owner` pays from: its DEX balance, or its wallet
/// with the DEX allowed to take them.
pub fn fund(c: &CustodyEnv, pool: &Pool, owner: Account, wallet_source: bool, desired: [u128; 2]) {
    for (token, amount) in [(pool.token0, desired[0]), (pool.token1, desired[1])] {
        if wallet_source {
            c.ready_to_deposit(token, owner, amount);
        } else {
            c.deposit_ok(token, owner, amount);
        }
    }
}

/// Funds `owner` with `desired`, runs `add` (an open or an add) from that source, and checks
/// what moved: the pool took the amounts the reply names; a DEX balance paid just those, a
/// wallet paid the desired amounts and their fees and got the unused back by the delivery rule.
pub fn add_from(
    c: &CustodyEnv,
    pool: &Pool,
    owner: Account,
    wallet_source: bool,
    desired: [u128; 2],
    add: impl FnOnce(Source) -> open_position::Response,
) -> AddLiquidityOk {
    fund(c, pool, owner, wallet_source, desired);
    let (before, reserves_before) = (holdings(c, pool, owner), reserves(c, pool));
    let source = match wallet_source {
        true => from_wallet(owner),
        false => from_dex(owner),
    };
    let ok = add(source).unwrap_or_else(|error| panic!("the add failed: {error:?}"));
    let used = [raw(&ok.amount0), raw(&ok.amount1)];
    let tokens = [pool.token0, pool.token1];
    let mut paid = before;
    let expected = if wallet_source {
        for i in 0..2 {
            paid.wallet[i] -= desired[i] + tokens[i].fee;
        }
        let unused = [0, 1].map(|i| lands(tokens[i], desired[i] - used[i], owner, true, owner));
        delivered(pool, &ok.refunds, unused, paid)
    } else {
        assert_eq!(ok.refunds, vec![]);
        for (balance, used) in paid.balance.iter_mut().zip(used) {
            *balance -= used;
        }
        paid
    };
    assert_eq!(holdings(c, pool, owner), expected);
    let taken = [0, 1].map(|i| reserves_before[i] + used[i]);
    assert_eq!(reserves(c, pool), taken);
    ok
}

/// Checks that a removal or a collection delivered `totals` to `owner` by the delivery rule,
/// from `before`, and that the pool gave exactly that.
pub fn took_out(
    c: &CustodyEnv,
    pool: &Pool,
    owner: Account,
    to_wallet: bool,
    totals: [u128; 2],
    deliveries: &[Delivery],
    (before, reserves_before): (Holdings, [u128; 2]),
) {
    let tokens = [pool.token0, pool.token1];
    let landings = [0, 1].map(|i| lands(tokens[i], totals[i], owner, to_wallet, owner));
    assert_eq!(
        holdings(c, pool, owner),
        delivered(pool, deliveries, landings, before)
    );
    let given = [0, 1].map(|i| reserves_before[i] - totals[i]);
    assert_eq!(reserves(c, pool), given);
}

/// The withdrawal that delivers the output of a swap to a wallet.
pub fn withdrawal_of(ok: &SwapOk) -> Withdrawal {
    match &ok.delivery {
        Delivery::Wallet(withdrawal) => withdrawal.clone(),
        other => panic!("not a withdrawal: {other:?}"),
    }
}

impl CustodyEnv {
    /// Approves another fake ledger, as `Dfinity`, with `fee`.
    pub fn add_fake(&self, fee: u128) -> Token {
        self.add_token(LedgerCode::Fake, LedgerKind::Dfinity, fee)
    }

    pub fn create_pool_as(
        &self,
        caller: Principal,
        pool: PoolKey,
        sqrt_price_x96: Nat,
    ) -> create_pool::Response {
        let args = CreatePoolArgs {
            pool,
            sqrt_price_x96,
        };
        self.update(caller, "create_pool", &args)
    }

    /// Creates the pool of `a` and `b` on tier `fee` at price 1, as the provider.
    pub fn create_pool(&self, a: Token, b: Token, fee: u32) -> Pool {
        let pool = Pool::new(a, b, fee);
        let reply = self.create_pool_as(provider().owner, pool.key, price_one());
        assert!(reply.is_ok(), "the pool was not created: {reply:?}");
        pool
    }

    /// Creates the pool of `a` and `b` on tier `fee` at price 1, with `DEPTH` of each token
    /// over the whole range from the provider.
    pub fn liquid_pool(&self, a: Token, b: Token, fee: u32) -> Pool {
        let pool = self.create_pool(a, b, fee);
        self.provide(&pool, full_range(fee), DEPTH, DEPTH);
        pool
    }

    /// Deposits the amounts into the provider's DEX balance and opens a position with them
    /// over `ticks`; returns its number.
    pub fn provide(&self, pool: &Pool, ticks: (i32, i32), amount0: u128, amount1: u128) -> u64 {
        self.fund_provider(pool, amount0, amount1);
        let args = open_args(pool, ticks, amounts(amount0, amount1), from_dex(provider()));
        let reply = self.open_position(provider().owner, &args);
        reply
            .unwrap_or_else(|error| panic!("the provider's position failed: {error:?}"))
            .position_id
    }

    /// Deposits the amounts into the provider's DEX balance.
    pub fn fund_provider(&self, pool: &Pool, amount0: u128, amount1: u128) {
        for (token, amount) in [(pool.token0, amount0), (pool.token1, amount1)] {
            if amount > 0 {
                self.deposit_ok(token, provider(), amount);
            }
        }
    }

    /// The provider swaps `amount` of `token_in` through `pool` from and to its DEX balance:
    /// the price moves against the next swap that pays with `token_in`.
    pub fn move_price(&self, pool: &Pool, token_in: Token, amount: u128) {
        self.deposit_ok(token_in, provider(), amount);
        let route = exact_input(token_in, &[(pool.other(token_in), pool.fee())], amount, 0);
        let args = swap_args(route, from_dex(provider()), to_dex(provider()));
        let reply = self.swap(provider().owner, &args);
        assert!(reply.is_ok(), "the price did not move: {reply:?}");
    }

    pub fn swap(&self, caller: Principal, args: &SwapArgs) -> swap::Response {
        self.update(caller, "swap", args)
    }

    pub fn quote(&self, args: &QuoteArgs) -> quote::Response {
        self.query("quote", args)
    }

    pub fn quote_many(&self, args: &[QuoteArgs]) -> quote_many::Response {
        self.query("quote_many", &args.to_vec())
    }

    pub fn open_position(
        &self,
        caller: Principal,
        args: &OpenPositionArgs,
    ) -> open_position::Response {
        self.update(caller, "open_position", args)
    }

    pub fn add_liquidity(
        &self,
        caller: Principal,
        args: &AddLiquidityArgs,
    ) -> add_liquidity::Response {
        self.update(caller, "add_liquidity", args)
    }

    pub fn remove_liquidity(
        &self,
        caller: Principal,
        args: &RemoveLiquidityArgs,
    ) -> remove_liquidity::Response {
        self.update(caller, "remove_liquidity", args)
    }

    pub fn collect_fees(
        &self,
        caller: Principal,
        args: &CollectFeesArgs,
    ) -> collect_fees::Response {
        self.update(caller, "collect_fees", args)
    }

    pub fn pool_view(&self, pool: &Pool) -> PoolView {
        let view: Option<PoolView> = self.query("get_pool", &pool.key);
        view.expect("the pool exists")
    }

    pub fn position(&self, id: u64) -> Option<PositionView> {
        self.query("get_position", &id)
    }

    /// Every pool, in id order.
    pub fn pools(&self) -> Vec<PoolView> {
        self.query("get_pools", &GetPoolsArgs::default())
    }

    /// The open positions of `owner`, in opening order.
    pub fn positions_of(&self, owner: Account) -> Vec<PositionView> {
        let args = GetPositionsArgs {
            owner: wire(owner),
            start_after: None,
            limit: None,
        };
        self.query("get_positions", &args)
    }

    /// Submits one call per argument, `BATCH` at a time, so a round runs many of them, and
    /// returns the replies in order.
    pub fn submit_all<A: CandidType, R: CandidType + serde::de::DeserializeOwned>(
        &self,
        sender: Principal,
        method: &str,
        args: &[A],
    ) -> Vec<R> {
        let mut replies = Vec::with_capacity(args.len());
        for batch in args.chunks(BATCH) {
            let calls: Vec<RawMessageId> = batch
                .iter()
                .map(|arg| self.submit(sender, method, arg))
                .collect();
            replies.extend(calls.into_iter().map(|call| self.outcome(call)));
        }
        replies
    }

    /// Opens one provider position per range, each with `amount0` and `amount1` from the
    /// provider's DEX balance, which must hold them all; returns their numbers.
    pub fn ladder(
        &self,
        pool: &Pool,
        ranges: &[(i32, i32)],
        amount0: u128,
        amount1: u128,
    ) -> Vec<u64> {
        let args: Vec<OpenPositionArgs> = ranges
            .iter()
            .map(|ticks| {
                open_args(
                    pool,
                    *ticks,
                    amounts(amount0, amount1),
                    from_dex(provider()),
                )
            })
            .collect();
        let replies: Vec<open_position::Response> =
            self.submit_all(provider().owner, "open_position", &args);
        replies
            .into_iter()
            .map(|reply| reply.expect("a ladder position failed").position_id)
            .collect()
    }

    /// The DEX's whole state.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot::decode(&self.dex.state_dump()).expect("the state dump does not decode")
    }

    /// The DEX's number for `token`.
    pub fn token_id(&self, token: Token) -> TokenId {
        self.snapshot()
            .token_index
            .into_iter()
            .find(|(ledger, _)| *ledger == token.ledger)
            .map(|(_, id)| id)
            .expect("the token is approved")
    }

    /// The events from number `start` on, with what `pick` takes of each kind it knows.
    pub fn picked_since<T>(&self, start: u64, pick: impl Fn(EventKind) -> Option<T>) -> Vec<T> {
        picked(self.events_since(start), pick)
    }

    /// Runs `call`, which must change nothing: the DEX's state and its event log stay as they
    /// were.
    pub fn changes_nothing<R>(&self, call: impl FnOnce() -> R) -> R {
        let (state, events) = (self.dex.state_dump(), self.event_count());
        let result = call();
        assert_eq!(self.event_count(), events, "the call wrote an event");
        assert!(self.dex.state_dump() == state, "the call changed the state");
        result
    }

    /// Runs `call`, which must move nothing: no fake ledger gets a call, and the DEX's state
    /// and event log stay as they were.
    pub fn moves_nothing<R>(&self, call: impl FnOnce() -> R) -> R {
        let ledgers = [
            self.fake_ledger(self.fake),
            self.fake_ledger(self.fake_other),
        ];
        let calls = |ledgers: &[FakeLedger]| -> Vec<usize> {
            ledgers
                .iter()
                .map(|ledger| ledger.received().len())
                .collect()
        };
        let before = calls(&ledgers);
        let result = self.changes_nothing(call);
        assert_eq!(calls(&ledgers), before, "a ledger was called");
        result
    }

    /// Runs `method` from `sender` as an update call (a query method too, as a replicated
    /// call) and returns its reply and the instructions the DEX ran for it: the cycles it was
    /// charged less the fixed fees of the ingress message, its execution, and `ledger_calls`
    /// ledger calls (`LEDGER_CALL_CYCLES` each, so within about a million).
    pub fn instructions_of<A: CandidType, R: CandidType + serde::de::DeserializeOwned>(
        &self,
        sender: Principal,
        method: &str,
        args: &A,
        ledger_calls: u128,
    ) -> (R, u128) {
        let bytes = candid::encode_one(args)
            .expect("the argument encodes")
            .len()
            + method.len();
        let (reply, cycles) = self.cycles_of(|| self.update(sender, method, args));
        let fixed = INGRESS_CYCLES
            + INGRESS_BYTE_CYCLES * bytes as u128
            + EXECUTION_CYCLES
            + ledger_calls * LEDGER_CALL_CYCLES;
        (reply, cycles.saturating_sub(fixed))
    }

    /// The DEX's cycle balance.
    pub fn cycles(&self) -> u128 {
        self.pic().cycle_balance(self.dex_id())
    }

    /// Runs `call` and returns its result and the cycles it cost the DEX. A round runs first,
    /// so no charge for time that passed before falls inside the measurement.
    pub fn cycles_of<R>(&self, call: impl FnOnce() -> R) -> (R, u128) {
        self.rounds(1);
        let before = self.cycles();
        let result = call();
        (result, before - self.cycles())
    }
}
