//! The property state machine: random sequences of the trading operations on one DEX,
//! through its event log. Deposits and withdrawals, pools at assorted tiers and prices (the
//! ends of the price range included, each first pool seeded with a full range position),
//! positions opened (often several of one owner on one range), liquidity added and removed,
//! fees collected and multi-hop swaps sized to the pools they enter, each paid from the
//! DEX balance or the wallet and delivered to either.
//!
//! After every step: every invariant (ticks and bitmap, pool collateral, active liquidity,
//! books never negative and holding exactly what came in), and no refusal a sound state
//! cannot give. Probe steps check the swap properties on the state reached: a round trip
//! makes no money, more in never gives less out, exact input and exact output agree, and a
//! multi-hop route equals its hops one by one. When a pool cannot give what the hops after it
//! ask for, Uniswap's quoters refuse the way back; the probe accepts that only on proof from
//! independent measures, and checks the hops on both sides of that pool (`way_back_start`).
//! After every sequence: the log rebuilds the live state and re-runs with no divergence.

mod pool_support;

use alloy_primitives::{U160, U256, U512};
use pool_support::dex::{balance_swap, desired, exact_input, exact_output, Dex, STEPS, TOKEN_FEE};
use pool_support::{account, encode_price_sqrt, ledger};
use proptest::prelude::*;
use swapic_dex_core::events::{
    Delivery, DepositReceipt, HopRecord, LiquidityRemoved, RefundReason, Source,
};
use swapic_dex_core::journal::{ErrorText, Purpose};
use swapic_dex_core::math::tick_math::{
    get_sqrt_price_at_tick, MAX_SQRT_PRICE, MAX_TICK, MIN_SQRT_PRICE, MIN_TICK,
};
use swapic_dex_core::ops::{
    self, CollectFeesArgs, CreatePoolFailure, Destination, LiquidityFailure, Quote,
    RemoveLiquidityArgs, SwapArgs, SwapFailure,
};
use swapic_dex_core::pool::{self, HopOutcome, PoolError, StepBudget, SwapAmount};
use swapic_dex_core::route::RouteRequest;
use swapic_dex_core::store::{Overlay, Store, StoreScan};
use swapic_dex_core::types::{Account, PoolId, PositionId, PositionState, TokenId, TransferId};

const TOKENS: u8 = 4;
const ACCOUNTS: u8 = 3;
/// Uniswap v3's tiers. A spacing of 1 has a bitmap word every 256 ticks, so a swap to the
/// edge of the range takes thousands of passes; the extremes and the v3 suites cover it.
const TIERS: [(u32, i32); 3] = [(500, 10), (3_000, 60), (10_000, 200)];
/// Position ranges in tick spacings, around tick zero or the pool's tick; `None` is the full
/// range.
const RANGES: [Option<(i32, i32)>; 6] = [
    Some((-1, 1)),
    Some((-10, 10)),
    Some((-100, 30)),
    Some((5, 50)),
    Some((-60, -5)),
    None,
];
const START_BALANCE: u128 = 1_000_000_000_000_000_000_000_000_000_000;

fn prices() -> [U256; 7] {
    [
        encode_price_sqrt(1, 1),
        encode_price_sqrt(2, 1),
        encode_price_sqrt(1, 3),
        encode_price_sqrt(1_000_000, 1),
        encode_price_sqrt(1, 1_000_000),
        U256::from(MIN_SQRT_PRICE),
        U256::from(MAX_SQRT_PRICE) - U256::from(1u8),
    ]
}

/// Amounts from 1 to 10^28, spread about evenly over their number of digits.
fn amount() -> impl Strategy<Value = u128> {
    (0u32..28).prop_flat_map(|digits| {
        let low = 10u128.pow(digits);
        low..low * 10
    })
}

/// The share of a position's liquidity a removal takes; 100 takes it all and closes the
/// position.
fn percent() -> impl Strategy<Value = u128> {
    prop_oneof![3 => 1..=99u128, 1 => Just(100u128)]
}

/// A swap amount relative to a pool's reserve: `permille` thousandths of it, shifted right
/// by `shift` bits.
fn size() -> impl Strategy<Value = (u32, u128)> {
    (0u32..48, 1..=1_000u128)
}

/// The amount `size` picks for a pool holding `reserve` of the token: at least 1.
fn sized(reserve: u128, (shift, permille): (u32, u128)) -> u128 {
    (reserve / 1_000 * permille)
        .checked_shr(shift)
        .unwrap_or(0)
        .max(1)
}

/// A route as a walk over the pools: its first token, then a pick among the pools to a
/// token not yet visited for each further hop.
fn walk() -> impl Strategy<Value = (u8, Vec<usize>)> {
    (1..=TOKENS, prop::collection::vec(any::<usize>(), 1..=3))
}

#[derive(Clone, Copy, Debug)]
enum Minimums {
    Zero,
    /// Exactly what a dry run says lands: must pass.
    Landed,
    /// One more of token0 than lands: must be refused.
    AboveLanded,
}

#[derive(Clone, Debug)]
enum Step {
    Deposit {
        account: u8,
        token: u8,
        amount: u128,
    },
    Withdraw {
        account: u8,
        token: u8,
        percent: u128,
    },
    SettleWithdrawal {
        pick: usize,
    },
    CreatePool {
        token0: u8,
        token1: u8,
        tier: usize,
        price: usize,
    },
    Open {
        owner: u8,
        pool: usize,
        range: usize,
        at_price: bool,
        amounts: (u128, u128),
        wallet: bool,
    },
    /// Another position of an open position's owner on the same range.
    Reopen {
        position: usize,
        amounts: (u128, u128),
        wallet: bool,
    },
    Add {
        position: usize,
        amounts: (u128, u128),
        wallet: bool,
    },
    Remove {
        position: usize,
        percent: u128,
        minimums: Minimums,
        to_wallet: bool,
    },
    Collect {
        position: usize,
        to_wallet: bool,
    },
    Swap {
        trader: u8,
        walk: (u8, Vec<usize>),
        exact_in: bool,
        size: (u32, u128),
        from_wallet: bool,
        to_wallet: bool,
    },
    Probe {
        trader: u8,
        walk: (u8, Vec<usize>),
        size: (u32, u128),
        more: (u32, u128),
    },
}

fn step() -> impl Strategy<Value = Step> {
    let minimums = prop_oneof![
        Just(Minimums::Zero),
        Just(Minimums::Landed),
        Just(Minimums::AboveLanded)
    ];
    prop_oneof![
        1 => (0..ACCOUNTS, 1..=TOKENS, amount())
            .prop_map(|(account, token, amount)| Step::Deposit { account, token, amount }),
        1 => (0..ACCOUNTS, 1..=TOKENS, 1..=100u128)
            .prop_map(|(account, token, percent)| Step::Withdraw { account, token, percent }),
        1 => any::<usize>().prop_map(|pick| Step::SettleWithdrawal { pick }),
        1 => ((1..=TOKENS, 1..=TOKENS), 0..TIERS.len(), 0..prices().len()).prop_map(
            |((token0, token1), tier, price)| Step::CreatePool { token0, token1, tier, price }
        ),
        4 => (
            (0..ACCOUNTS, any::<usize>()),
            (0..RANGES.len(), any::<bool>()),
            (amount(), amount()),
            any::<bool>(),
        )
            .prop_map(|((owner, pool), (range, at_price), amounts, wallet)| Step::Open {
                owner,
                pool,
                range,
                at_price,
                amounts,
                wallet,
            }),
        2 => (any::<usize>(), (amount(), amount()), any::<bool>())
            .prop_map(|(position, amounts, wallet)| Step::Reopen { position, amounts, wallet }),
        2 => (any::<usize>(), (amount(), amount()), any::<bool>())
            .prop_map(|(position, amounts, wallet)| Step::Add { position, amounts, wallet }),
        3 => (any::<usize>(), percent(), minimums, any::<bool>()).prop_map(
            |(position, percent, minimums, to_wallet)| Step::Remove {
                position,
                percent,
                minimums,
                to_wallet,
            }
        ),
        2 => (any::<usize>(), any::<bool>())
            .prop_map(|(position, to_wallet)| Step::Collect { position, to_wallet }),
        8 => (
            (0..ACCOUNTS, walk()),
            (any::<bool>(), size()),
            (any::<bool>(), any::<bool>()),
        )
            .prop_map(|((trader, walk), (exact_in, size), (from_wallet, to_wallet))| {
                Step::Swap { trader, walk, exact_in, size, from_wallet, to_wallet }
            }),
        3 => (0..ACCOUNTS, walk(), size(), size()).prop_map(|(trader, walk, size, more)| {
            Step::Probe { trader, walk, size, more }
        }),
    ]
}

/// A pool a sequence starts with: a sorted pair, a tier, a price and the amounts of its
/// full range seed position.
#[derive(Clone, Debug)]
struct FirstPool {
    tokens: (u8, u8),
    tier: usize,
    price: usize,
    seed: (u128, u128),
}

fn first_pools() -> impl Strategy<Value = Vec<FirstPool>> {
    let pair = (1..TOKENS).prop_flat_map(|token0| (Just(token0), token0 + 1..=TOKENS));
    let pool = (
        pair,
        0..TIERS.len(),
        0..prices().len(),
        (amount(), amount()),
    )
        .prop_map(|(tokens, tier, price, seed)| FirstPool {
            tokens,
            tier,
            price,
            seed,
        });
    prop::collection::vec(pool, 1..=5)
}

fn pick<T: Copy>(items: &[T], index: usize) -> Option<T> {
    items.get(index.checked_rem(items.len())?).copied()
}

/// What lands of `wanted` from an operation's deliveries: a credit in full, a withdrawal's
/// amount (its fee is paid on top).
fn landed(deliveries: &[Delivery], wanted: TokenId) -> u128 {
    deliveries
        .iter()
        .map(|delivery| match *delivery {
            Delivery::DexBalance { token, amount, .. } if token == wanted => amount,
            Delivery::Wallet { token, amount, .. } if token == wanted => amount,
            _ => 0,
        })
        .sum()
}

/// An exact input route through `tokens` and the pools of `fees`.
fn input_route(tokens: &[u8], fees: &[u32]) -> RouteRequest {
    let hops: Vec<(u8, u32)> = tokens[1..]
        .iter()
        .copied()
        .zip(fees.iter().copied())
        .collect();
    exact_input(tokens[0], &hops)
}

/// The same route, the output amount fixed.
fn output_route(tokens: &[u8], fees: &[u32]) -> RouteRequest {
    let last = tokens.len() - 1;
    let hops: Vec<(u8, u32)> = tokens[..last]
        .iter()
        .copied()
        .zip(fees.iter().copied())
        .collect();
    exact_output(&hops, tokens[last])
}

fn destination(account: Account, to_wallet: bool) -> Destination {
    if to_wallet {
        Destination::Wallet(account)
    } else {
        Destination::DexBalance(account)
    }
}

/// Refusals a sound state gives for amounts the caller chose.
fn refused_liquidity(failure: LiquidityFailure) {
    match failure {
        LiquidityFailure::InsufficientDexBalance { .. }
        | LiquidityFailure::ZeroLiquidity
        | LiquidityFailure::TickLiquidityOverflow { .. }
        | LiquidityFailure::AmountTooLarge => {}
        failure => panic!("a liquidity call refused for {failure:?}"),
    }
}

fn refused_swap(failure: SwapFailure) {
    match failure {
        SwapFailure::InsufficientDexBalance { .. }
        | SwapFailure::NotEnoughLiquidity { .. }
        | SwapFailure::ZeroOutput { .. }
        | SwapFailure::TooMuchRequested { .. }
        | SwapFailure::AmountOutBelowFee { .. }
        | SwapFailure::AmountTooLarge => {}
        failure => panic!("a swap refused for {failure:?}"),
    }
}

fn failed_after_deposit() -> RefundReason {
    RefundReason::OperationFailed {
        error: ErrorText::new("refused"),
    }
}

/// Where the way back of a forward quote can start.
#[derive(Debug, PartialEq, Eq)]
enum WayBack {
    /// The whole route gives the output back.
    Whole,
    /// The pool before hop `from` cannot give what the hops from `from` on ask for: those hops
    /// give the output back, and the hops before them give back what that pool gave.
    From(usize),
    /// The route needs more loop passes than one quote may take.
    TooManySteps,
}

/// A fault planted over the probe's quotes in a test of the probe's own rules: it gets each
/// quote's request, amount and real result, and returns what the probe sees.
type Plant =
    Box<dyn Fn(&RouteRequest, u128, Result<Quote, SwapFailure>) -> Result<Quote, SwapFailure>>;

/// The price limit a swap runs to by default, as in Uniswap's quoters.
fn price_limit(zero_for_one: bool) -> U160 {
    if zero_for_one {
        MIN_SQRT_PRICE + U160::from(1u8)
    } else {
        MAX_SQRT_PRICE - U160::from(1u8)
    }
}

/// Whether less than one unit of output lies between the square root prices `from` and `to`
/// at `liquidity`: token1 when the price falls, token0 when it rises. Exact, no rounding.
fn less_than_one_unit(falling: bool, from: U256, to: U256, liquidity: u128) -> bool {
    let (from, to, liquidity) = (U512::from(from), U512::from(to), U512::from(liquidity));
    let q96 = U512::from(1u8) << 96;
    if falling {
        // L (from - to) / 2^96
        liquidity * (from - to) < q96
    } else {
        // L 2^96 (to - from) / (from to)
        liquidity * q96 * (to - from) < from * to
    }
}

struct Machine {
    dex: Dex,
    pools: Vec<PoolId>,
    /// Every position opened, closed ones included.
    positions: Vec<PositionId>,
    /// Loop passes one probe quote may take: the DEX's own budget, unless a test of the
    /// probe's rules lowers it.
    quote_steps: u32,
    /// A fault planted over the probe's quotes; only the tests of the probe's rules plant one.
    plant: Option<Plant>,
}

impl Machine {
    fn new(first_pools: &[FirstPool]) -> Self {
        let mut machine = Self {
            dex: Dex::new(&TIERS, TOKENS),
            pools: Vec::new(),
            positions: Vec::new(),
            quote_steps: STEPS,
            plant: None,
        };
        for index in 0..ACCOUNTS {
            for token in 1..=TOKENS {
                let id = machine.dex.token(token);
                machine.dex.deposit(account(index), id, START_BALANCE);
            }
        }
        for first in first_pools {
            let (token0, token1) = first.tokens;
            if let Some(pool) = machine.create_pool(token0, token1, first.tier, first.price) {
                let full = machine.range_of(pool, RANGES.len() - 1, false).unwrap();
                machine.open(account(0), pool, full, first.seed, false);
            }
        }
        machine
    }

    fn run(&mut self, step: &Step) {
        match step.clone() {
            Step::Deposit {
                account: index,
                token,
                amount,
            } => {
                let token = self.dex.token(token);
                self.dex.deposit(account(index), token, amount);
            }
            Step::Withdraw {
                account: index,
                token,
                percent,
            } => self.withdraw(account(index), self.dex.token(token), percent),
            Step::SettleWithdrawal { pick } => self.settle_withdrawal(pick),
            Step::CreatePool {
                token0,
                token1,
                tier,
                price,
            } => {
                self.create_pool(token0, token1, tier, price);
            }
            Step::Open {
                owner,
                pool,
                range,
                at_price,
                amounts,
                wallet,
            } => {
                let pool = pick(&self.pools, pool);
                if let Some((pool, range)) =
                    pool.and_then(|pool| Some((pool, self.range_of(pool, range, at_price)?)))
                {
                    self.open(account(owner), pool, range, amounts, wallet);
                }
            }
            Step::Reopen {
                position,
                amounts,
                wallet,
            } => {
                let open: Vec<PositionState> = self
                    .dex
                    .live
                    .scan_positions()
                    .into_iter()
                    .map(|(_, held)| held)
                    .collect();
                if let Some(held) = pick(&open, position) {
                    let range = (held.tick_lower, held.tick_upper);
                    self.open(held.owner, held.pool, range, amounts, wallet);
                }
            }
            Step::Add {
                position,
                amounts,
                wallet,
            } => {
                if let Some(position) = pick(&self.positions, position) {
                    self.add(position, amounts, wallet);
                }
            }
            Step::Remove {
                position,
                percent,
                minimums,
                to_wallet,
            } => {
                if let Some(position) = pick(&self.positions, position) {
                    self.remove(position, percent, minimums, to_wallet);
                }
            }
            Step::Collect {
                position,
                to_wallet,
            } => {
                if let Some(position) = pick(&self.positions, position) {
                    self.collect(position, to_wallet);
                }
            }
            Step::Swap {
                trader,
                walk,
                exact_in,
                size,
                from_wallet,
                to_wallet,
            } => {
                if let Some((tokens, fees)) = self.route(walk) {
                    let reserve = if exact_in {
                        self.reserve(&tokens[..2], fees[0])
                    } else {
                        let last = tokens.len() - 1;
                        self.reserve(&[tokens[last], tokens[last - 1]], fees[last - 1])
                    };
                    let amount = sized(reserve, size);
                    let wallets = (from_wallet, to_wallet);
                    self.swap(account(trader), (&tokens, &fees), exact_in, amount, wallets);
                }
            }
            Step::Probe {
                trader,
                walk,
                size,
                more,
            } => {
                if let Some((tokens, fees)) = self.route(walk) {
                    let reserve = self.reserve(&tokens[..2], fees[0]);
                    let amounts = (sized(reserve, size), sized(reserve, more));
                    self.probe(account(trader), &tokens, &fees, amounts);
                }
            }
        }
        self.dex.check_state();
    }

    fn withdraw(&mut self, account: Account, token: TokenId, percent: u128) {
        let amount = self.dex.balance(account, token) / 100 * percent;
        if amount > TOKEN_FEE {
            self.dex.withdraw(account, token, amount);
        }
    }

    fn settle_withdrawal(&mut self, index: usize) {
        let withdrawals: Vec<TransferId> = self
            .dex
            .live
            .scan_transfers()
            .into_iter()
            .filter(|(_, record)| record.is_withdrawal())
            .map(|(id, _)| id)
            .collect();
        if let Some(transfer) = pick(&withdrawals, index) {
            self.dex.settle_withdrawal(transfer);
        }
    }

    fn create_pool(&mut self, token0: u8, token1: u8, tier: usize, price: usize) -> Option<PoolId> {
        let fee = TIERS[tier].0;
        match self.dex.create_pool(token0, token1, fee, prices()[price]) {
            Ok(pool) => {
                self.pools.push(pool);
                Some(pool)
            }
            Err(
                CreatePoolFailure::TokensOutOfOrderOrEqual { .. }
                | CreatePoolFailure::PoolAlreadyInitialized { .. },
            ) => None,
            Err(failure) => panic!("create pool refused for {failure:?}"),
        }
    }

    /// The range `RANGES[index]` of `pool`, around tick zero or the pool's tick, cut to the
    /// ticks the spacing can use; `None` when nothing is left of it.
    fn range_of(&self, pool: PoolId, index: usize, at_price: bool) -> Option<(i32, i32)> {
        let state = self.dex.pool(pool);
        let spacing = state.tick_spacing.get();
        let (min, max) = (MIN_TICK / spacing * spacing, MAX_TICK / spacing * spacing);
        let Some((lower, upper)) = RANGES[index] else {
            return Some((min, max));
        };
        let center = if at_price {
            state.tick.div_euclid(spacing) * spacing
        } else {
            0
        };
        let lower = (center + lower * spacing).clamp(min, max);
        let upper = (center + upper * spacing).clamp(min, max);
        (lower < upper).then_some((lower, upper))
    }

    /// Deposits `amounts` of the pool's tokens from the wallet of `owner` and runs `op` with
    /// the landed deposits, which it credits in its own commit; if it refuses, they are sent
    /// back, as the canister's wallet flows do.
    fn paid_from_wallet<T>(
        &mut self,
        owner: Account,
        pool: PoolId,
        amounts: (u128, u128),
        op: impl FnOnce(&mut Dex, [Option<DepositReceipt>; 2]) -> Result<T, LiquidityFailure>,
    ) -> Result<T, LiquidityFailure> {
        let wanted = desired(amounts.0, amounts.1);
        let deposits = self
            .dex
            .wallet_deposits(owner, pool, &wanted, Source::Wallet);
        let result = op(&mut self.dex, deposits);
        let landed: Vec<DepositReceipt> = deposits.into_iter().flatten().collect();
        if result.is_err() && !landed.is_empty() {
            let reason = failed_after_deposit();
            let purpose = Purpose::AddLiquidity;
            self.dex.refund_deposits(purpose, reason, &landed).unwrap();
        }
        result
    }

    fn open(
        &mut self,
        owner: Account,
        pool: PoolId,
        range: (i32, i32),
        amounts: (u128, u128),
        wallet: bool,
    ) {
        let desired = desired(amounts.0, amounts.1);
        let result = if wallet {
            self.paid_from_wallet(owner, pool, amounts, |dex, deposits| {
                dex.open_paid(owner, pool, range, desired, Source::Wallet, deposits)
            })
        } else {
            self.dex
                .open(owner, pool, range, desired, Source::DexBalance)
        };
        match result {
            Ok(added) => {
                assert!(added.opened);
                self.positions.push(added.position);
            }
            Err(failure) => refused_liquidity(failure),
        }
    }

    fn add(&mut self, position: PositionId, amounts: (u128, u128), wallet: bool) {
        let Some(held) = self.dex.live.position(position) else {
            let closed = self
                .dex
                .add(account(0), position, desired(1, 1), Source::DexBalance);
            assert_eq!(closed, Err(LiquidityFailure::PositionNotFound(position)));
            return;
        };
        let desired = desired(amounts.0, amounts.1);
        let result = if wallet {
            self.paid_from_wallet(held.owner, held.pool, amounts, |dex, deposits| {
                dex.add_paid(held.owner, position, desired, Source::Wallet, deposits)
            })
        } else {
            self.dex
                .add(held.owner, position, desired, Source::DexBalance)
        };
        if let Err(failure) = result {
            refused_liquidity(failure);
        }
    }

    fn remove(&mut self, position: PositionId, percent: u128, minimums: Minimums, to_wallet: bool) {
        let Some(held) = self.dex.live.position(position) else {
            let closed = self.dex.remove(RemoveLiquidityArgs {
                caller: account(0).owner,
                position,
                liquidity: None,
                amount0_min: 0,
                amount1_min: 0,
                to: Destination::DexBalance(account(0)),
                deadline: None,
            });
            assert_eq!(closed, Err(LiquidityFailure::PositionNotFound(position)));
            return;
        };
        let liquidity = (percent < 100).then(|| (held.liquidity / 100 * percent).max(1));
        let args = RemoveLiquidityArgs {
            caller: held.owner.owner,
            position,
            liquidity,
            amount0_min: 0,
            amount1_min: 0,
            to: destination(held.owner, to_wallet),
            deadline: None,
        };
        let state = self.dex.pool(held.pool);
        let dry = self.dry_remove(&args);
        let deliveries = &dry.deliveries;
        let lands = (
            landed(deliveries, state.token0),
            landed(deliveries, state.token1),
        );
        let (amount0_min, amount1_min) = match minimums {
            Minimums::Zero => (0, 0),
            Minimums::Landed => lands,
            Minimums::AboveLanded => (lands.0 + 1, lands.1),
        };
        let result = self.dex.remove(RemoveLiquidityArgs {
            amount0_min,
            amount1_min,
            ..args
        });
        match (minimums, result) {
            (Minimums::AboveLanded, Err(LiquidityFailure::PriceSlippageCheck { .. })) => {}
            (Minimums::Zero, Ok(removed)) => assert_eq!(removed, dry),
            (Minimums::Landed, Ok(removed)) => {
                assert_eq!(removed.deliveries, dry.deliveries);
                assert_eq!(
                    (removed.amount0, removed.amount1),
                    (dry.amount0, dry.amount1)
                );
            }
            (minimums, result) => panic!("a removal with {minimums:?} minimums: {result:?}"),
        }
    }

    /// What `position` is owed once its fees are brought up to date, on a dry run.
    fn owed(&self, position: PositionId) -> (u128, u128) {
        let mut dry_run = Overlay::new(&self.dex.live);
        pool::modify_liquidity(&mut dry_run, position, 0).unwrap();
        pool::take_owed(&mut dry_run, position).unwrap()
    }

    fn dry_remove(&self, args: &RemoveLiquidityArgs) -> LiquidityRemoved {
        let mut dry_run = Overlay::new(&self.dex.live);
        ops::remove_liquidity(&mut dry_run, args, self.dex.next_commit()).unwrap()
    }

    fn collect(&mut self, position: PositionId, to_wallet: bool) {
        let Some(held) = self.dex.live.position(position) else {
            let closed = self.dex.collect(CollectFeesArgs {
                caller: account(0).owner,
                position,
                to: Destination::DexBalance(account(0)),
            });
            assert_eq!(closed, Err(LiquidityFailure::PositionNotFound(position)));
            return;
        };
        let args = CollectFeesArgs {
            caller: held.owner.owner,
            position,
            to: destination(held.owner, to_wallet),
        };
        // The DEX refuses a collect with nothing owed (audit finding f06), and only then.
        let collected = match self.dex.collect(args) {
            Err(LiquidityFailure::NothingToCollect(refused)) => {
                assert_eq!(refused, position);
                assert_eq!(self.owed(position), (0, 0));
                return;
            }
            collected => collected.unwrap(),
        };
        let state = self.dex.pool(held.pool);
        let deliveries = &collected.deliveries;
        for (token, fees) in [
            (state.token0, collected.fees0),
            (state.token1, collected.fees1),
        ] {
            let fee = if to_wallet && fees > TOKEN_FEE {
                TOKEN_FEE
            } else {
                0
            };
            assert_eq!(landed(deliveries, token), fees - fee);
        }
    }

    /// What the pool between `pair` with `fee` holds of the pair's first token.
    fn reserve(&self, pair: &[u8], fee: u32) -> u128 {
        let (token0, token1) = (ledger(pair[0].min(pair[1])), ledger(pair[0].max(pair[1])));
        let pool = ops::pool_for_key(&self.dex.live, token0, token1, fee).unwrap();
        let state = self.dex.pool(pool);
        if pair[0] < pair[1] {
            state.reserve0
        } else {
            state.reserve1
        }
    }

    /// The tokens and pool fees of a walk from `start`: each pick chooses among the pools
    /// from the last token to one not yet visited, and the walk stops where there is none.
    /// `None` when it has no hop.
    fn route(&self, (start, picks): (u8, Vec<usize>)) -> Option<(Vec<u8>, Vec<u32>)> {
        let mut tokens = vec![start];
        let mut fees = Vec::new();
        for choice in picks {
            let last = TokenId(u32::from(tokens[tokens.len() - 1]) - 1);
            let options: Vec<(u8, u32)> = self
                .pools
                .iter()
                .map(|pool| self.dex.pool(*pool))
                .filter_map(|state| {
                    let next = match (state.token0 == last, state.token1 == last) {
                        (true, _) => state.token1,
                        (_, true) => state.token0,
                        _ => return None,
                    };
                    let next = u8::try_from(next.0 + 1).unwrap();
                    (!tokens.contains(&next)).then_some((next, state.fee.pips()))
                })
                .collect();
            let Some((next, fee)) = pick(&options, choice) else {
                break;
            };
            tokens.push(next);
            fees.push(fee);
        }
        (!fees.is_empty()).then_some((tokens, fees))
    }

    fn swap(
        &mut self,
        trader: Account,
        (tokens, fees): (&[u8], &[u32]),
        exact_in: bool,
        amount: u128,
        (from_wallet, to_wallet): (bool, bool),
    ) {
        let request = if exact_in {
            input_route(tokens, fees)
        } else {
            output_route(tokens, fees)
        };
        let token_in = self.dex.token(tokens[0]);
        let limit = match (exact_in, from_wallet) {
            (true, _) => 0,
            (false, true) => amount.saturating_mul(3).saturating_add(100),
            (false, false) => self.dex.balance(trader, token_in),
        };
        let args = SwapArgs {
            from: trader,
            source: Source::DexBalance,
            to: destination(trader, to_wallet),
            amount,
            limit,
            deadline: None,
            deposit: None,
        };
        let result = if from_wallet {
            let deposited = if exact_in { amount } else { limit };
            let deposit = self.dex.receipt(trader, token_in, deposited);
            let wallet = SwapArgs {
                source: Source::Wallet,
                deposit: Some(deposit),
                ..args
            };
            let result = self.dex.swap(&request, wallet);
            if result.is_err() {
                let reason = failed_after_deposit();
                self.dex
                    .refund_deposits(Purpose::Swap, reason, &[deposit])
                    .unwrap();
            }
            result
        } else {
            self.dex.swap(&request, args)
        };
        match result {
            Ok(swapped) => {
                assert_eq!(swapped.hops.len(), tokens.len() - 1);
                let delivered = std::slice::from_ref(&swapped.delivery);
                assert_eq!(landed(delivered, swapped.token_out), swapped.amount_out);
                if exact_in {
                    assert_eq!(swapped.amount_in, amount);
                    assert!(swapped.amount_out > 0);
                } else {
                    assert_eq!(swapped.amount_out, amount);
                    assert!(swapped.amount_in > 0 && swapped.amount_in <= limit);
                }
            }
            Err(failure) => refused_swap(failure),
        }
    }

    /// A quote as the probe sees it: the DEX's own, with this machine's step budget, through
    /// the fault a test of the probe's rules plants over it.
    fn quote(&self, request: &RouteRequest, amount: u128) -> Result<Quote, SwapFailure> {
        let route = self.dex.route(request);
        let mut budget = StepBudget::new(self.quote_steps);
        let quoted = ops::quote(&self.dex.live, &route, amount, &mut budget);
        match &self.plant {
            Some(plant) => plant(request, amount, quoted),
            None => quoted,
        }
    }

    /// The swap properties on the state reached, nothing written.
    fn probe(&self, trader: Account, tokens: &[u8], fees: &[u32], (amount, more): (u128, u128)) {
        let forward = input_route(tokens, fees);
        let Ok(quoted) = self.quote(&forward, amount) else {
            return;
        };
        assert_eq!(quoted.amount_in, amount);
        self.input_hop_by_hop(tokens, fees, &quoted);
        if let Ok(bigger) = self.quote(&forward, amount + more) {
            assert!(
                bigger.amount_out >= quoted.amount_out,
                "more in gave less out"
            );
        }
        self.way_back(tokens, fees, &quoted.hops, more);
        self.round_trip(trader, tokens, fees, amount);
    }

    /// Exact output of what the forward hops `hops` gave agrees with exact input, from where
    /// its way back can start. Before that, the hops up to the pool that refused give back what
    /// that pool gave, checked the same way (rule 3).
    fn way_back(&self, tokens: &[u8], fees: &[u32], hops: &[HopRecord], more: u128) {
        let amount_out = hops[hops.len() - 1].amount_out;
        match self.way_back_start(tokens, fees, hops, more) {
            WayBack::Whole => self.exact_output_agrees(tokens, fees, amount_out, more),
            WayBack::From(from) => {
                self.way_back(&tokens[..=from], &fees[..from], &hops[..from], more);
                self.exact_output_agrees(&tokens[from..], &fees[from..], amount_out, more);
            }
            WayBack::TooManySteps => {}
        }
    }

    /// Where the way back of the forward hops `hops` can start.
    ///
    /// Exact output of what an exact input gives may cost more than that input: when the
    /// output's rounding equals a whole step's, the output side takes the whole step, and at
    /// an extreme price that step can cost far more. The hops after a pool may then ask it for
    /// more than it can give. Uniswap's quoters refuse that way back, and so does the engine:
    /// with `NotEnoughLiquidity` for that pool, or with `AmountTooLarge` when the input needed
    /// passes the most the pool takes (v4 reverts with `SafeCastOverflow` there). The way back
    /// then starts after that pool, once independent measures prove the refusal: the pool
    /// cannot give what it is asked for (rules 1 and 4), the extra comes from one later hop's
    /// whole-step rounding (rule 2), and more out is refused too (rule 5). A route quote shares
    /// one step budget, so `TooManySteps` stands only when the hops alone add up past it (rule
    /// 6). Anything else panics.
    fn way_back_start(
        &self,
        tokens: &[u8],
        fees: &[u32],
        hops: &[HopRecord],
        more: u128,
    ) -> WayBack {
        let amount_out = hops[hops.len() - 1].amount_out;
        let backward = output_route(tokens, fees);
        let refused = match self.quote(&backward, amount_out) {
            Ok(_) => return WayBack::Whole,
            Err(SwapFailure::TooManySteps { limit }) => {
                self.too_many_steps(hops, limit);
                return WayBack::TooManySteps;
            }
            Err(refused) => refused,
        };
        // From the last hop back: what each hop is asked for and its exact output alone, up to
        // the hop that refuses.
        let mut asks = vec![0; hops.len()];
        let mut backs = vec![None; hops.len()];
        let mut asked = amount_out;
        for (hop, given) in hops.iter().enumerate().rev() {
            asks[hop] = asked;
            let single = exact_output(&[(tokens[hop], fees[hop])], tokens[hop + 1]);
            let failure = match self.quote(&single, asked) {
                Ok(alone) => {
                    assert_eq!(alone.amount_out, asked);
                    backs[hop] = Some(alone.hops[0]);
                    asked = alone.amount_in;
                    continue;
                }
                Err(failure) => failure,
            };
            assert_eq!(
                failure, refused,
                "pool {:?} alone refuses otherwise",
                given.pool
            );
            self.cannot_give(given, asked, &failure);
            self.whole_step(hop, hops, &asks, &backs);
            // Its pool can give what it gave.
            let again = self.quote(&single, given.amount_out).unwrap();
            assert_eq!(again.amount_out, given.amount_out);
            // Rule 5: asked for more, the route and the pool refuse too.
            assert!(
                self.quote(&backward, amount_out.saturating_add(more))
                    .is_err(),
                "the route refused {amount_out}, but gives more"
            );
            assert_eq!(
                self.quote(&single, asked.saturating_add(more)),
                Err(failure),
                "pool {:?} refused {asked}, but not more",
                given.pool
            );
            return WayBack::From(hop + 1);
        }
        panic!("the way back refused for {refused:?}, but each hop gives what it is asked for");
    }

    /// Rules 1 and 4: the pool of `hop` cannot give `asked`, measured alone. Swapping the
    /// largest input it takes (its reserve of the input token may not pass `u128`) gives less
    /// than `asked`. When that swap reaches the price limit, what it gives is the most the
    /// pool has, and the refusal must be `NotEnoughLiquidity`. When it stops before, the input
    /// `asked` needs passes the largest, and the refusal must be `AmountTooLarge`.
    fn cannot_give(&self, hop: &HopRecord, asked: u128, failure: &SwapFailure) {
        let state = self.dex.pool(hop.pool);
        let held = if hop.zero_for_one {
            state.reserve0
        } else {
            state.reserve1
        };
        let largest = SwapAmount::ExactIn(u128::MAX - held);
        let most = self
            .pool_swap(hop, largest, None, STEPS)
            .unwrap_or_else(|error| {
                panic!("pool {:?} refused its largest input: {error:?}", hop.pool)
            });
        assert!(
            most.amount_out < asked,
            "pool {:?} refused {asked}, but gives {} for the largest input it takes",
            hop.pool,
            most.amount_out
        );
        let reaches = most.sqrt_price_after == price_limit(hop.zero_for_one);
        let expected = if reaches {
            SwapFailure::NotEnoughLiquidity { pool: hop.pool }
        } else {
            SwapFailure::AmountTooLarge
        };
        let how = if reaches { "reaches" } else { "stops before" };
        assert_eq!(
            *failure, expected,
            "the largest input {how} the price limit"
        );
    }

    /// Rule 2: the hops after pool `k` ask it for more than it gave only through one later
    /// hop's whole-step rounding. That hop, `j`, is the first after `k` that is asked no more
    /// than it gave, and it must be asked exactly what it gave. Its forward exact input stopped
    /// less than one unit of output short of its step's end, its exact output ends exactly at
    /// that end, and swapping it to that end costs exactly what the exact output asks and gives
    /// exactly what it gave. So the extra is exactly the rest of that one step, carried back
    /// hop by hop.
    fn whole_step(&self, k: usize, hops: &[HopRecord], asks: &[u128], backs: &[Option<HopRecord>]) {
        assert!(
            asks[k] > hops[k].amount_out,
            "the hops after pool {:?} ask for no more than it gave",
            hops[k].pool
        );
        // The last hop is asked for its own output.
        let j = (k + 1..hops.len())
            .find(|&j| asks[j] <= hops[j].amount_out)
            .unwrap();
        let (forward, back) = (hops[j], backs[j].unwrap());
        let not = format!("the extra from hop {j} is not the whole-step rounding");
        assert_eq!(
            asks[j], forward.amount_out,
            "{not}: asked less than it gave"
        );
        let end = self.step_end(&forward);
        let stopped = forward.sqrt_price_after;
        let short = if forward.zero_for_one {
            stopped > end
        } else {
            stopped < end
        };
        assert!(
            short,
            "{not}: its exact input did not stop short of its step's end"
        );
        assert!(
            less_than_one_unit(forward.zero_for_one, stopped, end, forward.liquidity_after),
            "{not}: its exact input stopped a unit or more short of its step's end"
        );
        assert_eq!(
            back.sqrt_price_after, end,
            "{not}: its exact output ends elsewhere"
        );
        let to_end = SwapAmount::ExactIn(u128::MAX);
        let to_end = self
            .pool_swap(&forward, to_end, Some(U160::from(end)), STEPS)
            .unwrap();
        assert_eq!(U256::from(to_end.sqrt_price_after), end);
        assert_eq!(
            (to_end.amount_in, to_end.amount_out),
            (back.amount_in, forward.amount_out),
            "{not}: its exact output costs other than the swap to its step's end"
        );
    }

    /// Where the step a hop's swap stopped in ends, worked out from the pool's tick records as
    /// the swap loop picks a step's target: the next initialized tick from where it stopped, in
    /// its direction and within one bitmap word of 256 spacings (else that word's edge), or
    /// its price limit, whichever comes first.
    fn step_end(&self, hop: &HopRecord) -> U256 {
        let spacing = self.dex.pool(hop.pool).tick_spacing.get();
        let falling = hop.zero_for_one;
        let compressed = hop.tick_after.div_euclid(spacing) + i32::from(!falling);
        let word = compressed.div_euclid(256) * 256;
        let initialized = |at: i32| {
            self.dex
                .live
                .tick(hop.pool, at * spacing)
                .is_some_and(|info| info.liquidity_gross > 0)
        };
        let next = if falling {
            (word..=compressed)
                .rev()
                .find(|&at| initialized(at))
                .unwrap_or(word)
        } else {
            (compressed..word + 256)
                .find(|&at| initialized(at))
                .unwrap_or(word + 255)
        };
        let tick = (next * spacing).clamp(MIN_TICK, MAX_TICK);
        let end = U256::from(get_sqrt_price_at_tick(tick).unwrap());
        let limit = U256::from(price_limit(falling));
        if falling {
            end.max(limit)
        } else {
            end.min(limit)
        }
    }

    /// Rule 6: a route quote shares one step budget, so a way back refused with
    /// `TooManySteps` must need more loop passes than one quote may take. Measured alone from
    /// the last hop back, each hop swapped for what the hops after it ask, the passes add up
    /// past the budget before any pool stops short of what it is asked for.
    fn too_many_steps(&self, hops: &[HopRecord], limit: u32) {
        assert_eq!(limit, self.quote_steps, "TooManySteps names another budget");
        let mut asked = hops[hops.len() - 1].amount_out;
        let mut steps = 0u32;
        for hop in hops.iter().rev() {
            let alone = match self.pool_swap(hop, SwapAmount::ExactOut(asked), None, limit) {
                Ok(alone) => alone,
                // That hop alone needs more passes than the budget.
                Err(PoolError::TooManySteps { .. }) => return,
                Err(error) => panic!("TooManySteps, but pool {:?} refuses: {error:?}", hop.pool),
            };
            steps = steps.saturating_add(alone.steps);
            if steps > limit {
                return;
            }
            assert!(
                alone.filled,
                "TooManySteps, but pool {:?} stops short first",
                hop.pool
            );
            asked = alone.amount_in;
        }
        panic!("TooManySteps, but the hops take only {steps} of {limit} loop passes");
    }

    /// The pool of `hop` swapped alone on a scratch copy of the live state, with a budget of
    /// `budget` loop passes: an independent measure for the probe's rules. No route runs
    /// around it, so a swap its price limit stops is not refused.
    fn pool_swap(
        &self,
        hop: &HopRecord,
        amount: SwapAmount,
        limit: Option<U160>,
        budget: u32,
    ) -> Result<HopOutcome, PoolError> {
        let mut scratch = Overlay::new(&self.dex.live);
        let divisor = self.dex.live.config().protocol_fee_divisor;
        let mut budget = StepBudget::new(budget);
        pool::swap(
            &mut scratch,
            hop.pool,
            hop.zero_for_one,
            amount,
            limit,
            divisor,
            &mut budget,
        )
    }

    /// Exact output of `amount_out` through `tokens`: it gives exactly that, equals its hops
    /// one by one, buys at least that output with what it asks for, and asking for more out
    /// never needs less in.
    fn exact_output_agrees(&self, tokens: &[u8], fees: &[u32], amount_out: u128, more: u128) {
        let backward = output_route(tokens, fees);
        let needed = self.quote(&backward, amount_out).unwrap();
        assert_eq!(needed.amount_out, amount_out);
        self.output_hop_by_hop(tokens, fees, &needed);
        let forward = input_route(tokens, fees);
        let again = self.quote(&forward, needed.amount_in).unwrap();
        assert!(
            again.amount_out >= amount_out,
            "exact in and exact out disagree"
        );
        if let Ok(larger) = self.quote(&backward, amount_out + more) {
            assert!(
                larger.amount_in >= needed.amount_in,
                "more out needed less in"
            );
        }
    }

    /// Each hop of an exact input route equals that hop quoted alone on what the hop before
    /// it gave.
    fn input_hop_by_hop(&self, tokens: &[u8], fees: &[u32], whole: &Quote) {
        assert_eq!(whole.hops.len(), fees.len());
        let mut carried = whole.amount_in;
        for ((pair, fee), record) in tokens.windows(2).zip(fees).zip(&whole.hops) {
            let single = exact_input(pair[0], &[(pair[1], *fee)]);
            let hop = self.quote(&single, carried).unwrap();
            assert_eq!(hop.hops, vec![*record]);
            carried = hop.amount_out;
        }
        assert_eq!(carried, whole.amount_out);
    }

    /// Each hop of an exact output route equals that hop quoted alone, from the last hop
    /// back, for what the hop after it needs.
    fn output_hop_by_hop(&self, tokens: &[u8], fees: &[u32], whole: &Quote) {
        assert_eq!(whole.hops.len(), fees.len());
        let mut carried = whole.amount_out;
        for ((pair, fee), record) in tokens.windows(2).zip(fees).zip(&whole.hops).rev() {
            let single = exact_output(&[(pair[0], *fee)], pair[1]);
            let hop = self.quote(&single, carried).unwrap();
            assert_eq!(hop.hops, vec![*record]);
            carried = hop.amount_in;
        }
        assert_eq!(carried, whole.amount_in);
    }

    /// No free money: `amount` in, the whole output back the same way, at most `amount`
    /// returns.
    fn round_trip(&self, trader: Account, tokens: &[u8], fees: &[u32], amount: u128) {
        let mut dex = self.dex.clone();
        let there = input_route(tokens, fees);
        let Ok(went) = dex.swap(&there, balance_swap(trader, amount, 0)) else {
            return;
        };
        let back_tokens: Vec<u8> = tokens.iter().rev().copied().collect();
        let back_fees: Vec<u32> = fees.iter().rev().copied().collect();
        let back = input_route(&back_tokens, &back_fees);
        match dex.swap(&back, balance_swap(trader, went.amount_out, 0)) {
            Ok(came) => assert!(came.amount_out <= amount, "a round trip made money"),
            Err(SwapFailure::ZeroOutput { .. } | SwapFailure::NotEnoughLiquidity { .. }) => {}
            Err(failure) => panic!("the way back refused for {failure:?}"),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn random_operations_keep_every_invariant(
        first_pools in first_pools(),
        steps in prop::collection::vec(step(), 4..=32),
    ) {
        let mut machine = Machine::new(&first_pools);
        for step in &steps {
            machine.run(step);
        }
        machine.dex.check();
    }
}

/// The extra output the tests of the probe's rules ask for, beyond what was given.
const MORE: u128 = 1_000;

/// The first sequence the random cases found, shrunk. Its sixth step probes the route
/// `DRAINED` with `DRAINED_IN` of token 2.
fn drained_pool_case() -> (Vec<FirstPool>, Vec<Step>) {
    let first_pools = vec![
        FirstPool {
            tokens: (1, 3),
            tier: 0,
            price: 3,
            seed: (535, 722_000),
        },
        FirstPool {
            tokens: (1, 2),
            tier: 0,
            price: 3,
            seed: (195_867, 197_180_114_723),
        },
        FirstPool {
            tokens: (3, 4),
            tier: 1,
            price: 0,
            seed: (74_375_710, 910_881),
        },
    ];
    let steps = vec![
        Step::Swap {
            trader: 0,
            walk: (1, vec![17203320366143255124, 17559437699383901467]),
            exact_in: false,
            size: (34, 429),
            from_wallet: false,
            to_wallet: true,
        },
        Step::Remove {
            position: 13177280649296010566,
            percent: 88,
            minimums: Minimums::Zero,
            to_wallet: true,
        },
        Step::Swap {
            trader: 0,
            walk: (1, vec![12108115258384996659, 13473908537675625232]),
            exact_in: true,
            size: (16, 672),
            from_wallet: true,
            to_wallet: false,
        },
        Step::Open {
            owner: 1,
            pool: 3654853566951929713,
            range: 3,
            at_price: false,
            amounts: (
                540_439_999_373_692_209_114,
                16_307_703_186_059_069_194_640_785,
            ),
            wallet: true,
        },
        Step::Swap {
            trader: 1,
            walk: (2, vec![5040180720028714754]),
            exact_in: true,
            size: (42, 923),
            from_wallet: false,
            to_wallet: true,
        },
        Step::Probe {
            trader: 1,
            walk: (
                2,
                vec![
                    3564540950714904619,
                    3916225524697357361,
                    7132207931197486343,
                ],
            ),
            size: (21, 541),
            more: (29, 860),
        },
        Step::Probe {
            trader: 2,
            walk: (3, vec![5827428156626933907]),
            size: (26, 822),
            more: (2, 909),
        },
        Step::Swap {
            trader: 2,
            walk: (2, vec![13940397793978865276]),
            exact_in: false,
            size: (19, 692),
            from_wallet: false,
            to_wallet: true,
        },
        Step::Withdraw {
            account: 0,
            token: 4,
            percent: 80,
        },
        Step::Swap {
            trader: 2,
            walk: (1, vec![12395391996831453117, 4384687420482770597]),
            exact_in: false,
            size: (35, 932),
            from_wallet: false,
            to_wallet: true,
        },
        Step::Add {
            position: 18054622082064010695,
            amounts: (79_821_153_070_754_492_102_697, 54_632_652),
            wallet: false,
        },
        Step::Remove {
            position: 2786691599949118843,
            percent: 68,
            minimums: Minimums::AboveLanded,
            to_wallet: true,
        },
        Step::Collect {
            position: 12434067931790678036,
            to_wallet: false,
        },
    ];
    (first_pools, steps)
}

/// Token 2 to 1 in pool 1, 1 to 3 in pool 0, 3 to 4 in pool 2.
const DRAINED: ([u8; 4], [u32; 3]) = ([2, 1, 3, 4], [500, 500, 3_000]);
const DRAINED_IN: u128 = 4_206_880_294_637_639_013;

/// The second sequence the random cases found, shrunk. Its tenth step probes the route
/// `PAST_U128` with `PAST_U128_IN` of token 4.
fn past_u128_case() -> (Vec<FirstPool>, Vec<Step>) {
    let first_pools = vec![
        FirstPool {
            tokens: (1, 2),
            tier: 0,
            price: 5,
            seed: (
                18_444_206_286_197_125_839,
                5_417_385_317_864_343_716_350_150_202,
            ),
        },
        FirstPool {
            tokens: (3, 4),
            tier: 0,
            price: 1,
            seed: (136_504_977_681_459, 59_781_615_916_192_742_341_342_547),
        },
        FirstPool {
            tokens: (1, 2),
            tier: 2,
            price: 3,
            seed: (2_574_731_408, 31_047_961_037_603),
        },
        FirstPool {
            tokens: (2, 4),
            tier: 0,
            price: 0,
            seed: (
                92_968_601_992_487_368_614_408,
                4_729_976_630_266_694_528_674,
            ),
        },
    ];
    let steps = vec![
        Step::Open {
            owner: 0,
            pool: 7773899316089557822,
            range: 1,
            at_price: false,
            amounts: (381_872_075_173_865_205_762_408_653, 616_837_554_108_599),
            wallet: true,
        },
        Step::Reopen {
            position: 17219424540874596319,
            amounts: (542_096_201_617_423, 5_228_902_289_816),
            wallet: true,
        },
        Step::Open {
            owner: 0,
            pool: 9123142006638185747,
            range: 4,
            at_price: true,
            amounts: (
                7_314_305_829_754_805_122_952_918_466,
                879_120_386_451_249_524_802_411,
            ),
            wallet: true,
        },
        Step::Open {
            owner: 0,
            pool: 1380922953350554209,
            range: 4,
            at_price: true,
            amounts: (4_989_485_766_996_317_346_687_443, 689_159),
            wallet: true,
        },
        Step::Reopen {
            position: 3122315557186837313,
            amounts: (564, 5_098_343_737_678_704_878_817_093_342),
            wallet: true,
        },
        Step::Open {
            owner: 0,
            pool: 17890922029369312733,
            range: 5,
            at_price: false,
            amounts: (
                9_228_882_422_520_338_886_005_381,
                8_469_576_280_680_606_152_438,
            ),
            wallet: true,
        },
        Step::Open {
            owner: 1,
            pool: 13956667252574080109,
            range: 1,
            at_price: true,
            amounts: (752_052_459_873_401_701_717, 33_304_603_951_613_049_752),
            wallet: true,
        },
        Step::Remove {
            position: 8791385538688861298,
            percent: 87,
            minimums: Minimums::Landed,
            to_wallet: false,
        },
        Step::Remove {
            position: 16700430139920454820,
            percent: 33,
            minimums: Minimums::Zero,
            to_wallet: true,
        },
        Step::Probe {
            trader: 0,
            walk: (
                4,
                vec![
                    3430977917775627565,
                    5025439592746898455,
                    13851453397870273713,
                ],
            ),
            size: (6, 758),
            more: (29, 471),
        },
    ];
    (first_pools, steps)
}

/// Token 4 to 2 in pool 3, 2 to 1 in pool 2.
const PAST_U128: ([u8; 3], [u32; 2]) = ([4, 2, 1], [500, 10_000]);
const PAST_U128_IN: u128 = 10_419_364_762_924_900_310_609;

/// The machine of `case` run up to its step `probe`, and the forward quote of `amount` through
/// `tokens` and `fees` there.
fn at_probe(
    (first_pools, steps): &(Vec<FirstPool>, Vec<Step>),
    probe: usize,
    (tokens, fees): (&[u8], &[u32]),
    amount: u128,
) -> (Machine, Quote) {
    let mut machine = Machine::new(first_pools);
    for step in &steps[..probe] {
        machine.run(step);
    }
    let quoted = machine.quote(&input_route(tokens, fees), amount).unwrap();
    (machine, quoted)
}

fn at_drained_probe() -> (Machine, Quote) {
    let (tokens, fees) = DRAINED;
    at_probe(&drained_pool_case(), 5, (&tokens, &fees), DRAINED_IN)
}

fn at_past_u128_probe() -> (Machine, Quote) {
    let (tokens, fees) = PAST_U128;
    at_probe(&past_u128_case(), 9, (&tokens, &fees), PAST_U128_IN)
}

/// The probe of the first case. Pool 1 (tokens 1 and 2, liquidity 195,867,000)
/// gives 10,577 of token 1 for the probe's 4,206,880,294,637,639,013 of token 2: all it can
/// give, even at the price limit. Pool 0 (tokens 1 and 3, liquidity 722) turns them into
/// 721,899 of token 3 and stops 0.7 of a unit of token 3 short of its last step's end. Rounded
/// down, the whole step gives the same 721,899, so the exact output of 721,899 takes the whole
/// step and costs 10,728 of token 1. The probe's way back then asks pool 1 for 10,728, which it
/// refuses with `NotEnoughLiquidity`, as Uniswap's quoters do: v4's Pool library gives the same
/// amounts on these pools, and v4's `V4Quoter` and v3's `QuoterV2` revert when a pool gives
/// less than the exact output asked.
#[test]
fn a_drained_pool_refuses_the_costlier_way_back() {
    let (tokens, fees) = DRAINED;
    let (mut machine, quoted) = at_drained_probe();
    let gave: Vec<u128> = quoted.hops.iter().map(|hop| hop.amount_out).collect();
    assert_eq!(gave, [10_577, 721_899, 94_946]);
    let rest = output_route(&tokens[1..], &fees[1..]);
    assert_eq!(machine.dex.quote(&rest, 94_946).unwrap().amount_in, 10_728);
    let pool1 = exact_output(&[(2, 500)], 1);
    assert_eq!(
        machine.dex.quote(&pool1, 10_577).unwrap().amount_out,
        10_577
    );
    let refused = SwapFailure::NotEnoughLiquidity { pool: PoolId(1) };
    assert_eq!(machine.dex.quote(&pool1, 10_728), Err(refused.clone()));
    assert_eq!(
        machine.dex.quote(&output_route(&tokens, &fees), 94_946),
        Err(refused)
    );
    // The probe proves the refusal and checks the way back from pool 0 on.
    let start = machine.way_back_start(&tokens, &fees, &quoted.hops, MORE);
    assert_eq!(start, WayBack::From(1));
    let (_, steps) = drained_pool_case();
    for step in &steps[5..] {
        machine.run(step);
    }
    machine.dex.check();
}

/// The probe of the second case. Pool 3 (tokens 2 and 4) gives
/// 580,614,933,675,101,682,323 of token 2 for the probe's 10,419,364,762,924,900,310,609 of
/// token 4, of the 614,896,961,934,670,288,755 it holds. Pool 2 (tokens 1 and 2, liquidity
/// 20,802,133,907) turns them into 20,802,129 of token 1 and stops 0.59 of a unit of token 1
/// short of its last step's end at tick 511,800, so the exact output of 20,802,129 takes the
/// whole step and costs 2,725,918,323,077,056,057,350 of token 2. Pool 3 cannot give that, and
/// on the way to its price limit its input passes `u128`: the way back is refused with
/// `AmountTooLarge`. v4's Pool library gives the same amounts and reverts that last swap with
/// `SafeCastOverflow`.
#[test]
fn a_drained_pool_refuses_a_way_back_past_u128() {
    let (tokens, fees) = PAST_U128;
    let (mut machine, quoted) = at_past_u128_probe();
    let gave: Vec<u128> = quoted.hops.iter().map(|hop| hop.amount_out).collect();
    assert_eq!(gave, [580_614_933_675_101_682_323, 20_802_129]);
    let pool2 = exact_output(&[(2, 10_000)], 1);
    let asked = machine.dex.quote(&pool2, 20_802_129).unwrap().amount_in;
    assert_eq!(asked, 2_725_918_323_077_056_057_350);
    let pool3 = exact_output(&[(4, 500)], 2);
    assert_eq!(
        machine.dex.quote(&pool3, asked),
        Err(SwapFailure::AmountTooLarge)
    );
    assert_eq!(
        machine.dex.quote(&output_route(&tokens, &fees), 20_802_129),
        Err(SwapFailure::AmountTooLarge)
    );
    // The probe proves the refusal and checks the way back from pool 2 on.
    let start = machine.way_back_start(&tokens, &fees, &quoted.hops, MORE);
    assert_eq!(start, WayBack::From(1));
    let (_, steps) = past_u128_case();
    for step in &steps[9..] {
        machine.run(step);
    }
    machine.dex.check();
}

/// Two deep pools at price 1: tokens 1 and 2 (pool 0), tokens 2 and 3 (pool 1).
fn deep_pools() -> Machine {
    let seed = (10u128.pow(24), 10u128.pow(24));
    Machine::new(&[
        FirstPool {
            tokens: (1, 2),
            tier: 0,
            price: 0,
            seed,
        },
        FirstPool {
            tokens: (2, 3),
            tier: 0,
            price: 0,
            seed,
        },
    ])
}

/// Token 1 to 2 in pool 0, 2 to 3 in pool 1.
const DEEP: ([u8; 3], [u32; 2]) = ([1, 2, 3], [500, 500]);
const DEEP_IN: u128 = 1_000_000_000_000_000_000;

/// Without a planted fault, the deep pools give the way back.
#[test]
fn the_deep_pools_give_the_way_back() {
    let (tokens, fees) = DEEP;
    let machine = deep_pools();
    let quoted = machine
        .quote(&input_route(&tokens, &fees), DEEP_IN)
        .unwrap();
    let start = machine.way_back_start(&tokens, &fees, &quoted.hops, MORE);
    assert_eq!(start, WayBack::Whole);
    machine.probe(account(0), &tokens, &fees, (DEEP_IN, MORE));
}

/// Rule 1 catches a planted refusal of a deep pool. A deep pool of tokens 1 and 4 feeds the
/// first case's pool 0 the same 10,577 of token 1, so pool 0's whole step asks it for
/// 10,728: more than it gave, which it gives easily. Planted, the route and the deep pool
/// alone refuse that with `NotEnoughLiquidity`, which `asked > given` alone would accept;
/// measured alone, the deep pool gives far more.
#[test]
#[should_panic(expected = "for the largest input it takes")]
fn the_probe_catches_a_refused_deep_pool() {
    let (mut machine, _) = at_drained_probe();
    let deep = machine.create_pool(1, 4, 2, 0).unwrap();
    let full = machine.range_of(deep, RANGES.len() - 1, false).unwrap();
    let seed = (10u128.pow(24), 10u128.pow(24));
    machine.open(account(0), deep, full, seed, false);
    let (tokens, fees) = ([4, 1, 3], [10_000, 500]);
    let into_pool0 = input_route(&tokens[..2], &fees[..1]);
    let amount = (10_577..20_000)
        .find(|&amount| machine.quote(&into_pool0, amount).unwrap().amount_out == 10_577)
        .unwrap();
    let quoted = machine.quote(&input_route(&tokens, &fees), amount).unwrap();
    assert_eq!(quoted.hops[1].amount_out, 721_899);
    let rest = output_route(&tokens[1..], &fees[1..]);
    assert_eq!(machine.quote(&rest, 721_899).unwrap().amount_in, 10_728);
    let start = machine.way_back_start(&tokens, &fees, &quoted.hops, MORE);
    assert_eq!(start, WayBack::Whole);
    let (backward, alone) = (
        output_route(&tokens, &fees),
        exact_output(&[(4, 10_000)], 1),
    );
    let refusal = SwapFailure::NotEnoughLiquidity { pool: deep };
    machine.plant = Some(Box::new(move |request, _, real| {
        if *request == backward || *request == alone {
            Err(refusal.clone())
        } else {
            real
        }
    }));
    machine.probe(account(0), &tokens, &fees, (amount, MORE));
}

/// Rule 2 catches a planted overcharge in a later hop: pool 2's exact output of what it gave
/// is said to cost 10 more. That pushes up what pool 0 and then pool 1 are asked for, and
/// pool 1 really refuses it, but the extra is not a whole-step rounding.
#[test]
#[should_panic(expected = "is not the whole-step rounding")]
fn the_probe_catches_an_overpriced_later_hop() {
    let (tokens, fees) = DRAINED;
    let (mut machine, _) = at_drained_probe();
    let pool2 = exact_output(&[(3, 3_000)], 4);
    machine.plant = Some(Box::new(move |request, amount, real| {
        if *request == pool2 && amount == 94_946 {
            real.map(|mut quote| {
                quote.amount_in += 10;
                quote.hops[0].amount_in += 10;
                quote
            })
        } else {
            real
        }
    }));
    machine.probe(account(0), &tokens, &fees, (DRAINED_IN, MORE));
}

/// Rule 3 checks the hops before a refusal: a planted way back of more than pool 1 gave, said
/// to cost 1, is seen only by the check of the hops up to pool 1.
#[test]
#[should_panic(expected = "more out needed less in")]
fn the_probe_checks_the_hops_before_a_refusal() {
    let (tokens, fees) = DRAINED;
    let (mut machine, _) = at_drained_probe();
    let pool1 = output_route(&tokens[..2], &fees[..1]);
    machine.plant = Some(Box::new(move |request, amount, real| {
        if *request == pool1 && amount == 10_577 + MORE {
            Ok(Quote {
                amount_in: 1,
                amount_out: amount,
                hops: Vec::new(),
            })
        } else {
            real
        }
    }));
    machine.probe(account(0), &tokens, &fees, (DRAINED_IN, MORE));
}

/// Rule 4 catches a planted `AmountTooLarge` where pool 1 reaches its price limit: the input
/// to the limit fits, so the refusal must be `NotEnoughLiquidity`.
#[test]
#[should_panic(expected = "the largest input reaches the price limit")]
fn the_probe_catches_amount_too_large_within_reach() {
    let (tokens, fees) = DRAINED;
    let (mut machine, _) = at_drained_probe();
    let (backward, pool1) = (output_route(&tokens, &fees), exact_output(&[(2, 500)], 1));
    machine.plant = Some(Box::new(move |request, _, real| match real {
        Err(SwapFailure::NotEnoughLiquidity { .. })
            if *request == backward || *request == pool1 =>
        {
            Err(SwapFailure::AmountTooLarge)
        }
        real => real,
    }));
    machine.probe(account(0), &tokens, &fees, (DRAINED_IN, MORE));
}

/// Rule 4 the other way: a planted `NotEnoughLiquidity` where the input pool 3 needs passes the
/// largest it takes, so the refusal must be `AmountTooLarge`.
#[test]
#[should_panic(expected = "the largest input stops before the price limit")]
fn the_probe_catches_not_enough_liquidity_out_of_reach() {
    let (tokens, fees) = PAST_U128;
    let (mut machine, _) = at_past_u128_probe();
    let (backward, pool3) = (output_route(&tokens, &fees), exact_output(&[(4, 500)], 2));
    let refusal = SwapFailure::NotEnoughLiquidity { pool: PoolId(3) };
    machine.plant = Some(Box::new(move |request, _, real| match real {
        Err(SwapFailure::AmountTooLarge) if *request == backward || *request == pool3 => {
            Err(refusal.clone())
        }
        real => real,
    }));
    machine.probe(account(0), &tokens, &fees, (PAST_U128_IN, MORE));
}

/// Rule 5 catches a planted way back that gives more out than the route refused to give.
#[test]
#[should_panic(expected = "but gives more")]
fn the_probe_catches_a_larger_output_let_through() {
    let (tokens, fees) = DRAINED;
    let (mut machine, _) = at_drained_probe();
    let backward = output_route(&tokens, &fees);
    machine.plant = Some(Box::new(move |request, amount, real| {
        if *request == backward && amount == 94_946 + MORE {
            Ok(Quote {
                amount_in: DRAINED_IN,
                amount_out: amount,
                hops: Vec::new(),
            })
        } else {
            real
        }
    }));
    machine.probe(account(0), &tokens, &fees, (DRAINED_IN, MORE));
}

/// Rule 6 catches a planted `TooManySteps` on a way back whose hops take a few loop passes.
#[test]
#[should_panic(expected = "TooManySteps, but the hops take only")]
fn the_probe_catches_too_many_steps_within_the_budget() {
    let (tokens, fees) = DEEP;
    let mut machine = deep_pools();
    let backward = output_route(&tokens, &fees);
    machine.plant = Some(Box::new(move |request, _, real| {
        if *request == backward {
            Err(SwapFailure::TooManySteps { limit: STEPS })
        } else {
            real
        }
    }));
    machine.probe(account(0), &tokens, &fees, (DEEP_IN, MORE));
}

/// Rule 6 accepts a real `TooManySteps`. With a quote budget of exactly the loop passes the
/// first case's forward quote takes, its way back runs out while pool 1 walks to its price
/// limit, and its hops alone add up past the budget.
#[test]
fn the_probe_accepts_too_many_steps_past_the_budget() {
    let (tokens, fees) = DRAINED;
    let (mut machine, quoted) = at_drained_probe();
    let limit = quoted.hops.iter().map(|hop| hop.steps).sum();
    machine.quote_steps = limit;
    let backward = output_route(&tokens, &fees);
    assert_eq!(
        machine.quote(&backward, 94_946),
        Err(SwapFailure::TooManySteps { limit })
    );
    let start = machine.way_back_start(&tokens, &fees, &quoted.hops, MORE);
    assert_eq!(start, WayBack::TooManySteps);
    machine.probe(account(0), &tokens, &fees, (DRAINED_IN, MORE));
}
