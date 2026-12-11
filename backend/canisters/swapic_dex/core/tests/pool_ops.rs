//! The operations the canister's trading flows call, driven through the event log: creating
//! pools, the liquidity calls, swaps and quotes, crediting deposits and refunds. Where a
//! Uniswap periphery or factory test checks the same rule, the test carries its name and
//! values (v3-periphery's `SwapRouter`, `Quoter` and `NonfungiblePositionManager` fixtures,
//! v3-core's `UniswapV3Factory` and its test router's multi-swap).
//!
//! Differences from Uniswap, as designed: `create_pool` refuses tokens out of order instead
//! of sorting them, and refuses a key that already has a pool; positions are numbered rows
//! that stay with their owner, not NFTs; a removal pays its principal and every fee at once,
//! so v3's "tokens owed" after a decrease are paid by the removal itself; a route has no
//! price limit, so the quoter's single pool cases with a limit run on the engine.

mod pool_support;

use alloy_primitives::{aliases::U160, U256};
use pool_support::dex::{
    balance_swap, desired, exact_input, exact_output, governance, Dex, STEPS, TOKEN_FEE,
};
use pool_support::{account, encode_price_sqrt, ledger, max_tick, min_tick, other, wallet, E18};
use swapic_dex_core::events::{
    Delivery, EventKind, LiquidityAdded, LiquidityRemoved, PauseBy, RefundReason, Source, Swapped,
    TokenPauseBy,
};
use swapic_dex_core::journal::{ErrorText, Purpose};
use swapic_dex_core::ops::{
    self, AddLiquidityArgs, CollectFeesArgs, CreatePoolFailure, DepositFailure, Destination,
    LiquidityAmounts, LiquidityFailure, OpenPositionArgs, PoolKeyFailure, RemoveLiquidityArgs,
    SettledDeposit, SwapArgs, SwapFailure, Unexpected,
};
use swapic_dex_core::pool::{self, HopOutcome, StepBudget, SwapAmount};
use swapic_dex_core::replay::{self, RerunFailure};
use swapic_dex_core::route::RouteRequest;
use swapic_dex_core::store::{Changes, Overlay, OverlayError, Store};
use swapic_dex_core::types::{
    Account, Fee, FeeTier, IdKind, PauseSwitch, PoolId, PositionId, TickSpacing, TokenId,
    TransferId,
};

const LOW: u32 = 500;
const MEDIUM: u32 = 3_000;
const HIGH: u32 = 10_000;

fn price_1_1() -> U256 {
    encode_price_sqrt(1, 1)
}

/// The full range of a medium pool.
fn full() -> (i32, i32) {
    (min_tick(60), max_tick(60))
}

fn tiers() -> [(u32, i32); 3] {
    [(LOW, 10), (MEDIUM, 60), (HIGH, 200)]
}

/// v3-periphery's swap fixture: medium pools 1-2 and 2-3 at 1:1, each with a full range
/// position of 1,000,000 of both tokens; the trader holds 1e18 of every token.
fn router() -> (Dex, Account) {
    let mut dex = Dex::new(&tiers(), 3);
    let (lp, trader) = (other(), wallet());
    for index in 1..=3 {
        let token = dex.token(index);
        dex.deposit(lp, token, E18);
        dex.deposit(trader, token, E18);
    }
    let first = dex.create_pool(1, 2, MEDIUM, price_1_1()).unwrap();
    let second = dex.create_pool(2, 3, MEDIUM, price_1_1()).unwrap();
    dex.open_with(lp, first, full(), 1_000_000, 1_000_000);
    dex.open_with(lp, second, full(), 1_000_000, 1_000_000);
    (dex, trader)
}

fn pause(dex: &mut Dex, switch: PauseSwitch, paused: bool) {
    let mut config = dex.live.config();
    config.paused.set(switch, paused);
    let kind = EventKind::PauseChanged {
        by: PauseBy::Sns,
        paused: config.paused,
    };
    dex.record(governance(), kind, |ov| ov.set_config(config));
}

fn pause_token(dex: &mut Dex, index: u8, paused: bool) {
    let token = dex.token(index);
    let info = dex
        .live
        .token(token)
        .unwrap()
        .with_pause(paused.then_some(TokenPauseBy::Sns));
    let kind = EventKind::TokenPauseChanged {
        token,
        paused,
        by: TokenPauseBy::Sns,
    };
    dex.record(governance(), kind, |ov| ov.set_token(token, info));
}

fn enable_fee_amount(dex: &mut Dex, pips: u32, spacing: i32) {
    let tier = FeeTier {
        fee: Fee::new(pips).unwrap(),
        tick_spacing: TickSpacing::new(spacing).unwrap(),
    };
    let mut config = dex.live.config();
    config.fee_tiers.push(tier);
    let kind = EventKind::FeeTierAdded {
        fee: tier.fee,
        tick_spacing: tier.tick_spacing,
    };
    dex.record(governance(), kind, |ov| ov.set_config(config));
}

/// Balances of `account` in tokens 1, 2 and 3.
fn balances(dex: &Dex, account: Account) -> [u128; 3] {
    [1, 2, 3].map(|index| dex.balance(account, dex.token(index)))
}

fn reserves(dex: &Dex, pool: PoolId) -> (u128, u128) {
    let state = dex.pool(pool);
    (state.reserve0, state.reserve1)
}

/// A swap that must fail, and leave the state and the log as they were.
fn refused_swap(dex: &mut Dex, request: &RouteRequest, args: SwapArgs) -> SwapFailure {
    let (events, live) = (dex.events.len(), dex.live.clone());
    let failure = dex.swap(request, args).unwrap_err();
    assert_eq!((dex.events.len(), &dex.live), (events, &live));
    failure
}

/// What one swap of 3 in or 1 out between tokens `first` and `second` (indexes from 1)
/// moves: 3 from the trader into the pool, 1 back.
fn check_single_pool(
    dex: &Dex,
    trader: Account,
    first: u8,
    second: u8,
    before: ([u128; 3], (u128, u128)),
) {
    let after = (balances(dex, trader), reserves(dex, PoolId(0)));
    let (i, o) = (usize::from(first - 1), usize::from(second - 1));
    assert_eq!((after.0[i], after.0[o]), (before.0[i] - 3, before.0[o] + 1));
    let expected = if first < second {
        (before.1 .0 + 3, before.1 .1 - 1)
    } else {
        (before.1 .0 - 1, before.1 .1 + 3)
    };
    assert_eq!(after.1, expected);
}

// SwapRouter.spec.ts, #exactInput and #exactInputSingle (a route of one hop).

fn single_pool_exact_input(first: u8, second: u8) {
    let (mut dex, trader) = router();
    let request = exact_input(first, &[(second, MEDIUM)]);
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, 3, 2)),
        SwapFailure::TooLittleReceived {
            amount_out: 1,
            amount_out_minimum: 2
        }
    );
    let before = (balances(&dex, trader), reserves(&dex, PoolId(0)));
    dex.swap(&request, balance_swap(trader, 3, 1)).unwrap();
    check_single_pool(&dex, trader, first, second, before);
    dex.check();
}

#[test]
fn exact_input_single_pool_0_to_1() {
    single_pool_exact_input(1, 2);
}

#[test]
fn exact_input_single_pool_1_to_0() {
    single_pool_exact_input(2, 1);
}

fn multi_pool_exact_input(first: u8, hops: &[(u8, u32)], last: usize) {
    let (mut dex, trader) = router();
    let request = exact_input(first, hops);
    assert!(matches!(
        refused_swap(&mut dex, &request, balance_swap(trader, 5, 2)),
        SwapFailure::TooLittleReceived { amount_out: 1, .. }
    ));
    let before = balances(&dex, trader);
    dex.swap(&request, balance_swap(trader, 5, 1)).unwrap();
    let after = balances(&dex, trader);
    let i = usize::from(first - 1);
    assert_eq!(
        (after[i], after[1], after[last]),
        (before[i] - 5, before[1], before[last] + 1)
    );
    dex.check();
}

#[test]
fn exact_input_multi_pool_0_to_1_to_2() {
    multi_pool_exact_input(1, &[(2, MEDIUM), (3, MEDIUM)], 2);
}

#[test]
fn exact_input_multi_pool_2_to_1_to_0() {
    multi_pool_exact_input(3, &[(2, MEDIUM), (1, MEDIUM)], 0);
}

fn hops_of(swapped: &Swapped) -> Vec<(PoolId, u128, u128)> {
    swapped
        .hops
        .iter()
        .map(|hop| (hop.pool, hop.amount_in, hop.amount_out))
        .collect()
}

/// The hops of `0 -> 1 -> 2`: 5 in, 3 between the pools, 1 out.
#[test]
fn exact_input_events() {
    let (mut dex, trader) = router();
    let request = exact_input(1, &[(2, MEDIUM), (3, MEDIUM)]);
    let swapped = dex.swap(&request, balance_swap(trader, 5, 1)).unwrap();
    assert_eq!(
        hops_of(&swapped),
        vec![(PoolId(0), 5, 3), (PoolId(1), 3, 1)]
    );
    assert_eq!((swapped.amount_in, swapped.amount_out), (5, 1));
    let delivery = Delivery::DexBalance {
        account: trader,
        token: dex.token(3),
        amount: 1,
    };
    assert_eq!(swapped.delivery, delivery);
    assert_eq!(swapped.leftover, None);
}

// SwapRouter.spec.ts, #exactOutput and #exactOutputSingle.

fn single_pool_exact_output(first: u8, second: u8) {
    let (mut dex, trader) = router();
    let request = exact_output(&[(first, MEDIUM)], second);
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, 1, 2)),
        SwapFailure::TooMuchRequested {
            amount_in: 3,
            amount_in_maximum: 2
        }
    );
    let before = (balances(&dex, trader), reserves(&dex, PoolId(0)));
    dex.swap(&request, balance_swap(trader, 1, 3)).unwrap();
    check_single_pool(&dex, trader, first, second, before);
    dex.check();
}

#[test]
fn exact_output_single_pool_0_to_1() {
    single_pool_exact_output(1, 2);
}

#[test]
fn exact_output_single_pool_1_to_0() {
    single_pool_exact_output(2, 1);
}

fn multi_pool_exact_output(first: u8, hops: &[(u8, u32)], last: u8) {
    let (mut dex, trader) = router();
    let request = exact_output(hops, last);
    assert!(matches!(
        refused_swap(&mut dex, &request, balance_swap(trader, 1, 4)),
        SwapFailure::TooMuchRequested { amount_in: 5, .. }
    ));
    let before = balances(&dex, trader);
    dex.swap(&request, balance_swap(trader, 1, 5)).unwrap();
    let after = balances(&dex, trader);
    let (i, o) = (usize::from(first - 1), usize::from(last - 1));
    assert_eq!(
        (after[i], after[1], after[o]),
        (before[i] - 5, before[1], before[o] + 1)
    );
    dex.check();
}

#[test]
fn exact_output_multi_pool_0_to_1_to_2() {
    multi_pool_exact_output(1, &[(1, MEDIUM), (2, MEDIUM)], 3);
}

#[test]
fn exact_output_multi_pool_2_to_1_to_0() {
    multi_pool_exact_output(3, &[(3, MEDIUM), (2, MEDIUM)], 1);
}

#[test]
fn exact_output_events() {
    let (mut dex, trader) = router();
    let request = exact_output(&[(1, MEDIUM), (2, MEDIUM)], 3);
    let swapped = dex.swap(&request, balance_swap(trader, 1, 5)).unwrap();
    assert_eq!(
        hops_of(&swapped),
        vec![(PoolId(0), 5, 3), (PoolId(1), 3, 1)]
    );
    assert_eq!((swapped.amount_in, swapped.amount_out), (5, 1));
    assert_eq!(swapped.leftover, None);
}

/// v3-core's test router: an exact output of 100 through two 1:1 pools of 10^18 full range
/// liquidity takes 104 in and passes 102 from the first pool to the second.
#[test]
fn multi_swap() {
    let mut dex = Dex::new(&tiers(), 3);
    let (lp, trader) = (other(), wallet());
    for index in 1..=3 {
        let token = dex.token(index);
        dex.deposit(lp, token, 2 * E18);
        dex.deposit(trader, token, E18);
    }
    for (a, b) in [(1, 2), (2, 3)] {
        let pool = dex.create_pool(a, b, MEDIUM, price_1_1()).unwrap();
        let opened = dex.open_with(lp, pool, full(), E18, E18);
        assert_eq!(opened.liquidity_added, E18);
    }
    let request = exact_output(&[(1, MEDIUM), (2, MEDIUM)], 3);
    let swapped = dex.swap(&request, balance_swap(trader, 100, 104)).unwrap();
    assert_eq!(
        hops_of(&swapped),
        vec![(PoolId(0), 104, 102), (PoolId(1), 102, 100)]
    );
    dex.check();
}

// Quoter.spec.ts: a quote writes nothing and gives the router's amounts.

fn quoted(request: &RouteRequest, amount: u128) -> (u128, u128) {
    let (dex, _) = router();
    let live = dex.live.clone();
    let quote = dex.quote(request, amount).unwrap();
    assert_eq!(dex.live, live, "a quote writes nothing");
    (quote.amount_in, quote.amount_out)
}

#[test]
fn quote_exact_input_0_to_1() {
    assert_eq!(quoted(&exact_input(1, &[(2, MEDIUM)]), 3), (3, 1));
}

#[test]
fn quote_exact_input_1_to_0() {
    assert_eq!(quoted(&exact_input(2, &[(1, MEDIUM)]), 3), (3, 1));
}

#[test]
fn quote_exact_input_0_to_1_to_2() {
    let request = exact_input(1, &[(2, MEDIUM), (3, MEDIUM)]);
    assert_eq!(quoted(&request, 5), (5, 1));
}

#[test]
fn quote_exact_input_2_to_1_to_0() {
    let request = exact_input(3, &[(2, MEDIUM), (1, MEDIUM)]);
    assert_eq!(quoted(&request, 5), (5, 1));
}

#[test]
fn quote_exact_output_0_to_1() {
    assert_eq!(quoted(&exact_output(&[(1, MEDIUM)], 2), 1), (3, 1));
}

#[test]
fn quote_exact_output_1_to_0() {
    assert_eq!(quoted(&exact_output(&[(2, MEDIUM)], 1), 1), (3, 1));
}

#[test]
fn quote_exact_output_0_to_1_to_2() {
    let request = exact_output(&[(1, MEDIUM), (2, MEDIUM)], 3);
    assert_eq!(quoted(&request, 1), (5, 1));
}

#[test]
fn quote_exact_output_2_to_1_to_0() {
    let request = exact_output(&[(3, MEDIUM), (2, MEDIUM)], 1);
    assert_eq!(quoted(&request, 1), (5, 1));
}

/// The quoter's single pool quotes: an unlimited amount up to a price 2% away. Routes have
/// no price limit, so these run on the engine, on a throwaway overlay.
fn to_limit(zero_for_one: bool, amount: SwapAmount) -> HopOutcome {
    let (dex, _) = router();
    let limit = if zero_for_one {
        encode_price_sqrt(100, 102)
    } else {
        encode_price_sqrt(102, 100)
    };
    let mut throwaway = Overlay::new(&dex.live);
    let mut budget = StepBudget::new(STEPS);
    let limit = Some(U160::from(limit));
    pool::swap(
        &mut throwaway,
        PoolId(0),
        zero_for_one,
        amount,
        limit,
        0,
        &mut budget,
    )
    .unwrap()
}

#[test]
fn quote_exact_input_single_0_to_1() {
    let outcome = to_limit(true, SwapAmount::ExactIn(u128::MAX));
    assert_eq!(outcome.amount_out, 9_852);
}

#[test]
fn quote_exact_input_single_1_to_0() {
    let outcome = to_limit(false, SwapAmount::ExactIn(u128::MAX));
    assert_eq!(outcome.amount_out, 9_852);
}

#[test]
fn quote_exact_output_single_0_to_1() {
    let outcome = to_limit(true, SwapAmount::ExactOut(u128::MAX));
    assert_eq!(outcome.amount_in, 9_981);
}

#[test]
fn quote_exact_output_single_1_to_0() {
    let outcome = to_limit(false, SwapAmount::ExactOut(u128::MAX));
    assert_eq!(outcome.amount_in, 9_981);
}

#[test]
fn quote_refuses_what_a_swap_refuses() {
    let (mut dex, _) = router();
    let request = exact_input(1, &[(2, MEDIUM)]);
    assert_eq!(dex.quote(&request, 0), Err(SwapFailure::AmountZero));
    let route = dex.route(&request);
    assert_eq!(
        ops::quote(&dex.live, &route, 3, &mut StepBudget::new(0)),
        Err(SwapFailure::TooManySteps { limit: 0 })
    );
    pause_token(&mut dex, 2, true);
    let paused = Err(SwapFailure::TokenPaused(dex.token(2)));
    assert_eq!(dex.quote(&request, 3), paused);
    pause_token(&mut dex, 2, false);
    pause(&mut dex, PauseSwitch::Swaps, true);
    let paused = Err(SwapFailure::Paused(PauseSwitch::Swaps));
    assert_eq!(dex.quote(&request, 3), paused);
    dex.check();
}

// The other swap rules.

#[test]
fn swap_refusals_write_nothing() {
    let (mut dex, trader) = router();
    let request = exact_input(1, &[(2, MEDIUM)]);
    let now = dex.next_commit().now;
    let late = SwapArgs {
        deadline: Some(now - 1),
        ..balance_swap(trader, 3, 0)
    };
    assert_eq!(
        refused_swap(&mut dex, &request, late),
        SwapFailure::DeadlinePassed {
            deadline: now - 1,
            now
        }
    );
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, 0, 0)),
        SwapFailure::AmountZero
    );
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(account(7), 3, 0)),
        SwapFailure::InsufficientDexBalance {
            token: dex.token(1),
            balance: 0,
            required: 3
        }
    );
    // An input that only pays the fee buys nothing.
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, 1, 0)),
        SwapFailure::ZeroOutput { pool: PoolId(0) }
    );
    // More output than the pool holds.
    let greedy = exact_output(&[(1, MEDIUM)], 2);
    assert_eq!(
        refused_swap(
            &mut dex,
            &greedy,
            balance_swap(trader, 2_000_000, u128::MAX)
        ),
        SwapFailure::NotEnoughLiquidity { pool: PoolId(0) }
    );
    // More input than the pool takes before its price reaches the end of the range.
    let whale = account(6);
    let huge = 10u128.pow(26);
    dex.deposit(whale, dex.token(1), huge);
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(whale, huge, 0)),
        SwapFailure::NotEnoughLiquidity { pool: PoolId(0) }
    );
    // An output to a wallet must be larger than the output token's fee.
    let to_wallet = SwapArgs {
        to: Destination::Wallet(trader),
        ..balance_swap(trader, 3, 0)
    };
    assert_eq!(
        refused_swap(&mut dex, &request, to_wallet),
        SwapFailure::AmountOutBelowFee {
            amount_out: 1,
            fee: TOKEN_FEE
        }
    );
    dex.set_config(|config| config.limits.max_swap_steps = 1);
    let two_hops = exact_input(1, &[(2, MEDIUM), (3, MEDIUM)]);
    assert_eq!(
        refused_swap(&mut dex, &two_hops, balance_swap(trader, 5, 0)),
        SwapFailure::TooManySteps { limit: 1 }
    );
    dex.set_config(|config| config.limits.max_swap_steps = STEPS);
    for (switch, source, to) in [
        (
            PauseSwitch::Swaps,
            Source::DexBalance,
            Destination::DexBalance(trader),
        ),
        (
            PauseSwitch::Deposits,
            Source::Wallet,
            Destination::DexBalance(trader),
        ),
        (
            PauseSwitch::Withdrawals,
            Source::DexBalance,
            Destination::Wallet(trader),
        ),
    ] {
        pause(&mut dex, switch, true);
        let args = SwapArgs {
            source,
            to,
            ..balance_swap(trader, 3, 0)
        };
        assert_eq!(
            refused_swap(&mut dex, &request, args),
            SwapFailure::Paused(switch)
        );
        pause(&mut dex, switch, false);
    }
    pause_token(&mut dex, 1, true);
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, 3, 0)),
        SwapFailure::TokenPaused(dex.token(1))
    );
    pause_token(&mut dex, 1, false);
    dex.check();
}

/// A band of initialized ticks costs a loop pass per tick. A swap across the whole band runs
/// out of steps and writes nothing; the same move in smaller swaps goes through, to the price
/// a quote (with its larger budget) gives for the whole move.
#[test]
fn a_band_of_ticks_takes_a_large_swap_only_in_parts() {
    let mut dex = Dex::new(&[(LOW, 10)], 2);
    let (lp, trader) = (other(), wallet());
    for index in 1..=2 {
        let token = dex.token(index);
        dex.deposit(lp, token, E18);
        dex.deposit(trader, token, E18);
    }
    let pool = dex.create_pool(1, 2, LOW, price_1_1()).unwrap();
    // Forty positions one spacing wide from the price up: ticks 0 to 400 initialized.
    for band in 0..40 {
        let range = (band * 10, band * 10 + 10);
        dex.open(
            lp,
            pool,
            range,
            desired(1_000_000, 1_000_000),
            Source::DexBalance,
        )
        .unwrap();
    }
    dex.set_config(|config| config.limits.max_swap_steps = 20);
    let request = exact_input(2, &[(1, LOW)]);
    let whole = 30_000_000;
    let quote = dex.quote(&request, whole).unwrap();
    assert!(quote.hops[0].steps > 20);
    assert!(quote.hops[0].initialized_ticks_crossed >= 25);
    assert_eq!(
        refused_swap(&mut dex, &request, balance_swap(trader, whole, 0)),
        SwapFailure::TooManySteps { limit: 20 }
    );
    for _ in 0..4 {
        let part = dex
            .swap(&request, balance_swap(trader, whole / 4, 0))
            .unwrap();
        assert!(part.hops[0].steps <= 20);
    }
    let tick = dex.pool(pool).tick;
    assert!(tick.abs_diff(quote.hops[0].tick_after) <= 1, "{tick}");
    dex.check();
}

/// With every transfer id used, no withdrawal to a wallet can be recorded: the swap is
/// refused as unexpected and writes nothing.
#[test]
fn wallet_outputs_refuse_when_transfer_ids_run_out() {
    let (mut dex, trader) = router();
    let mut counters = dex.live.counters();
    counters.next_transfer_id = TransferId(u64::MAX);
    let changes = Changes {
        counters: Some(counters),
        ..Changes::default()
    };
    let limits = dex.live.config().limits;
    dex.record_changes(governance(), EventKind::LimitsSet { limits }, changes);
    let exhausted = OverlayError::IdsExhausted(IdKind::Transfer);
    let unexpected = SwapFailure::Unexpected(Box::new(Unexpected::Overlay(exhausted)));
    let to_wallet = SwapArgs {
        to: Destination::Wallet(trader),
        ..balance_swap(trader, 1_000, 0)
    };
    let request = exact_input(1, &[(2, MEDIUM)]);
    assert_eq!(refused_swap(&mut dex, &request, to_wallet), unexpected);
    // The leftover of an exact output paid from the wallet goes back by a withdrawal too.
    let from_wallet = SwapArgs {
        source: Source::Wallet,
        ..balance_swap(trader, 100, 1_000)
    };
    let request = exact_output(&[(1, MEDIUM)], 2);
    assert_eq!(refused_swap(&mut dex, &request, from_wallet), unexpected);
    dex.check();
}

/// A wallet delivery is a withdrawal of what lands, the fee paid on top; the minimum and the
/// payload count what lands. An exact output to a wallet produces the amount plus the fee.
#[test]
fn swap_to_a_wallet_withdraws_the_output() {
    let (mut dex, trader) = router();
    let to_other = SwapArgs {
        to: Destination::Wallet(account(5)),
        ..balance_swap(trader, 1_000, 0)
    };
    let swapped = dex.swap(&exact_input(1, &[(2, MEDIUM)]), to_other).unwrap();
    let Delivery::Wallet {
        transfer,
        to,
        amount,
        fee,
        ..
    } = swapped.delivery
    else {
        panic!("a wallet delivery");
    };
    assert_eq!((to, fee), (account(5), TOKEN_FEE));
    assert_eq!(swapped.amount_out, amount);
    let record = dex.live.transfer(transfer).unwrap();
    assert_eq!(record.in_transit(), Some(amount + TOKEN_FEE));
    let exact = SwapArgs {
        to: Destination::Wallet(trader),
        ..balance_swap(trader, 100, u128::MAX)
    };
    let swapped = dex.swap(&exact_output(&[(1, MEDIUM)], 2), exact).unwrap();
    assert_eq!(swapped.amount_out, 100);
    assert!(matches!(
        swapped.delivery,
        Delivery::Wallet { amount, fee, .. } if amount + fee == 110
    ));
    dex.check();
}

/// An exact output paid from the wallet sends the unused input back when it is above the
/// fee, and keeps it in the DEX balance at or below the fee or while withdrawals are paused.
#[test]
fn exact_output_leftover_goes_back_to_the_wallet() {
    let (mut dex, trader) = router();
    let request = exact_output(&[(1, MEDIUM)], 2);
    let token1 = dex.token(1);
    let from_wallet = |limit: u128| SwapArgs {
        source: Source::Wallet,
        ..balance_swap(trader, 100, limit)
    };
    let needed = |dex: &Dex| dex.quote(&request, 100).unwrap().amount_in;
    let swapped = dex.swap(&request, from_wallet(1_000)).unwrap();
    let unused = 1_000 - swapped.amount_in;
    assert!(matches!(
        swapped.leftover,
        Some(Delivery::Wallet { amount, fee, token, .. })
            if amount + fee == unused && token == token1
    ));
    let exact = from_wallet(needed(&dex));
    assert_eq!(dex.swap(&request, exact).unwrap().leftover, None);
    let small = from_wallet(needed(&dex) + TOKEN_FEE);
    let kept = Delivery::DexBalance {
        account: trader,
        token: token1,
        amount: TOKEN_FEE,
    };
    assert_eq!(dex.swap(&request, small).unwrap().leftover, Some(kept));
    pause(&mut dex, PauseSwitch::Withdrawals, true);
    let paused = from_wallet(needed(&dex) + 1_000);
    let kept = Delivery::DexBalance {
        account: trader,
        token: token1,
        amount: 1_000,
    };
    assert_eq!(dex.swap(&request, paused).unwrap().leftover, Some(kept));
    dex.check();
}

// UniswapV3Factory.spec.ts, and v3-periphery's createAndInitializePoolIfNecessary.

fn created(dex: &mut Dex, fee: u32) -> PoolId {
    let id = dex.create_pool(1, 2, fee, price_1_1()).unwrap();
    let state = dex.pool(id);
    let spacing = tiers()
        .into_iter()
        .find(|(tier, _)| *tier == fee)
        .unwrap()
        .1;
    assert_eq!((state.fee.pips(), state.tick_spacing.get()), (fee, spacing));
    assert_eq!((state.token0, state.token1), (dex.token(1), dex.token(2)));
    assert_eq!(
        ops::pool_for_key(&dex.live, ledger(1), ledger(2), fee),
        Ok(id)
    );
    dex.check();
    id
}

#[test]
fn initial_enabled_fee_amounts() {
    let config = Dex::new(&tiers(), 2).live.config();
    for (fee, spacing) in tiers() {
        let tier = config.fee_tier(fee).unwrap();
        assert_eq!(tier.tick_spacing.get(), spacing);
    }
    assert_eq!(config.fee_tier(250), None);
}

#[test]
fn create_pool_succeeds_for_low_fee_pool() {
    created(&mut Dex::new(&tiers(), 2), LOW);
}

#[test]
fn create_pool_succeeds_for_medium_fee_pool() {
    created(&mut Dex::new(&tiers(), 2), MEDIUM);
}

#[test]
fn create_pool_succeeds_for_high_fee_pool() {
    created(&mut Dex::new(&tiers(), 2), HIGH);
}

/// v3 sorts the tokens; a key given out of order is refused here, never re-sorted.
#[test]
fn create_pool_refuses_tokens_passed_in_reverse() {
    let mut dex = Dex::new(&tiers(), 2);
    let (token0, token1) = (ledger(2), ledger(1));
    assert_eq!(
        dex.create_pool(2, 1, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::TokensOutOfOrderOrEqual { token0, token1 })
    );
    assert_eq!(
        ops::pool_for_key(&dex.live, token0, token1, MEDIUM),
        Err(PoolKeyFailure::TokensOutOfOrderOrEqual { token0, token1 })
    );
}

#[test]
fn create_pool_fails_if_token_a_equals_token_b() {
    let mut dex = Dex::new(&tiers(), 2);
    let (token0, token1) = (ledger(1), ledger(1));
    assert_eq!(
        dex.create_pool(1, 1, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::TokensOutOfOrderOrEqual { token0, token1 })
    );
    assert_eq!(
        ops::pool_for_key(&dex.live, token0, token1, MEDIUM),
        Err(PoolKeyFailure::TokensOutOfOrderOrEqual { token0, token1 })
    );
}

/// v3 refuses the zero address; here every pool token must be approved.
#[test]
fn create_pool_fails_if_a_token_is_not_approved() {
    let mut dex = Dex::new(&tiers(), 2);
    assert_eq!(
        dex.create_pool(1, 3, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::TokenNotApproved(ledger(3)))
    );
    assert_eq!(
        dex.create_pool(0, 1, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::TokenNotApproved(ledger(0)))
    );
    assert_eq!(
        ops::pool_for_key(&dex.live, ledger(1), ledger(3), MEDIUM),
        Err(PoolKeyFailure::TokenNotApproved(ledger(3)))
    );
}

#[test]
fn create_pool_fails_if_fee_amount_is_not_enabled() {
    let mut dex = Dex::new(&tiers(), 2);
    assert_eq!(
        dex.create_pool(1, 2, 250, price_1_1()),
        Err(CreatePoolFailure::FeeTierNotFound(250))
    );
    assert_eq!(
        ops::pool_for_key(&dex.live, ledger(1), ledger(2), 250),
        Err(PoolKeyFailure::PoolNotInitialized)
    );
    assert_eq!(
        ops::pool_for_key(&dex.live, ledger(1), ledger(2), MEDIUM),
        Err(PoolKeyFailure::PoolNotInitialized)
    );
}

/// The pool row a creation writes: the price given, its tick, nothing else yet.
#[test]
fn create_pool_gas() {
    let mut dex = Dex::new(&tiers(), 2);
    let commit = dex.next_commit();
    let id = created(&mut dex, MEDIUM);
    let state = dex.pool(id);
    assert_eq!(state.sqrt_price_x96, price_1_1());
    assert_eq!((state.tick, state.liquidity), (0, 0));
    assert_eq!((state.reserve0, state.reserve1), (0, 0));
    let growth = (state.fee_growth_global0_x128, state.fee_growth_global1_x128);
    assert_eq!(growth, (U256::ZERO, U256::ZERO));
    assert_eq!(state.created_event, commit.event);
}

/// v3 initializes an existing pool only if needed; here a key has one pool, created with its
/// price, and a second creation is refused.
#[test]
fn create_and_initialize_pool_refuses_an_existing_pool() {
    let mut dex = Dex::new(&tiers(), 2);
    let id = created(&mut dex, MEDIUM);
    assert_eq!(
        dex.create_pool(1, 2, MEDIUM, encode_price_sqrt(2, 1)),
        Err(CreatePoolFailure::PoolAlreadyInitialized { pool_id: id })
    );
    let other_tier = created(&mut dex, LOW);
    assert_ne!(other_tier, id);
}

#[test]
fn create_pool_refuses_a_price_out_of_range() {
    let mut dex = Dex::new(&tiers(), 2);
    let below_min = U256::from(4_295_128_738u64);
    for sqrt_price_x96 in [U256::ZERO, below_min, U256::from(U160::MAX)] {
        assert_eq!(
            dex.create_pool(1, 2, MEDIUM, sqrt_price_x96),
            Err(CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96 })
        );
    }
}

#[test]
fn enable_fee_amount_enables_pool_creation() {
    let mut dex = Dex::new(&tiers(), 2);
    assert_eq!(
        dex.create_pool(1, 2, 250, price_1_1()),
        Err(CreatePoolFailure::FeeTierNotFound(250))
    );
    enable_fee_amount(&mut dex, 250, 5);
    let id = dex.create_pool(1, 2, 250, price_1_1()).unwrap();
    assert_eq!(dex.pool(id).tick_spacing.get(), 5);
    dex.check();
}

#[test]
fn create_pool_refuses_while_paused() {
    let mut dex = Dex::new(&tiers(), 2);
    pause(&mut dex, PauseSwitch::AddLiquidity, true);
    assert_eq!(
        dex.create_pool(1, 2, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::Paused(PauseSwitch::AddLiquidity))
    );
    pause(&mut dex, PauseSwitch::AddLiquidity, false);
    pause_token(&mut dex, 2, true);
    assert_eq!(
        dex.create_pool(1, 2, MEDIUM, price_1_1()),
        Err(CreatePoolFailure::TokenPaused(dex.token(2)))
    );
    dex.check();
}

// NonfungiblePositionManager.spec.ts: positions are numbered rows of their owner.

/// A medium pool at 1:1; its owner-to-be and the trader hold 1e18 of both tokens.
fn liquidity_fixture() -> (Dex, PoolId, Account) {
    let mut dex = Dex::new(&tiers(), 2);
    let owner = other();
    for index in 1..=2 {
        let token = dex.token(index);
        dex.deposit(owner, token, E18);
        dex.deposit(wallet(), token, E18);
    }
    let pool = dex.create_pool(1, 2, MEDIUM, price_1_1()).unwrap();
    (dex, pool, owner)
}

fn open_full(dex: &mut Dex, pool: PoolId, owner: Account, amount: u128) -> LiquidityAdded {
    dex.open(
        owner,
        pool,
        full(),
        desired(amount, amount),
        Source::DexBalance,
    )
    .unwrap()
}

fn open_args(dex: &mut Dex, args: OpenPositionArgs) -> Result<LiquidityAdded, LiquidityFailure> {
    dex.call(args.owner.owner, |ov, commit| {
        let added = ops::open_position(ov, &args, commit)?;
        Ok((EventKind::LiquidityAdded(Box::new(added.clone())), added))
    })
}

fn add_args(dex: &mut Dex, args: AddLiquidityArgs) -> Result<LiquidityAdded, LiquidityFailure> {
    dex.call(args.from.owner, |ov, commit| {
        let added = ops::add_liquidity(ov, &args, commit)?;
        Ok((EventKind::LiquidityAdded(Box::new(added.clone())), added))
    })
}

fn remove_args(
    owner: Account,
    position: PositionId,
    liquidity: Option<u128>,
) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        caller: owner.owner,
        position,
        liquidity,
        amount0_min: 0,
        amount1_min: 0,
        to: Destination::DexBalance(owner),
        deadline: None,
    }
}

fn collect_args(owner: Account, position: PositionId, to: Destination) -> CollectFeesArgs {
    CollectFeesArgs {
        caller: owner.owner,
        position,
        to,
    }
}

#[test]
fn mint_fails_if_pool_does_not_exist() {
    let (mut dex, _, owner) = liquidity_fixture();
    let missing = PoolId(9);
    assert_eq!(
        dex.open(
            owner,
            missing,
            full(),
            desired(100, 100),
            Source::DexBalance
        ),
        Err(LiquidityFailure::PoolNotInitialized(missing))
    );
}

/// v3 fails when the manager cannot take the tokens; here the DEX balance must hold them.
#[test]
fn mint_fails_if_cannot_transfer() {
    let (mut dex, pool, _) = liquidity_fixture();
    let poor = account(8);
    assert_eq!(
        dex.open(poor, pool, full(), desired(10, 10), Source::DexBalance),
        Err(LiquidityFailure::InsufficientDexBalance {
            token: dex.token(1),
            balance: 0,
            required: 10
        })
    );
}

#[test]
fn mint_creates_a_token() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let added = dex
        .open(owner, pool, full(), desired(15, 15), Source::DexBalance)
        .unwrap();
    assert!(added.opened);
    let amounts = (added.amount0, added.amount1, added.liquidity_added);
    assert_eq!(amounts, (15, 15, 15));
    assert_eq!((added.fees_owed0, added.fees_owed1), (0, 0));
    let position = dex.live.position(added.position).unwrap();
    let held = (position.owner, position.pool, position.liquidity);
    assert_eq!(held, (owner, pool, 15));
    assert_eq!((position.tick_lower, position.tick_upper), full());
    assert_eq!((position.tokens_owed0, position.tokens_owed1), (0, 0));
    let inside = (
        position.fee_growth_inside0_last_x128,
        position.fee_growth_inside1_last_x128,
    );
    assert_eq!(inside, (U256::ZERO, U256::ZERO));
    let EventKind::LiquidityAdded(recorded) = &dex.events.last().unwrap().kind else {
        panic!("the open is recorded");
    };
    assert_eq!(**recorded, added);
    dex.check();
}

/// Every open gets a new number, on the same ticks as another position or not; positions on
/// the same ticks share them.
#[test]
fn mint_on_same_ticks_and_for_same_pool_different_ticks() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let first = open_full(&mut dex, pool, owner, 100);
    let same = open_full(&mut dex, pool, owner, 100);
    let narrow = dex
        .open(
            owner,
            pool,
            (-120, 120),
            desired(100, 100),
            Source::DexBalance,
        )
        .unwrap();
    assert!(first.position < same.position && same.position < narrow.position);
    let tick = dex.live.tick(pool, min_tick(60)).unwrap();
    let shared = first.liquidity_added + same.liquidity_added;
    assert_eq!(tick.liquidity_gross, shared);
    assert_eq!(dex.pool(pool).liquidity, shared + narrow.liquidity_added);
    dex.check();
}

#[test]
fn increase_liquidity_increases_position_liquidity() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 1_000);
    assert_eq!(opened.liquidity_added, 1_000);
    let added = dex
        .add(
            owner,
            opened.position,
            desired(100, 100),
            Source::DexBalance,
        )
        .unwrap();
    assert!(!added.opened);
    assert_eq!((added.liquidity_added, added.liquidity_after), (100, 1_100));
    assert_eq!(dex.live.position(opened.position).unwrap().liquidity, 1_100);
    dex.check();
}

#[test]
fn decrease_liquidity_fails_if_past_deadline() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let now = dex.next_commit().now;
    let late = RemoveLiquidityArgs {
        deadline: Some(now - 1),
        ..remove_args(owner, opened.position, Some(50))
    };
    assert_eq!(
        dex.remove(late),
        Err(LiquidityFailure::DeadlinePassed {
            deadline: now - 1,
            now
        })
    );
    let on_time = RemoveLiquidityArgs {
        deadline: Some(now),
        ..remove_args(owner, opened.position, Some(50))
    };
    assert!(dex.remove(on_time).is_ok());
}

/// Only the owner's principal may remove; any of its accounts may receive.
#[test]
fn decrease_liquidity_cannot_be_called_by_other_addresses() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let stranger = RemoveLiquidityArgs {
        caller: wallet().owner,
        ..remove_args(owner, opened.position, Some(50))
    };
    let not_owner = LiquidityFailure::NotOwner {
        position: opened.position,
        owner,
    };
    assert_eq!(dex.remove(stranger), Err(not_owner));
    let sibling = Account::new(owner.owner, Some([7; 32]));
    let removed = dex
        .remove(RemoveLiquidityArgs {
            to: Destination::DexBalance(sibling),
            ..remove_args(owner, opened.position, Some(50))
        })
        .unwrap();
    assert_eq!(removed.liquidity_after, 50);
    assert_eq!(dex.balance(sibling, dex.token(1)), removed.amount0);
    dex.check();
}

#[test]
fn decrease_liquidity_decreases_position_liquidity() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let removed = dex.remove_to_balance(owner, opened.position, Some(25));
    let liquidity = (removed.liquidity_removed, removed.liquidity_after);
    assert_eq!(liquidity, (25, 75));
    assert!(!removed.closed);
    assert_eq!(dex.live.position(opened.position).unwrap().liquidity, 75);
    dex.check();
}

/// v3 books 24 and 24 as owed after removing 25 of 100; the removal here pays them.
#[test]
fn decrease_liquidity_accounts_for_tokens_owed() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let before = [1, 2].map(|index| dex.balance(owner, dex.token(index)));
    let removed = dex.remove_to_balance(owner, opened.position, Some(25));
    assert_eq!((removed.amount0, removed.amount1), (24, 24));
    let after = [1, 2].map(|index| dex.balance(owner, dex.token(index)));
    assert_eq!(after, [before[0] + 24, before[1] + 24]);
    let position = dex.live.position(opened.position).unwrap();
    assert_eq!((position.tokens_owed0, position.tokens_owed1), (0, 0));
    dex.check();
}

#[test]
fn decrease_liquidity_can_decrease_for_all_the_liquidity() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let removed = dex.remove_to_balance(owner, opened.position, Some(100));
    assert!(removed.closed);
    assert_eq!(dex.live.position(opened.position), None);
    dex.check();
}

#[test]
fn decrease_liquidity_cannot_decrease_for_more_than_all_the_liquidity() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    assert_eq!(
        dex.remove(remove_args(owner, opened.position, Some(101))),
        Err(LiquidityFailure::LiquidityAboveOwned { owned: 100 })
    );
    assert_eq!(
        dex.remove(remove_args(owner, opened.position, Some(0))),
        Err(LiquidityFailure::AmountZero)
    );
}

#[test]
fn decrease_liquidity_cannot_decrease_for_more_than_the_liquidity_of_the_nft_position() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let first = open_full(&mut dex, pool, owner, 100);
    open_full(&mut dex, pool, owner, 200);
    assert_eq!(
        dex.remove(remove_args(owner, first.position, Some(101))),
        Err(LiquidityFailure::LiquidityAboveOwned { owned: 100 })
    );
}

#[test]
fn collect_cannot_be_called_by_other_addresses() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let to = Destination::DexBalance(wallet());
    assert_eq!(
        dex.collect(collect_args(wallet(), opened.position, to)),
        Err(LiquidityFailure::NotOwner {
            position: opened.position,
            owner
        })
    );
    let missing = PositionId(77);
    assert_eq!(
        dex.collect(collect_args(owner, missing, to)),
        Err(LiquidityFailure::PositionNotFound(missing))
    );
}

/// Where Uniswap's collect does nothing, the DEX refuses an empty collect on purpose (audit
/// log growth finding f06): a call that moves nothing must not add an event to the log.
/// Nothing changes either way.
#[test]
fn collect_no_op_if_no_tokens_are_owed() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let (state, events) = (dex.live.clone(), dex.events.len());
    for to in [Destination::Wallet(owner), Destination::DexBalance(owner)] {
        assert_eq!(
            dex.collect(collect_args(owner, opened.position, to)),
            Err(LiquidityFailure::NothingToCollect(opened.position))
        );
    }
    assert_eq!(dex.live, state);
    assert_eq!(dex.events.len(), events);
    dex.check();
}

/// v3 collects what a decrease booked; here the removal pays its principal at once.
#[test]
fn collect_transfers_tokens_owed_from_burn() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let removed = dex
        .remove(RemoveLiquidityArgs {
            to: Destination::DexBalance(account(9)),
            ..remove_args(owner, opened.position, Some(50))
        })
        .unwrap();
    assert_eq!((removed.amount0, removed.amount1), (49, 49));
    assert_eq!(dex.balance(account(9), dex.token(1)), 49);
    assert_eq!(dex.balance(account(9), dex.token(2)), 49);
    dex.check();
}

/// The fees of 100,000 swaps paying in each token of `inputs` (indexes from 1), collected
/// to the owner's wallet: the tokens withdrawn.
fn collect_after(inputs: &[u8]) -> Vec<TokenId> {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 1_000_000);
    for first in inputs {
        let request = exact_input(*first, &[(3 - first, MEDIUM)]);
        dex.swap(&request, balance_swap(wallet(), 100_000, 0))
            .unwrap();
    }
    let to = Destination::Wallet(owner);
    let collected = dex
        .collect(collect_args(owner, opened.position, to))
        .unwrap();
    dex.check();
    collected
        .deliveries
        .iter()
        .map(|delivery| match delivery {
            Delivery::Wallet { token, amount, .. } if *amount > 0 => *token,
            other => panic!("not a withdrawal: {other:?}"),
        })
        .collect()
}

#[test]
fn collect_gas_transfers_both() {
    let (dex, _, _) = liquidity_fixture();
    assert_eq!(collect_after(&[1, 2]), vec![dex.token(1), dex.token(2)]);
}

#[test]
fn collect_gas_transfers_token0_only() {
    let (dex, _, _) = liquidity_fixture();
    assert_eq!(collect_after(&[1]), vec![dex.token(1)]);
}

#[test]
fn collect_gas_transfers_token1_only() {
    let (dex, _, _) = liquidity_fixture();
    assert_eq!(collect_after(&[2]), vec![dex.token(2)]);
}

/// The last removal deletes the position; its number is never used again.
#[test]
fn burn_deletes_the_token() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 100);
    let removed = dex.remove_to_balance(owner, opened.position, None);
    assert!(removed.closed);
    assert_eq!(dex.live.position(opened.position), None);
    assert_eq!(
        dex.add(owner, opened.position, desired(10, 10), Source::DexBalance),
        Err(LiquidityFailure::PositionNotFound(opened.position))
    );
    let next = open_full(&mut dex, pool, owner, 100);
    assert!(next.position > opened.position);
    dex.check();
}

/// Two full range positions (25% and 75% of the liquidity) share the fees of a 3,333,333
/// token0 swap: 2,501 and 7,503.
fn fee_shares() -> (Dex, [PositionId; 2], Account) {
    let (mut dex, pool, owner) = liquidity_fixture();
    let range = (min_tick(3_000), max_tick(3_000));
    let first = dex
        .open(owner, pool, range, desired(100, 100), Source::DexBalance)
        .unwrap();
    let second = dex
        .open(owner, pool, range, desired(300, 300), Source::DexBalance)
        .unwrap();
    let request = exact_input(1, &[(2, MEDIUM)]);
    dex.swap(&request, balance_swap(wallet(), 3_333_333, 0))
        .unwrap();
    (dex, [first.position, second.position], owner)
}

#[test]
fn ten_k_of_token0_fees_collect_expected_amounts() {
    let (dex, positions, owner) = fee_shares();
    for (position, expected) in positions.into_iter().zip([2_501, 7_503]) {
        let mut dry_run = Overlay::new(&dex.live);
        let args = collect_args(owner, position, Destination::DexBalance(owner));
        let collected = ops::collect_fees(&mut dry_run, &args, dex.next_commit()).unwrap();
        assert_eq!((collected.fees0, collected.fees1), (expected, 0));
    }
}

#[test]
fn ten_k_of_token0_fees_collect_actually_collected() {
    let (mut dex, positions, owner) = fee_shares();
    for (position, expected) in positions.into_iter().zip([2_501, 7_503]) {
        let to = Destination::Wallet(owner);
        let collected = dex.collect(collect_args(owner, position, to)).unwrap();
        let [Delivery::Wallet {
            to,
            token,
            amount,
            fee,
            ..
        }] = collected.deliveries[..]
        else {
            panic!("one withdrawal");
        };
        assert_eq!(
            (to, token, amount + fee, fee),
            (owner, dex.token(1), expected, TOKEN_FEE)
        );
    }
    dex.check();
}

// The other liquidity rules.

#[test]
fn liquidity_refusals_write_nothing() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 1_000);
    let (events, live) = (dex.events.len(), dex.live.clone());
    let now = dex.next_commit().now;
    let open = |range: (i32, i32), amounts: LiquidityAmounts| OpenPositionArgs {
        owner,
        source: Source::DexBalance,
        pool,
        tick_lower: range.0,
        tick_upper: range.1,
        amounts,
        deadline: None,
        deposits: [None, None],
    };
    let late = OpenPositionArgs {
        deadline: Some(now - 1),
        ..open(full(), desired(10, 10))
    };
    let deadline = LiquidityFailure::DeadlinePassed {
        deadline: now - 1,
        now,
    };
    assert_eq!(open_args(&mut dex, late), Err(deadline.clone()));
    let misaligned = |tick| LiquidityFailure::TickMisaligned {
        tick,
        tick_spacing: 60,
    };
    let refusals = [
        (
            (60, 0),
            LiquidityFailure::TicksMisordered {
                tick_lower: 60,
                tick_upper: 0,
            },
        ),
        (
            (-887_280, 887_280),
            LiquidityFailure::TickLowerOutOfBounds {
                tick_lower: -887_280,
            },
        ),
        (
            (-60, 887_280),
            LiquidityFailure::TickUpperOutOfBounds {
                tick_upper: 887_280,
            },
        ),
        ((-59, 61), misaligned(-59)),
        ((-60, 61), misaligned(61)),
    ];
    for (range, failure) in refusals {
        assert_eq!(
            open_args(&mut dex, open(range, desired(10, 10))),
            Err(failure)
        );
    }
    assert_eq!(
        open_args(&mut dex, open(full(), desired(0, 0))),
        Err(LiquidityFailure::ZeroLiquidity)
    );
    // Liquidity past u128, then liquidity past i128 (a change of liquidity is signed): both
    // amounts too large. Then liquidity past the most one tick may hold.
    let above_i128 = (1u128 << 127) + (1u128 << 126);
    for amount in [u128::MAX, above_i128] {
        assert_eq!(
            open_args(&mut dex, open(full(), desired(amount, amount))),
            Err(LiquidityFailure::AmountTooLarge)
        );
    }
    let amount = 10u128.pow(35);
    assert_eq!(
        open_args(&mut dex, open(full(), desired(amount, amount))),
        Err(LiquidityFailure::TickLiquidityOverflow { tick: min_tick(60) })
    );
    let tight = LiquidityAmounts {
        amount0_min: 11,
        ..desired(10, 10)
    };
    assert_eq!(
        open_args(&mut dex, open(full(), tight)),
        Err(LiquidityFailure::PriceSlippageCheck {
            amount0: 10,
            amount1: 10,
            amount0_min: 11,
            amount1_min: 0
        })
    );
    let late_add = AddLiquidityArgs {
        from: owner,
        source: Source::DexBalance,
        position: opened.position,
        amounts: desired(10, 10),
        deadline: Some(now - 1),
        deposits: [None, None],
    };
    assert_eq!(add_args(&mut dex, late_add), Err(deadline));
    assert_eq!(
        dex.add(
            wallet(),
            opened.position,
            desired(10, 10),
            Source::DexBalance
        ),
        Err(LiquidityFailure::NotOwner {
            position: opened.position,
            owner
        })
    );
    assert_eq!((dex.events.len(), &dex.live), (events, &live));
    for (switch, source) in [
        (PauseSwitch::AddLiquidity, Source::DexBalance),
        (PauseSwitch::Deposits, Source::Wallet),
    ] {
        pause(&mut dex, switch, true);
        assert_eq!(
            dex.open(owner, pool, full(), desired(10, 10), source),
            Err(LiquidityFailure::Paused(switch))
        );
        pause(&mut dex, switch, false);
    }
    for (switch, to) in [
        (PauseSwitch::RemoveLiquidity, Destination::DexBalance(owner)),
        (PauseSwitch::Withdrawals, Destination::Wallet(owner)),
    ] {
        pause(&mut dex, switch, true);
        let args = RemoveLiquidityArgs {
            to,
            ..remove_args(owner, opened.position, None)
        };
        assert_eq!(dex.remove(args), Err(LiquidityFailure::Paused(switch)));
        let collect = collect_args(owner, opened.position, to);
        assert_eq!(dex.collect(collect), Err(LiquidityFailure::Paused(switch)));
        pause(&mut dex, switch, false);
    }
    pause_token(&mut dex, 2, true);
    let paused = LiquidityFailure::TokenPaused(dex.token(2));
    let source = Source::DexBalance;
    let open = dex.open(owner, pool, full(), desired(10, 10), source);
    assert_eq!(open.unwrap_err(), paused);
    let add = dex.add(owner, opened.position, desired(10, 10), source);
    assert_eq!(add.unwrap_err(), paused);
    let remove = dex.remove(remove_args(owner, opened.position, None));
    assert_eq!(remove.unwrap_err(), paused);
    pause_token(&mut dex, 2, false);
    dex.check();
}

/// An open or add paid from the wallet uses what the liquidity needs and sends the rest back
/// above the fee; at or below the fee the rest stays in the DEX balance.
#[test]
fn wallet_paid_liquidity_returns_the_unused_amounts() {
    let (mut dex, pool, owner) = liquidity_fixture();
    let token2 = dex.token(2);
    // Above the price the range takes only token0: all of token1 goes back.
    let opened = dex
        .open(
            owner,
            pool,
            (60, 600),
            desired(1_000, 1_000),
            Source::Wallet,
        )
        .unwrap();
    assert_eq!(opened.amount1, 0);
    assert_eq!(opened.deposits.len(), 2);
    let sent_back = opened.returned.iter().any(|delivery| {
        matches!(
            delivery,
            Delivery::Wallet { token, amount, fee, .. } if *token == token2 && amount + fee == 1_000
        )
    });
    assert!(sent_back);
    let added = dex
        .add(owner, opened.position, desired(1_000, 5), Source::Wallet)
        .unwrap();
    let kept = Delivery::DexBalance {
        account: owner,
        token: token2,
        amount: 5,
    };
    assert!(added.returned.contains(&kept));
    dex.check();
}

/// Fees a position earned stay on it through an add, and the removal pays them.
#[test]
fn earned_fees_stay_on_the_position_through_adds() {
    let (mut dex, position, owner) = earning_position();
    let added = dex
        .add(owner, position, desired(1_000, 1_000), Source::DexBalance)
        .unwrap();
    assert!(added.fees_owed0 > 0);
    assert_eq!(added.fees_owed1, 0);
    let removed = dex.remove_to_balance(owner, position, None);
    assert_eq!((removed.fees0, removed.fees1), (added.fees_owed0, 0));
    dex.check();
}

// The minimums of a removal count what lands, per token, earned fees included.

/// A full range position that earned fees in token0 only, and its owner.
fn earning_position() -> (Dex, PositionId, Account) {
    let (mut dex, pool, owner) = liquidity_fixture();
    let opened = open_full(&mut dex, pool, owner, 1_000_000);
    let request = exact_input(1, &[(2, MEDIUM)]);
    dex.swap(&request, balance_swap(wallet(), 100_000, 0))
        .unwrap();
    (dex, opened.position, owner)
}

/// What a full removal would take out, by a dry run.
fn dry_removal(dex: &Dex, position: PositionId, owner: Account) -> LiquidityRemoved {
    let mut dry_run = Overlay::new(&dex.live);
    let args = remove_args(owner, position, None);
    ops::remove_liquidity(&mut dry_run, &args, dex.next_commit()).unwrap()
}

/// Principal and fees of a full removal, per token.
fn totals(dex: &Dex, position: PositionId, owner: Account) -> (u128, u128) {
    let dry = dry_removal(dex, position, owner);
    (dry.amount0 + dry.fees0, dry.amount1 + dry.fees1)
}

fn remove_with(
    dex: &mut Dex,
    position: PositionId,
    owner: Account,
    minimums: (u128, u128),
    to: Destination,
) -> Result<LiquidityRemoved, LiquidityFailure> {
    dex.remove(RemoveLiquidityArgs {
        amount0_min: minimums.0,
        amount1_min: minimums.1,
        to,
        ..remove_args(owner, position, None)
    })
}

/// The same minimums pass into the DEX balance, where the whole total lands, and fail into
/// the wallet, where only the fee makes the difference.
#[test]
fn remove_minimum_counts_the_wallet_fee() {
    let (mut dex, position, owner) = earning_position();
    let (total0, total1) = totals(&dex, position, owner);
    let minimums = (total0, total1);
    let mut into_balance = dex.clone();
    let to_balance = Destination::DexBalance(owner);
    assert!(remove_with(&mut into_balance, position, owner, minimums, to_balance).is_ok());
    into_balance.check();
    let (events, live) = (dex.events.len(), dex.live.clone());
    let to_wallet = Destination::Wallet(owner);
    assert_eq!(
        remove_with(&mut dex, position, owner, minimums, to_wallet),
        Err(LiquidityFailure::PriceSlippageCheck {
            amount0: total0 - TOKEN_FEE,
            amount1: total1 - TOKEN_FEE,
            amount0_min: total0,
            amount1_min: total1,
        })
    );
    assert_eq!((dex.events.len(), &dex.live), (events, &live));
}

/// A minimum above the principal alone is met by the fees on top of it.
#[test]
fn remove_minimum_counts_earned_fees() {
    let (mut dex, position, owner) = earning_position();
    let dry = dry_removal(&dex, position, owner);
    assert!(dry.fees0 > 0);
    let landed0 = dry.amount0 + dry.fees0;
    let to = Destination::DexBalance(owner);
    assert_eq!(
        remove_with(&mut dex, position, owner, (landed0 + 1, 0), to),
        Err(LiquidityFailure::PriceSlippageCheck {
            amount0: landed0,
            amount1: dry.amount1 + dry.fees1,
            amount0_min: landed0 + 1,
            amount1_min: 0,
        })
    );
    let removed = remove_with(&mut dex, position, owner, (landed0, 0), to).unwrap();
    assert!(removed.amount0 < landed0);
    assert_eq!(removed.amount0 + removed.fees0, landed0);
    dex.check();
}

/// A total for a wallet at or below the token's fee lands in the owner's DEX balance in full, and
/// counts in full against the minimum.
#[test]
fn remove_minimum_counts_a_total_at_or_below_the_fee_in_full() {
    let (mut dex, pool, owner) = liquidity_fixture();
    // Below the price the range takes only token1; this one pays out less than the fee.
    let opened = dex
        .open(
            owner,
            pool,
            (-600, -60),
            desired(0, TOKEN_FEE),
            Source::DexBalance,
        )
        .unwrap();
    let (total0, total1) = totals(&dex, opened.position, owner);
    assert_eq!(total0, 0);
    assert!(total1 > 0 && total1 <= TOKEN_FEE);
    let before = dex.balance(owner, dex.token(2));
    let to = Destination::Wallet(owner);
    let removed = remove_with(&mut dex, opened.position, owner, (0, total1), to).unwrap();
    let kept = Delivery::DexBalance {
        account: owner,
        token: dex.token(2),
        amount: total1,
    };
    assert_eq!(removed.deliveries, vec![kept]);
    assert_eq!(dex.balance(owner, dex.token(2)), before + total1);
    dex.check();
}

#[test]
fn remove_minimum_of_exactly_the_landed_amount_passes() {
    let (mut dex, position, owner) = earning_position();
    let (total0, total1) = totals(&dex, position, owner);
    let minimums = (total0 - TOKEN_FEE, total1 - TOKEN_FEE);
    let to = Destination::Wallet(owner);
    let removed = remove_with(&mut dex, position, owner, minimums, to).unwrap();
    assert_eq!(removed.deliveries.len(), 2);
    for delivery in &removed.deliveries {
        assert!(matches!(delivery, Delivery::Wallet { fee: TOKEN_FEE, .. }));
    }
    dex.check();
}

// Crediting deposits, and refunds.

/// A `deposit` call whose answer was lost is credited once when it settles.
#[test]
fn a_settled_deposit_is_credited_once() {
    let (mut dex, _, owner) = liquidity_fixture();
    let token = dex.token(1);
    let transfer = dex.lose_deposit(owner, token, 500, Purpose::Deposit);
    let before = dex.balance(owner, token);
    let settled = dex.settle(transfer).unwrap();
    assert!(matches!(
        settled,
        SettledDeposit::Credited { deposit, .. }
            if deposit.from == owner && deposit.token == token && deposit.amount == 500
    ));
    assert_eq!(dex.balance(owner, token), before + 500);
    let missing = Err(DepositFailure::TransferNotFound(transfer));
    assert_eq!(dex.settle(transfer), missing);
    dex.check();
}

#[test]
fn settle_refuses_a_withdrawal() {
    let (mut dex, trader) = router();
    let args = SwapArgs {
        to: Destination::Wallet(trader),
        ..balance_swap(trader, 1_000, 0)
    };
    let swapped = dex.swap(&exact_input(1, &[(2, MEDIUM)]), args).unwrap();
    let Delivery::Wallet { transfer, .. } = swapped.delivery else {
        panic!("a withdrawal");
    };
    assert_eq!(
        dex.settle(transfer),
        Err(DepositFailure::NotADeposit(transfer))
    );
}

#[test]
fn refunds_go_back_to_the_wallet_above_the_fee() {
    let (mut dex, _, owner) = liquidity_fixture();
    let (token1, token2) = (dex.token(1), dex.token(2));
    let failed = |text: &str| RefundReason::OperationFailed {
        error: ErrorText::new(text),
    };
    let deposits = [
        dex.receipt(owner, token1, 1_000),
        dex.receipt(owner, token2, TOKEN_FEE),
    ];
    let refund = dex
        .refund_deposits(Purpose::Swap, failed("slippage"), &deposits)
        .unwrap();
    let kept = Delivery::DexBalance {
        account: owner,
        token: token2,
        amount: TOKEN_FEE,
    };
    assert!(matches!(
        refund.refunds[..],
        [Delivery::Wallet { amount, fee, .. }, second] if amount + fee == 1_000 && second == kept
    ));
    // A deposit that settles after its call ended is sent back.
    let transfer = dex.lose_deposit(owner, token1, 700, Purpose::Swap);
    let Ok(SettledDeposit::Refunded(refund)) = dex.settle(transfer) else {
        panic!("a late deposit is sent back");
    };
    assert!(matches!(
        refund.refunds[..],
        [Delivery::Wallet { amount, fee, .. }] if amount + fee == 700
    ));
    // The other deposit of a call failed and none landed: nothing to send.
    let other = RefundReason::OtherDepositFailed {
        token: token2,
        transfer: None,
    };
    let refund = dex.refund_deposits(Purpose::Swap, other, &[]).unwrap();
    assert_eq!(refund.refunds, Vec::new());
    // Withdrawals paused: everything stays in the DEX balance.
    pause(&mut dex, PauseSwitch::Withdrawals, true);
    let deposits = [dex.receipt(owner, token1, 1_000)];
    let refund = dex
        .refund_deposits(Purpose::Swap, failed("paused"), &deposits)
        .unwrap();
    let kept = Delivery::DexBalance {
        account: owner,
        token: token1,
        amount: 1_000,
    };
    assert_eq!(refund.refunds, vec![kept]);
    // A late deposit settles only from its journal record.
    let late = RefundReason::LateSettle {
        transfer: TransferId(999),
        block_index: 1,
        duplicate: false,
    };
    assert_eq!(
        dex.refund_deposits(Purpose::Swap, late, &[]),
        Err(DepositFailure::LateSettle(TransferId(999)))
    );
    assert_eq!(
        dex.settle(TransferId(999)),
        Err(DepositFailure::TransferNotFound(TransferId(999)))
    );
    dex.check();
}

// The re-run of a log.

/// Every engine event is executed again; a settled withdrawal only closes its record.
#[test]
fn rerun_executes_every_engine_event_and_applies_settled_withdrawals() {
    let (mut dex, trader) = router();
    let args = SwapArgs {
        to: Destination::Wallet(trader),
        ..balance_swap(trader, 1_000, 0)
    };
    let swapped = dex.swap(&exact_input(1, &[(2, MEDIUM)]), args).unwrap();
    let Delivery::Wallet { transfer, .. } = swapped.delivery else {
        panic!("a withdrawal");
    };
    dex.settle_withdrawal(transfer);
    let report = replay::rerun(&dex.events).unwrap();
    assert_eq!(report.divergences, Vec::new());
    assert_eq!(report.events, dex.events.len());
    // Six settled deposits, two pools, two opens and the swap; not the settled withdrawal.
    assert_eq!(report.rerun, 6 + 2 + 2 + 1);
    dex.check();
}

/// A record whose intent no longer runs is reported as refused, at that event only.
#[test]
fn rerun_reports_a_refused_intent() {
    let (mut dex, trader) = router();
    let request = exact_input(1, &[(2, MEDIUM)]);
    dex.swap(&request, balance_swap(trader, 1_000, 0)).unwrap();
    let mut events = dex.events.clone();
    let last = events.len() - 1;
    let EventKind::Swapped(swapped) = &mut events[last].kind else {
        panic!("a swap");
    };
    swapped.amount_limit = u128::MAX;
    let report = replay::rerun(&events).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence");
    };
    assert_eq!(divergence.event.0, u64::try_from(last).unwrap());
    assert!(matches!(
        divergence.refused,
        Some(RerunFailure::Swap(SwapFailure::TooLittleReceived { .. }))
    ));
    assert_eq!(divergence.payload, None);
}
