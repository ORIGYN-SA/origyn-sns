//! The old DEX's findings and hardening notes in the pool engine's area, one test each, by the
//! names the lead checks. `finding_c2_overlay_hops_see_prior_writes` runs hops the route
//! validation refuses (one pool twice), so it lives with the operations' unit tests.

mod pool_support;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use alloy_primitives::{aliases::U160, U256};
use pool_support::dex::{balance_swap, desired, exact_input, exact_output, Dex};
use pool_support::engine::Engine;
use pool_support::{encode_price_sqrt, expand, max_tick, min_tick, other, wallet, E18};
use proptest::prelude::*;
use swapic_dex_core::events::{Event, EventKind, RefundReason, Source};
use swapic_dex_core::journal::{ErrorText, Purpose};
use swapic_dex_core::math::tick_math::{get_sqrt_price_at_tick, MAX_SQRT_PRICE, MIN_SQRT_PRICE};
use swapic_dex_core::ops::{
    CollectFeesArgs, CreatePoolFailure, Destination, LiquidityAmounts, LiquidityFailure,
    RemoveLiquidityArgs, SwapFailure,
};
use swapic_dex_core::pool::{self, PoolError, StepBudget, SwapAmount};
use swapic_dex_core::replay::{self, ReplayError};
use swapic_dex_core::store::{Changes, StoreMut};
use swapic_dex_core::tick::{cross, FeeGrowth};
use swapic_dex_core::types::{Account, EventId, PoolId, PoolState, TickInfo};

const MEDIUM: u32 = 3_000;
const LOW: u32 = 500;

fn price_1_1() -> U256 {
    encode_price_sqrt(1, 1)
}

/// Four tokens, a medium pool between every two and a low pool between some, each with a
/// full range position and a narrow one; a trader holding every token.
fn market() -> (Dex, Account) {
    let mut dex = Dex::new(&[(LOW, 10), (MEDIUM, 60)], 4);
    let lp = other();
    let trader = wallet();
    for index in 1..=4 {
        let token = dex.token(index);
        dex.deposit(lp, token, expand(1_000));
        dex.deposit(trader, token, expand(1_000));
    }
    let pairs = [(1, 2), (1, 3), (1, 4), (2, 3), (2, 4), (3, 4)];
    for (a, b) in pairs {
        let pool = dex.create_pool(a, b, MEDIUM, price_1_1()).unwrap();
        dex.open_with(
            lp,
            pool,
            (min_tick(60), max_tick(60)),
            expand(10),
            expand(10),
        );
        dex.open_with(lp, pool, (-600, 600), expand(10), expand(10));
    }
    for (a, b) in [(1, 2), (3, 4)] {
        let pool = dex
            .create_pool(a, b, LOW, encode_price_sqrt(11, 10))
            .unwrap();
        dex.open_with(lp, pool, (-1_000, 3_000), expand(5), expand(5));
    }
    dex.check();
    (dex, trader)
}

fn route_strategy() -> impl Strategy<Value = (Vec<u8>, Vec<u32>, bool, u128)> {
    (
        Just(vec![1_u8, 2, 3, 4]).prop_shuffle(),
        2_usize..=4,
        proptest::collection::vec(prop_oneof![Just(MEDIUM), Just(LOW)], 3),
        any::<bool>(),
        1_u128..=expand(30),
    )
        .prop_map(|(tokens, length, fees, exact_in, amount)| {
            let tokens: Vec<u8> = tokens.into_iter().take(length).collect();
            // A low pool only joins 1 and 2, and 3 and 4.
            let fees = tokens
                .windows(2)
                .zip(fees)
                .map(|(pair, fee)| {
                    let (a, b) = (pair[0].min(pair[1]), pair[0].max(pair[1]));
                    if fee == LOW && ((a, b) == (1, 2) || (a, b) == (3, 4)) {
                        LOW
                    } else {
                        MEDIUM
                    }
                })
                .collect();
            (tokens, fees, exact_in, amount)
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Random routes, each with its input debited and its output credited, never change a
    /// token's total books: the balances, reserves and protocol fees hold exactly what was
    /// deposited, before and after every swap.
    #[test]
    fn finding_1_random_routes_keep_books(
        swaps in proptest::collection::vec(route_strategy(), 1..6),
        divisor in prop_oneof![Just(0_u8), 4_u8..=10],
    ) {
        let (mut dex, trader) = market();
        dex.set_config(|config| config.protocol_fee_divisor = divisor);
        for (tokens, fees, exact_in, amount) in swaps {
            let hops: Vec<(u8, u32)> = tokens[1..].iter().copied().zip(fees.iter().copied()).collect();
            let (request, limit) = if exact_in {
                (exact_input(tokens[0], &hops), 0)
            } else {
                let path: Vec<(u8, u32)> = tokens[..tokens.len() - 1]
                    .iter()
                    .copied()
                    .zip(fees.iter().copied())
                    .collect();
                (exact_output(&path, tokens[tokens.len() - 1]), u128::MAX)
            };
            let first = dex.token(tokens[0]);
            let last = dex.token(tokens[tokens.len() - 1]);
            let (before_in, before_out) = (dex.balance(trader, first), dex.balance(trader, last));
            if let Ok(swapped) = dex.swap(&request, balance_swap(trader, amount, limit)) {
                prop_assert_eq!(dex.balance(trader, first), before_in - swapped.amount_in);
                prop_assert_eq!(dex.balance(trader, last), before_out + swapped.amount_out);
            }
            dex.check();
        }
    }
}

/// A log with every operation of the engine: pools, deposits, opens from the DEX balance and
/// from the wallet, adds, swaps both ways and to a wallet, collects, removes, a refund, and
/// two deposits whose answers were lost: one credited, one sent back late.
fn every_operation() -> Dex {
    let (mut dex, trader) = market();
    let token1 = dex.token(1);
    let pool = dex.create_pool(1, 2, LOW, encode_price_sqrt(1, 1));
    assert!(matches!(
        pool,
        Err(CreatePoolFailure::PoolAlreadyInitialized { .. })
    ));
    let pool = PoolId(0);
    let opened = dex
        .open(
            trader,
            pool,
            (-120, 120),
            desired(expand(1), expand(2)),
            Source::Wallet,
        )
        .unwrap();
    assert_eq!(opened.deposits.len(), 2);
    dex.add(
        trader,
        opened.position,
        desired(E18 / 2, E18 / 2),
        Source::DexBalance,
    )
    .unwrap();
    dex.swap(
        &exact_input(1, &[(2, MEDIUM), (3, MEDIUM)]),
        balance_swap(trader, E18, 0),
    )
    .unwrap();
    let mut to_wallet = balance_swap(trader, E18 / 3, dex.balance(trader, dex.token(3)));
    to_wallet.to = Destination::Wallet(trader);
    dex.swap(&exact_output(&[(3, MEDIUM), (2, MEDIUM)], 1), to_wallet)
        .unwrap();
    dex.collect(CollectFeesArgs {
        caller: trader.owner,
        position: opened.position,
        to: Destination::Wallet(trader),
    })
    .unwrap();
    dex.remove_to_balance(trader, opened.position, Some(E18 / 4));
    dex.remove_to_balance(trader, opened.position, None);
    let deposits = [dex.receipt(trader, token1, expand(1))];
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("slippage"),
    };
    dex.refund_deposits(Purpose::Swap, reason, &deposits)
        .unwrap();
    let credited = dex.lose_deposit(trader, token1, expand(1), Purpose::Deposit);
    dex.settle(credited).unwrap();
    let late = dex.lose_deposit(trader, token1, expand(1), Purpose::Swap);
    dex.settle(late).unwrap();
    dex.check();
    dex
}

/// The events the re-run executes again.
fn is_engine_event(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::PoolCreated { .. }
            | EventKind::Swapped(_)
            | EventKind::LiquidityAdded(_)
            | EventKind::LiquidityRemoved(_)
            | EventKind::FeesCollected(_)
            | EventKind::Deposited { .. }
            | EventKind::TransferSettled { .. }
            | EventKind::DepositRefunded { .. }
    )
}

/// Every copy of `changes` with one row left out.
fn one_row_dropped(changes: &Changes) -> Vec<Changes> {
    fn drop_each<T: Clone>(rows: &[T], set: impl Fn(Vec<T>) -> Changes) -> Vec<Changes> {
        (0..rows.len())
            .map(|index| {
                let mut kept = rows.to_vec();
                kept.remove(index);
                set(kept)
            })
            .collect()
    }
    let base = changes.clone();
    let mut copies = Vec::new();
    if changes.config.is_some() {
        copies.push(Changes {
            config: None,
            ..base.clone()
        });
    }
    if changes.counters.is_some() {
        copies.push(Changes {
            counters: None,
            ..base.clone()
        });
    }
    copies.extend(drop_each(&changes.tokens, |tokens| Changes {
        tokens,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.pools, |pools| Changes {
        pools,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.ticks, |ticks| Changes {
        ticks,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.positions, |positions| Changes {
        positions,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.balances, |balances| Changes {
        balances,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.protocol_fees, |protocol_fees| Changes {
        protocol_fees,
        ..base.clone()
    }));
    copies.extend(drop_each(&changes.transfers, |transfers| Changes {
        transfers,
        ..base.clone()
    }));
    copies
}

/// Every operation's state writes are exactly the changes its event stores: re-running each
/// one writes the same rows, and a record with any one row left out, or one row too many,
/// diverges at that event and nowhere else (or, for a row that allocates an id, no longer
/// applies at that event).
#[test]
fn finding_c8_every_op_emits_changes() {
    let dex = every_operation();
    let events = &dex.events;
    let report = replay::rerun(events).unwrap();
    assert_eq!(report.divergences, Vec::new());
    let mut kinds = HashSet::new();
    let mut checked = 0;
    for (index, event) in events.iter().enumerate() {
        if !is_engine_event(event) {
            continue;
        }
        kinds.insert(std::mem::discriminant(&event.kind));
        let id = EventId(u64::try_from(index).unwrap());
        let mut extra = event.changes.clone();
        extra
            .balances
            .push((pool_support::account(99), dex.token(1), 1));
        let mut tampered_copies = one_row_dropped(&event.changes);
        assert!(!tampered_copies.is_empty(), "event {index} writes nothing");
        tampered_copies.push(extra);
        for tampered in tampered_copies {
            let mut log = events[..index].to_vec();
            log.push(Event {
                changes: tampered,
                ..event.clone()
            });
            // The record no longer matches the re-run, or no longer even applies (a row
            // that allocates an id left out).
            match replay::rerun(&log) {
                Ok(report) => {
                    let diverged: Vec<EventId> =
                        report.divergences.iter().map(|d| d.event).collect();
                    assert_eq!(diverged, vec![id], "event {index}");
                }
                Err(ReplayError::Apply { event, .. }) => assert_eq!(event, id),
                // A swap re-runs from its request, which no row of its record changes.
                Err(error @ ReplayError::SwapRefused { .. }) => {
                    panic!("event {index}: {error:?}")
                }
            }
            checked += 1;
        }
    }
    assert_eq!(kinds.len(), 8, "every engine event kind is in the log");
    assert!(checked > 50);
}

/// A step at zero liquidity moves the price to the next initialized tick without taking
/// input, and the loop crosses it into the liquidity beyond, as Uniswap does: both ways.
#[test]
fn finding_c9_zero_liquidity_step_crosses() {
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    pool.mint(wallet(), -600, -300, E18).unwrap();
    pool.mint(wallet(), 300, 600, E18).unwrap();
    assert_eq!(pool.state().liquidity, 0);
    let down = pool.swap_exact0_for1(expand(1) / 1_000);
    assert_eq!(down.amount_in, E18 / 1_000);
    assert!(down.amount_out > 0 && down.filled);
    assert!(down.steps >= 2);
    assert!(down.tick_after < -300 && down.tick_after >= -600);
    assert_eq!(down.liquidity_after, E18);
    pool.check();

    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    pool.mint(wallet(), 300, 600, E18).unwrap();
    let up = pool.swap1_for_exact0(E18 / 1_000);
    assert_eq!(up.amount_out, E18 / 1_000);
    assert!(up.tick_after >= 300 && up.tick_after < 600);
    assert_eq!(up.liquidity_after, E18);
    pool.check();
}

/// Adding liquidity fails when an amount it would take falls below its minimum, and writes
/// nothing; at the minimums it succeeds.
#[test]
fn finding_n1_min_amounts_enforced() {
    let (mut dex, trader) = market();
    let pool = PoolId(0);
    let range = (-1_200, 600);
    let first = dex
        .open(trader, pool, range, desired(E18, E18), Source::DexBalance)
        .unwrap();
    let (amount0, amount1) = (first.amount0, first.amount1);
    assert!(amount0 > 0 && amount1 > 0);
    let events = dex.events.len();
    let live = dex.live.clone();
    for (min0, min1) in [
        (amount0 + 1, 0),
        (0, amount1 + 1),
        (amount0 + 1, amount1 + 1),
    ] {
        let amounts = LiquidityAmounts {
            amount0_min: min0,
            amount1_min: min1,
            ..desired(E18, E18)
        };
        let refused = Err(LiquidityFailure::PriceSlippageCheck {
            amount0,
            amount1,
            amount0_min: min0,
            amount1_min: min1,
        });
        assert_eq!(
            dex.open(trader, pool, range, amounts, Source::DexBalance),
            refused
        );
        assert_eq!(
            dex.add(trader, first.position, amounts, Source::DexBalance),
            refused
        );
        assert_eq!((dex.events.len(), &dex.live), (events, &live));
    }
    let exact = LiquidityAmounts {
        amount0_min: amount0,
        amount1_min: amount1,
        ..desired(E18, E18)
    };
    let added = dex
        .add(trader, first.position, exact, Source::DexBalance)
        .unwrap();
    assert_eq!((added.amount0, added.amount1), (amount0, amount1));
    dex.check();
}

/// A pool can be created only between two approved tokens on an existing fee tier.
#[test]
fn finding_13_pool_needs_approved_tokens_and_tier() {
    let mut dex = Dex::new(&[(MEDIUM, 60)], 2);
    let price = price_1_1();
    assert_eq!(
        dex.create_pool(1, 3, MEDIUM, price),
        Err(CreatePoolFailure::TokenNotApproved(pool_support::ledger(3)))
    );
    assert_eq!(
        dex.create_pool(3, 4, MEDIUM, price),
        Err(CreatePoolFailure::TokenNotApproved(pool_support::ledger(3)))
    );
    assert_eq!(
        dex.create_pool(1, 2, LOW, price),
        Err(CreatePoolFailure::FeeTierNotFound(LOW))
    );
    assert_eq!(dex.events.len(), 3);
    let id = dex.create_pool(1, 2, MEDIUM, price).unwrap();
    assert_eq!(dex.pool(id).fee.pips(), MEDIUM);
    dex.check();
}

/// Swaps one pool on a budget of `limit` steps; nothing is written.
fn swap_on_budget(
    pool: &mut Engine,
    amount: u128,
    limit: u32,
) -> Result<pool::HopOutcome, PoolError> {
    let id = pool.pool;
    let before = pool.store.clone();
    let result = pool.run(|ov| {
        let mut budget = StepBudget::new(limit);
        let outcome = pool::swap(
            ov,
            id,
            true,
            SwapAmount::ExactIn(amount),
            None,
            0,
            &mut budget,
        )?;
        assert_eq!(budget.used(), outcome.steps);
        Ok(outcome)
    });
    pool.store = before;
    result
}

/// Every loop pass costs a step, passes over empty bitmap words included: with spacing 1 and
/// the only liquidity 20 words below the price, the swap takes at least 20 passes before it
/// fills, and one step less than it takes stops it with `TooManySteps`.
#[test]
fn finding_17_step_budget_counts_empty_words() {
    let mut pool = Engine::new(100, 1, price_1_1());
    let (lower, upper) = (-256 * 21, -256 * 20);
    pool.mint(wallet(), lower, upper, E18).unwrap();
    let outcome = swap_on_budget(&mut pool, 1_000, 1_000).unwrap();
    assert!(outcome.filled);
    assert!(outcome.steps >= 20, "{}", outcome.steps);
    assert_eq!(
        swap_on_budget(&mut pool, 1_000, outcome.steps - 1),
        Err(PoolError::TooManySteps {
            limit: outcome.steps - 1
        })
    );
    assert_eq!(swap_on_budget(&mut pool, 1_000, outcome.steps), Ok(outcome));
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            found.push(path);
        }
    }
}

/// The math, the pool engine and the swap loop print and log nothing: no source of theirs
/// names a print, debug or logging macro or crate.
#[test]
fn hardening_5_engine_prints_and_logs_nothing() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for module in ["math", "tick_bitmap", "tick", "position", "pool", "ops"] {
        sources(&src.join(module), &mut files);
    }
    assert!(files.len() > 15);
    let forbidden = [
        "print!",
        "println!",
        "eprint!",
        "eprintln!",
        "dbg!",
        "log::",
        "tracing::",
        "ic_cdk",
        "stdout",
        "stderr",
    ];
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for word in forbidden {
            assert!(!text.contains(word), "{} names {word}", file.display());
        }
    }
}

/// The protocol share of a swap fee is counted once: it goes to protocol fees, never into
/// the reserve. After every position is removed and its fees collected, the reserve holds
/// only rounding dust and the protocol fees hold exactly the share.
#[test]
fn hardening_13_protocol_share_counted_once() {
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    pool.divisor = 4;
    pool.mint(wallet(), min_tick(60), max_tick(60), expand(10))
        .unwrap();
    pool.mint(other(), -600, 600, expand(10)).unwrap();
    let (reserve0, reserve1) = pool.reserves();
    let outcome = pool.swap_exact0_for1(E18);
    assert!(outcome.protocol_fee > 0);
    assert_eq!(
        pool.reserves(),
        (
            reserve0 + E18 - outcome.protocol_fee,
            reserve1 - outcome.amount_out
        )
    );
    assert_eq!(pool.protocol_fees(), (outcome.protocol_fee, 0));
    pool.check();
    for (owner, lower, upper) in [(wallet(), min_tick(60), max_tick(60)), (other(), -600, 600)] {
        pool.burn(owner, lower, upper, expand(10)).unwrap();
        pool.collect(owner, lower, upper).unwrap();
    }
    let (dust0, dust1) = pool.reserves();
    assert!(dust0 <= 4 && dust1 <= 4, "{dust0} {dust1}");
    assert_eq!(pool.protocol_fees(), (outcome.protocol_fee, 0));
}

fn with_reserves(pool: &mut Engine, reserve0: u128, reserve1: u128) {
    let state = pool.state();
    pool.store.write_pool(
        pool.pool,
        PoolState {
            reserve0,
            reserve1,
            ..state
        },
    );
}

/// A reserve never goes below zero: taking out more than the reserve fails the whole
/// operation with `ReserveShortfall`, for a removal, a fee collection and a swap, and the
/// failed operation writes nothing.
#[test]
fn hardening_19_reserve_shortfall_fails_whole_op() {
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    pool.mint(wallet(), -600, 600, E18).unwrap();
    pool.swap_exact0_for1(E18 / 100);
    pool.poke(wallet(), -600, 600).unwrap();
    let shortfall = PoolError::ReserveShortfall(pool.pool);
    with_reserves(&mut pool, 1, 1);
    let before = pool.store.clone();
    assert_eq!(pool.burn(wallet(), -600, 600, E18), Err(shortfall));
    assert_eq!(pool.collect(wallet(), -600, 600), Err(shortfall));
    let swapped = pool.swap(true, SwapAmount::ExactIn(E18 / 100), None);
    assert_eq!(swapped, Err(shortfall));
    assert_eq!(pool.store, before);
}

/// Adding to an existing position amounts that give no liquidity fails with `ZeroLiquidity`
/// and writes nothing.
#[test]
fn hardening_20_zero_liquidity_add_to_existing_refused() {
    let (mut dex, trader) = market();
    let pool = PoolId(0);
    // Above the price the range takes only token0, so token1 alone buys no liquidity.
    let opened = dex
        .open(
            trader,
            pool,
            (600, 1_200),
            desired(E18, 0),
            Source::DexBalance,
        )
        .unwrap();
    assert!(opened.liquidity_added > 0);
    let events = dex.events.len();
    let live = dex.live.clone();
    for amounts in [desired(0, E18), desired(0, 0)] {
        assert_eq!(
            dex.add(trader, opened.position, amounts, Source::DexBalance),
            Err(LiquidityFailure::ZeroLiquidity)
        );
    }
    assert_eq!((dex.events.len(), &dex.live), (events, &live));
}

/// Fee growth inside a range and a position's checkpoints subtract with wrapping: a fee
/// growth that wraps past 2^256 during a swap still pays the position exactly its fees, in
/// debug and release.
#[test]
fn hardening_21_fee_growth_inside_wraps() {
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    let start = U256::MAX - U256::from(1_000_000_u64);
    pool.set_fee_growth(Some(start), Some(start));
    pool.mint(wallet(), -600, 600, E18).unwrap();
    let swapped = pool.swap_exact0_for1(E18 / 100);
    let global = pool.state().fee_growth_global0_x128;
    assert!(global < start, "the fee growth wrapped");
    pool.poke(wallet(), -600, 600).unwrap();
    let owed = pool.position(wallet(), -600, 600).unwrap().tokens_owed0;
    // The whole fee, less the rounding of one division.
    assert!(owed <= swapped.lp_fee && swapped.lp_fee <= owed + 1);
    // A position opened after the wrap starts from a wrapped checkpoint and earns from there;
    // token1's growth wraps during this swap. The two equal positions share its fee.
    pool.mint(other(), -600, 600, E18).unwrap();
    let second = pool.swap_exact1_for0(E18 / 100);
    assert!(pool.state().fee_growth_global1_x128 < start);
    pool.poke(wallet(), -600, 600).unwrap();
    pool.poke(other(), -600, 600).unwrap();
    let owed = pool.position(other(), -600, 600).unwrap().tokens_owed1;
    assert!(owed <= second.lp_fee / 2 && second.lp_fee / 2 <= owed + 1);
    assert_eq!(
        pool.position(wallet(), -600, 600).unwrap().tokens_owed1,
        owed
    );
    pool.check();
}

/// The minimum price is a valid start, as in Uniswap: the pool refuses any swap further
/// down and swaps upward. The same holds at the maximum price less one.
#[test]
fn hardening_32_pool_at_min_price() {
    let mut pool = Engine::new(MEDIUM, 60, U256::from(MIN_SQRT_PRICE));
    assert_eq!(pool.state().tick, -887_272);
    pool.mint(wallet(), min_tick(60), max_tick(60), E18)
        .unwrap();
    let start = MIN_SQRT_PRICE;
    assert_eq!(
        pool.swap(true, SwapAmount::ExactIn(1_000), None),
        Err(PoolError::PriceLimitAlreadyExceeded {
            sqrt_price: start,
            limit: start + U160::ONE
        })
    );
    let up = pool.swap_exact1_for0(1_000);
    assert!(up.amount_out > 0 && U256::from(up.sqrt_price_after) > U256::from(start));
    pool.check();

    let top = MAX_SQRT_PRICE - U160::ONE;
    let mut pool = Engine::new(MEDIUM, 60, U256::from(top));
    pool.mint(wallet(), min_tick(60), max_tick(60), E18)
        .unwrap();
    assert_eq!(
        pool.swap(false, SwapAmount::ExactIn(1_000), None),
        Err(PoolError::PriceLimitAlreadyExceeded {
            sqrt_price: top,
            limit: top
        })
    );
    let down = pool.swap_exact0_for1(1_000);
    assert!(down.amount_out > 0 && down.sqrt_price_after < top);
    pool.check();
}

/// Global fee growth adds with wrapping, as Uniswap's does, so it never stops a pool.
#[test]
fn hardening_80_global_fee_growth_wraps() {
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    pool.mint(wallet(), -600, 600, E18).unwrap();
    pool.set_fee_growth(Some(U256::MAX), Some(U256::MAX));
    let outcome = pool.swap_exact0_for1(E18 / 100);
    let growth = (U256::from(outcome.lp_fee) << 128) / U256::from(E18);
    assert_eq!(pool.state().fee_growth_global0_x128, growth - U256::ONE);
    let outcome = pool.swap_exact1_for0(E18 / 100);
    let growth = (U256::from(outcome.lp_fee) << 128) / U256::from(E18);
    assert_eq!(pool.state().fee_growth_global1_x128, growth - U256::ONE);
}

/// Crossing a tick flips its outside fee growth with wrapping subtraction: global below
/// outside gives global - outside mod 2^256, the same in debug and release.
#[test]
fn hardening_81_cross_flips_outside_with_wrapping() {
    let info = TickInfo {
        liquidity_gross: 1,
        liquidity_net: 1,
        fee_growth_outside0_x128: U256::from(10),
        fee_growth_outside1_x128: U256::MAX,
    };
    let global = FeeGrowth {
        token0: U256::from(3),
        token1: U256::from(5),
    };
    let crossed = cross(info, global);
    assert_eq!(crossed.fee_growth_outside0_x128, U256::MAX - U256::from(6));
    assert_eq!(crossed.fee_growth_outside1_x128, U256::from(6));

    // In a pool: the global wraps during the swap, then the swap ends exactly on tick -60
    // and crosses it.
    let mut pool = Engine::new(MEDIUM, 60, price_1_1());
    let start = U256::MAX - U256::from(1_000_u64);
    pool.set_fee_growth(Some(start), None);
    pool.mint(wallet(), -60, 60, E18).unwrap();
    pool.mint(other(), min_tick(60), max_tick(60), E18).unwrap();
    let before = pool.tick(-60).unwrap().fee_growth_outside0_x128;
    assert_eq!(before, start);
    let target = get_sqrt_price_at_tick(-60).unwrap();
    pool.swap(true, SwapAmount::ExactIn(u128::MAX), Some(target))
        .unwrap();
    assert_eq!(pool.state().tick, -61);
    let global = pool.state().fee_growth_global0_x128;
    assert!(global < start);
    let after = pool.tick(-60).unwrap().fee_growth_outside0_x128;
    assert_eq!(after, global.wrapping_sub(before));
    pool.check();
}

fn swap_case() -> impl Strategy<Value = (bool, bool, u128, u8)> {
    (any::<bool>(), any::<bool>(), 1_u128..=expand(50), 4_u8..=10)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// With the protocol fee on, each step's share comes out of that step's fee without
    /// underflow, and the trader's amounts, the price and the tick equal a fee-off swap.
    #[test]
    fn hardening_82_protocol_share_per_step(
        (zero_for_one, exact_in, amount, divisor) in swap_case(),
        fee in prop_oneof![Just(100_u32), Just(500), Just(3_000), Just(10_000), 1_u32..1_000_000],
    ) {
        let build = |divisor: u8| {
            let mut pool = Engine::new(fee, 60, price_1_1());
            pool.divisor = divisor;
            pool.mint(wallet(), min_tick(60), max_tick(60), expand(10)).unwrap();
            pool.mint(other(), -600, 600, expand(10)).unwrap();
            pool.mint(other(), -1_200, -300, expand(5)).unwrap();
            pool.mint(other(), 300, 1_200, expand(5)).unwrap();
            pool
        };
        let mut off = build(0);
        let mut on = build(divisor);
        let amount = if exact_in { SwapAmount::ExactIn(amount) } else { SwapAmount::ExactOut(amount) };
        let off_outcome = off.swap(zero_for_one, amount, None);
        let on_outcome = on.swap(zero_for_one, amount, None);
        let (off_outcome, on_outcome) = match (off_outcome, on_outcome) {
            (Ok(off), Ok(on)) => (off, on),
            (off, on) => {
                prop_assert_eq!(off, on);
                return Ok(());
            }
        };
        prop_assert_eq!(on_outcome.amount_in, off_outcome.amount_in);
        prop_assert_eq!(on_outcome.amount_out, off_outcome.amount_out);
        prop_assert_eq!(on_outcome.sqrt_price_after, off_outcome.sqrt_price_after);
        prop_assert_eq!(on_outcome.tick_after, off_outcome.tick_after);
        prop_assert_eq!(on_outcome.lp_fee + on_outcome.protocol_fee, off_outcome.lp_fee);
        let whole = off_outcome.lp_fee / u128::from(divisor);
        prop_assert!(on_outcome.protocol_fee <= whole);
        prop_assert!(whole <= on_outcome.protocol_fee + u128::from(on_outcome.steps));
        on.check();
    }
}

#[test]
fn hardening_19_holds_in_the_remove_operation() {
    // The operation maps the engine's shortfall to its own failure and writes nothing.
    let (mut dex, trader) = market();
    let opened = dex.open_with(trader, PoolId(0), (-600, 600), E18, E18);
    let state = dex.pool(PoolId(0));
    dex.live.write_pool(
        PoolId(0),
        PoolState {
            reserve0: 0,
            ..state
        },
    );
    let live = dex.live.clone();
    let result = dex.remove(RemoveLiquidityArgs {
        caller: trader.owner,
        position: opened.position,
        liquidity: None,
        amount0_min: 0,
        amount1_min: 0,
        to: Destination::DexBalance(trader),
        deadline: None,
    });
    assert_eq!(result, Err(LiquidityFailure::ReserveShortfall(PoolId(0))));
    assert_eq!(dex.live, live);
    let swap = dex.swap(
        &exact_input(2, &[(1, MEDIUM)]),
        balance_swap(trader, E18, 0),
    );
    assert_eq!(swap, Err(SwapFailure::ReserveShortfall { pool: PoolId(0) }));
    assert_eq!(dex.live, live);
}
