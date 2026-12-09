//! The engine at its extremes: a ladder of 10,000 initialized ticks, prices at both ends of
//! the range, liquidity at the per-tick maximum, amounts at `i128::MAX` and `u128::MAX`, and
//! a spacing-1 swap over every bitmap word of the range against the step cap. Every case
//! ends with every invariant checked; a refused call writes nothing.

mod pool_support;

use alloy_primitives::aliases::U160;
use pool_support::dex::{balance_swap, desired, exact_input, Dex};
use pool_support::engine::Engine;
use pool_support::{encode_price_sqrt, max_tick, min_tick, other, wallet, E18};
use swapic_dex_core::events::Source;
use swapic_dex_core::math::tick_math::{
    get_sqrt_price_at_tick, MAX_SQRT_PRICE, MAX_TICK, MIN_SQRT_PRICE, MIN_TICK,
};
use swapic_dex_core::ops::LiquidityFailure;
use swapic_dex_core::pool::{self, HopOutcome, PoolError, StepBudget, SwapAmount};
use swapic_dex_core::store::Overlay;
use swapic_dex_core::tick::{max_liquidity_per_tick, TickError};

const LOWEST: u32 = 100;
const MEDIUM: u32 = 3_000;

fn price_at(tick: i32) -> U160 {
    get_sqrt_price_at_tick(tick).unwrap()
}

/// Swaps on a budget of `steps` passes without writing anything.
fn swap_on_budget(
    pool: &Engine,
    (zero_for_one, amount, limit): (bool, SwapAmount, Option<U160>),
    steps: u32,
) -> Result<HopOutcome, PoolError> {
    let mut scratch = Overlay::new(&pool.store);
    let mut budget = StepBudget::new(steps);
    let outcome = pool::swap(
        &mut scratch,
        pool.pool,
        zero_for_one,
        amount,
        limit,
        0,
        &mut budget,
    )?;
    assert_eq!(budget.used(), outcome.steps);
    Ok(outcome)
}

/// The liquidity of the ladder's position starting at `lower`: it changes from one tick to
/// the next, so every crossing moves the active liquidity.
fn rung(lower: i32) -> u128 {
    E18 + u128::try_from(lower.rem_euclid(7)).unwrap() * E18 / 10
}

/// 10,000 one-tick positions side by side on spacing 1 initialize every tick from -5,000 to
/// 5,000. A swap down to tick -5,000 crosses 5,001 of them, one pass each, and one back up to
/// tick 5,000 crosses all 10,001. Every position earns its share of each swap's fees, lost
/// only to rounding, and a budget one pass short stops the way up.
#[test]
fn a_ladder_of_ten_thousand_initialized_ticks() {
    let mut pool = Engine::new(500, 1, encode_price_sqrt(1, 1));
    for lower in -5_000..5_000 {
        pool.mint(wallet(), lower, lower + 1, rung(lower)).unwrap();
    }
    assert!((-5_000..=5_000).all(|tick| pool.tick(tick).is_some()));
    assert_eq!(pool.state().liquidity, rung(0));
    pool.check();

    let down = pool
        .swap(true, SwapAmount::ExactIn(u128::MAX), Some(price_at(-5_000)))
        .unwrap();
    assert!(!down.filled);
    assert_eq!(down.steps, 5_001);
    assert_eq!((down.tick_after, down.liquidity_after), (-5_001, 0));
    pool.check();

    let way_up = (false, SwapAmount::ExactIn(u128::MAX), Some(price_at(5_000)));
    let short = swap_on_budget(&pool, way_up, 10_000);
    assert_eq!(short, Err(PoolError::TooManySteps { limit: 10_000 }));
    let up = pool.swap(way_up.0, way_up.1, way_up.2).unwrap();
    assert_eq!(up.steps, 10_001);
    assert_eq!((up.tick_after, up.liquidity_after), (5_000, 0));
    pool.check();

    let (mut fees0, mut fees1) = (0, 0);
    for lower in -5_000..5_000 {
        pool.poke(wallet(), lower, lower + 1).unwrap();
        let (earned0, earned1) = pool.collect(wallet(), lower, lower + 1).unwrap();
        assert_eq!(earned0 > 0, lower < 0, "token0 fees of {lower}");
        assert!(earned1 > 0, "token1 fees of {lower}");
        fees0 += earned0;
        fees1 += earned1;
    }
    assert!(fees0 <= down.lp_fee && down.lp_fee - fees0 <= 2 * 5_001);
    assert!(fees1 <= up.lp_fee && up.lp_fee - fees1 <= 2 * 10_001);
    pool.check();
}

/// A full range position on spacing 1 covers every price. Swaps with no limit and more
/// input than the pool can take drive the price to the lowest the loop allows, one above
/// the minimum, then to one below the maximum, then back to the middle; the active liquidity
/// never leaves the position and the amounts, near 10^37, stay exact.
#[test]
fn prices_reach_both_ends_of_the_range() {
    let mut pool = Engine::new(LOWEST, 1, encode_price_sqrt(1, 1));
    pool.mint(wallet(), MIN_TICK, MAX_TICK, E18).unwrap();

    let down = pool.swap_exact0_for1(u128::MAX);
    assert!(!down.filled);
    assert_eq!(down.sqrt_price_after, MIN_SQRT_PRICE + U160::ONE);
    assert_eq!((down.tick_after, down.liquidity_after), (MIN_TICK, E18));
    pool.check();
    assert_eq!(
        pool.swap(true, SwapAmount::ExactIn(1), None),
        Err(PoolError::PriceLimitAlreadyExceeded {
            sqrt_price: MIN_SQRT_PRICE + U160::ONE,
            limit: MIN_SQRT_PRICE + U160::ONE,
        })
    );

    let up = pool.swap_exact1_for0(u128::MAX);
    assert!(!up.filled);
    assert_eq!(up.sqrt_price_after, MAX_SQRT_PRICE - U160::ONE);
    assert_eq!((up.tick_after, up.liquidity_after), (MAX_TICK - 1, E18));
    assert!(up.amount_in > 10u128.pow(37) && up.amount_out > 10u128.pow(37));
    pool.check();

    let back = pool.swap_to_lower_price(price_at(0));
    assert_eq!((back.tick_after, back.liquidity_after), (-1, E18));
    pool.check();
    let (amount0, amount1) = pool.burn(wallet(), MIN_TICK, MAX_TICK, E18).unwrap();
    assert!(amount0 > 0 && amount1 > 0);
    pool.collect(wallet(), MIN_TICK, MAX_TICK).unwrap();
    pool.check();
}

/// 100 nested ranges, each at the per-tick maximum and sharing no tick, stack 100 times the
/// maximum as active liquidity; one more unit on any of their ticks is refused. A swap
/// through them all steps the liquidity down range by range, one back steps it up and down
/// again; burning everything leaves only rounding dust.
#[test]
fn liquidity_at_the_per_tick_maximum() {
    let mut pool = Engine::new(MEDIUM, 60, encode_price_sqrt(1, 1));
    let max = pool.max_liquidity_per_tick();
    for k in 1..=100 {
        pool.mint(wallet(), -60 * k, 60 * k, max).unwrap();
    }
    assert_eq!(pool.state().liquidity, 100 * max);
    let before = pool.store.clone();
    assert_eq!(
        pool.mint(other(), -60, 6_060, 1),
        Err(PoolError::Tick(TickError::TickLiquidityOverflow {
            tick: -60
        }))
    );
    assert_eq!(
        pool.mint(other(), -6_060, 6_000, 1),
        Err(PoolError::Tick(TickError::TickLiquidityOverflow {
            tick: 6_000
        }))
    );
    assert!(pool.store == before);
    pool.check();

    // Down: one pass on tick 0, where the price starts on a tick's edge, one per range and
    // one to the limit. Up: one per tick crossed and one to the limit.
    let down = pool.swap_to_lower_price(price_at(-6_060));
    assert_eq!(down.steps, 102);
    assert_eq!((down.tick_after, down.liquidity_after), (-6_060, 0));
    pool.check();
    let up = pool.swap_to_higher_price(price_at(6_060));
    assert_eq!(up.steps, 201);
    assert_eq!((up.tick_after, up.liquidity_after), (6_060, 0));
    pool.check();

    for k in 1..=100 {
        pool.burn(wallet(), -60 * k, 60 * k, max).unwrap();
        pool.collect(wallet(), -60 * k, 60 * k).unwrap();
    }
    // Rounding favors the pool, by about one unit at most per position on each mint, burn
    // and collect, and per pass of each swap.
    let dust = 3 * 100 + u128::from(down.steps + up.steps);
    let (reserve0, reserve1) = pool.reserves();
    assert!(
        reserve0 <= dust && reserve1 <= dust,
        "{reserve0} {reserve1}"
    );
    pool.check();
}

/// Swaps of `i128::MAX` and `u128::MAX`, in both modes, never overflow: on the deepest pool
/// an exact input of `i128::MAX` fills; an exact input of `u128::MAX` would take the reserve
/// past `u128` and an exact output of `i128::MAX` would need more than `u128` of input, so
/// both are refused and write nothing.
#[test]
fn amounts_at_i128_max() {
    let big = u128::try_from(i128::MAX).unwrap();
    let mut pool = Engine::new(MEDIUM, 60, encode_price_sqrt(1, 1));
    let max = pool.max_liquidity_per_tick();
    pool.mint(wallet(), min_tick(60), max_tick(60), max)
        .unwrap();
    let before = pool.store.clone();
    assert_eq!(
        pool.swap(true, SwapAmount::ExactIn(u128::MAX), None),
        Err(PoolError::ReserveOverflow(pool.pool))
    );
    assert_eq!(
        pool.swap(false, SwapAmount::ExactOut(big), None),
        Err(PoolError::AmountOverflow)
    );
    assert!(pool.store == before);

    let filled = pool.swap_exact0_for1(big);
    assert!(filled.filled);
    assert_eq!(filled.amount_in, big);
    assert!(filled.amount_out < max);
    pool.check();
    let back = pool.swap1_for_exact0(big / 2);
    assert_eq!(back.amount_out, big / 2);
    pool.check();
}

/// The operations at the same amounts: desired amounts of `i128::MAX` or `u128::MAX` buy more
/// liquidity than a signed change carries (`i128::MAX`), or more than `u128` holds, and are
/// refused as too large; a deposit of `i128::MAX` swapped whole through a pool near the
/// per-tick maximum fills, and the books still hold exactly what came in.
#[test]
fn operations_at_i128_max() {
    let big = u128::try_from(i128::MAX).unwrap();
    let mut dex = Dex::new(&[(MEDIUM, 60)], 2);
    let (token0, token1) = (dex.token(1), dex.token(2));
    let lp = other();
    dex.deposit(lp, token0, big);
    dex.deposit(lp, token1, big);
    let pool = dex
        .create_pool(1, 2, MEDIUM, encode_price_sqrt(1, 1))
        .unwrap();
    let full = (min_tick(60), max_tick(60));
    for amount in [big, u128::MAX] {
        let refused = dex.open(lp, pool, full, desired(amount, amount), Source::DexBalance);
        assert_eq!(refused, Err(LiquidityFailure::AmountTooLarge));
    }
    let near_max = max_liquidity_per_tick(60).unwrap() / 10 * 9;
    dex.open(
        lp,
        pool,
        full,
        desired(near_max, near_max),
        Source::DexBalance,
    )
    .unwrap();

    let trader = wallet();
    dex.deposit(trader, token0, big);
    let swapped = dex
        .swap(
            &exact_input(1, &[(2, MEDIUM)]),
            balance_swap(trader, big, 1),
        )
        .unwrap();
    assert_eq!(swapped.amount_in, big);
    assert!(swapped.amount_out < near_max);
    dex.check();
}

/// On spacing 1 with the only liquidity in the lowest word, a swap down from the middle takes
/// one pass for each of the about 3,466 empty words on the way. A budget of exactly the
/// passes it takes fills it; one less stops it with `TooManySteps`.
#[test]
fn a_spacing_1_swap_across_every_word_hits_the_step_cap() {
    let mut pool = Engine::new(LOWEST, 1, encode_price_sqrt(1, 1));
    pool.mint(wallet(), MIN_TICK, MIN_TICK + 256, E18).unwrap();
    let down = (true, SwapAmount::ExactIn(1_000), None);
    let outcome = swap_on_budget(&pool, down, u32::MAX).unwrap();
    assert!(outcome.filled);
    let words = u32::try_from(-MIN_TICK / 256).unwrap();
    assert!(outcome.steps >= words, "{}", outcome.steps);
    assert_eq!(
        swap_on_budget(&pool, down, outcome.steps - 1),
        Err(PoolError::TooManySteps {
            limit: outcome.steps - 1
        })
    );
    let swapped = pool.swap(down.0, down.1, down.2).unwrap();
    assert_eq!(swapped, outcome);
    pool.check();
}
