//! Uniswap v4-core tests of the pool where they test our semantics: the reads of
//! `StateLibrary.t.sol` (as reads of our rows), the liquidity and swap values of
//! `PoolManager.t.sol`, the rules of `PoolManagerInitialize.t.sol`, the amounts and salts of
//! `ModifyLiquidity.t.sol`, and the fuzz tests of the `Pool`, `Position` and `Tick` libraries.
//!
//! Differences from v4, as designed:
//! - There are no salts: every open makes a new numbered position, and an add names the
//!   number. v4's "same salt" is an add to the same number, "another salt" a second open.
//! - The protocol fee is `1 / divisor` of each step's fee, as in v3, not v4's pips of the
//!   swap amount: the protocol fee tests check that share with v4's swaps. Collecting it is a
//!   governance action of the canister.
//! - The largest tick spacing is 16383, not 32767: the "weird pool" of the largest spacing
//!   uses 16383.
//! - A new position's checks run in our order: the ticks (ordered, in range, on the
//!   spacing), then the liquidity (positive, at most the per tick maximum), then the amounts.
//!   v4 checks the liquidity before the spacing.
//! - v4's ffi reference for liquidity amounts is replaced by the exact formulas in wide
//!   integers; our amounts match them exactly.

mod pool_support;

use alloy_primitives::{aliases::U160, U256, U512};
use pool_support::dex::Dex;
use pool_support::engine::Engine;
use pool_support::{account, expand, max_tick, min_tick, other, wallet, E18};
use proptest::prelude::*;
use swapic_dex_core::math::tick_math::{
    get_sqrt_price_at_tick, get_tick_at_sqrt_price, MAX_SQRT_PRICE, MAX_TICK, MAX_TICK_SPACING,
    MIN_SQRT_PRICE, MIN_TICK,
};
use swapic_dex_core::ops::CreatePoolFailure;
use swapic_dex_core::pool::{self, InvalidTicks, PoolError, SwapAmount};
use swapic_dex_core::store::{MemStore, Overlay, Store, StoreMut};
use swapic_dex_core::tick::{fee_growth_inside, max_liquidity_per_tick, FeeGrowth, TickError};
use swapic_dex_core::types::{
    Account, EventId, Fee, PoolId, PoolKey, PositionId, TickInfo, TickSpacing, TokenId,
};

const SQRT_PRICE_1_1: u128 = 79_228_162_514_264_337_593_543_950_336;
const SQRT_PRICE_1_2: u128 = 56_022_770_974_786_139_918_731_938_227;
const SQRT_PRICE_1_4: u128 = 39_614_081_257_132_168_796_771_975_168;
const SPACING: i32 = 60;

fn price_1_1() -> U256 {
    U256::from(SQRT_PRICE_1_1)
}

fn limit(price: u128) -> Option<U160> {
    Some(U160::from(price))
}

/// The default pool of v4's tests: fee 3000, spacing 60, price 1:1.
fn default_pool() -> Engine {
    Engine::new(3_000, SPACING, price_1_1())
}

/// `StateLibrary`'s fixture for slot0 and the tick reads: two ranges of 10,000e18, then a
/// 100e18 token0 swap that crosses tick -60.
fn crossed_pool() -> Engine {
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, expand(10_000)).unwrap();
    pool.mint(wallet(), -600, 600, expand(10_000)).unwrap();
    pool.swap_exact0_for1(expand(100));
    assert_eq!(pool.state().tick, -139);
    pool
}

/// `PoolManager.t.sol`'s pool: 1e18 on (-120, 120) at 1:1.
fn manager_pool() -> Engine {
    let mut pool = default_pool();
    pool.mint(wallet(), -120, 120, E18).unwrap();
    pool
}

fn global(pool: &Engine) -> FeeGrowth {
    let state = pool.state();
    FeeGrowth {
        token0: state.fee_growth_global0_x128,
        token1: state.fee_growth_global1_x128,
    }
}

/// `StateLibrary.getFeeGrowthInside`, computed live from the rows.
fn live_fee_growth_inside(pool: &Engine, lower: i32, upper: i32) -> FeeGrowth {
    fee_growth_inside(
        pool.tick(lower).as_ref(),
        pool.tick(upper).as_ref(),
        lower,
        upper,
        pool.state().tick,
        global(pool),
    )
}

/// The bitmap word and bit of an initialized tick, by hand.
fn word_and_bit(tick: i32, spacing: i32) -> (i16, usize) {
    let compressed = tick.div_euclid(spacing);
    let word = i16::try_from(compressed >> 8).unwrap();
    let bit = usize::try_from(compressed.rem_euclid(256)).unwrap();
    (word, bit)
}

fn bit(index: usize) -> U256 {
    U256::ONE << index
}

fn ceil_div(numerator: U512, denominator: U512) -> U512 {
    numerator.div_ceil(denominator)
}

/// What adding `liquidity` on `[lower, upper)` at `price` costs, from the exact formulas
/// rounded up (in place of v4's ffi script).
fn reference_amounts(price: U256, lower: i32, upper: i32, liquidity: u128) -> (U512, U512) {
    let a = U512::from(get_sqrt_price_at_tick(lower).unwrap());
    let b = U512::from(get_sqrt_price_at_tick(upper).unwrap());
    let p = U512::from(price);
    let l = U512::from(liquidity);
    let q96 = U512::ONE << 96;
    let amount0 = |low: U512, high: U512| ceil_div(l * q96 * (high - low), low * high);
    let amount1 = |low: U512, high: U512| ceil_div(l * (high - low), q96);
    let tick = get_tick_at_sqrt_price(U160::from(price)).unwrap();
    if tick < lower {
        (amount0(a, b), U512::ZERO)
    } else if tick < upper {
        (amount0(p, b), amount1(a, p))
    } else {
        (U512::ZERO, amount1(a, b))
    }
}

fn check_reference(pool: &mut Engine, lower: i32, upper: i32, liquidity: u128) {
    let price = pool.state().sqrt_price_x96;
    let (amount0, amount1) = pool.mint(wallet(), lower, upper, liquidity).unwrap();
    let expected = reference_amounts(price, lower, upper, liquidity);
    assert_eq!((U512::from(amount0), U512::from(amount1)), expected);
    pool.check();
}

/// v4's `Fuzzers.boundTicks`: ticks rounded toward zero onto the spacing, sorted, and made
/// different.
fn bound_ticks(a: i32, b: i32, spacing: i32) -> (i32, i32) {
    let (mut lower, mut upper) = (a / spacing * spacing, b / spacing * spacing);
    if lower > upper {
        std::mem::swap(&mut lower, &mut upper);
    }
    if lower == upper {
        if lower == min_tick(spacing) {
            upper += spacing;
        } else {
            lower -= spacing;
        }
    }
    (lower, upper)
}

fn usable_tick() -> impl Strategy<Value = i32> {
    min_tick(SPACING)..=max_tick(SPACING)
}

/// A range of the default pool and a liquidity up to `most`. At 1:1 every range costs at
/// most its liquidity in each token, so every such liquidity can be paid.
fn fuzzy_position(most: u128) -> impl Strategy<Value = ((i32, i32), u128)> {
    (usable_tick(), usable_tick(), 1..=most)
        .prop_map(|(a, b, liquidity)| (bound_ticks(a, b, SPACING), liquidity))
}

fn max_per_tick() -> u128 {
    max_liquidity_per_tick(SPACING).unwrap()
}

#[test]
fn test_get_slot0() {
    let pool = crossed_pool();
    let state = pool.state();
    assert_eq!(state.tick, -139);
    assert_eq!(
        state.sqrt_price_x96,
        U256::from(78_680_104_762_184_586_858_280_382_455_u128)
    );
    assert_eq!(pool.protocol_fees(), (0, 0));
    assert_eq!(state.fee.pips(), 3_000);
}

#[test]
fn test_get_tick_liquidity() {
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, expand(10)).unwrap();
    let lower = pool.tick(-60).unwrap();
    assert_eq!(
        (lower.liquidity_gross, lower.liquidity_net),
        (expand(10), 10 * E18 as i128)
    );
    let upper = pool.tick(60).unwrap();
    assert_eq!(
        (upper.liquidity_gross, upper.liquidity_net),
        (expand(10), -10 * E18 as i128)
    );
}

#[test]
fn test_get_fee_growth_globals0() {
    let liquidity = expand(10_000);
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, liquidity).unwrap();
    assert_eq!(global(&pool), FeeGrowth::default());
    let outcome = pool.swap_exact0_for1(expand(10));
    assert_eq!(outcome.lp_fee, expand(10) * 3 / 1_000);
    let expected = (U256::from(expand(10) * 3 / 1_000) << 128) / U256::from(liquidity);
    assert_eq!(global(&pool).token0, expected);
    assert_eq!(global(&pool).token1, U256::ZERO);
}

#[test]
fn test_get_fee_growth_globals1() {
    let liquidity = expand(10_000);
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, liquidity).unwrap();
    assert_eq!(global(&pool), FeeGrowth::default());
    let outcome = pool.swap_exact1_for0(expand(10));
    assert_eq!(outcome.lp_fee, expand(10) * 3 / 1_000);
    let expected = (U256::from(expand(10) * 3 / 1_000) << 128) / U256::from(liquidity);
    assert_eq!(global(&pool).token0, U256::ZERO);
    assert_eq!(global(&pool).token1, expected);
}

#[test]
fn test_get_liquidity() {
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, expand(10)).unwrap();
    pool.mint(wallet(), -120, 120, expand(10)).unwrap();
    assert_eq!(pool.state().liquidity, expand(20));
}

#[test]
fn test_get_tick_bitmap() {
    let mut pool = default_pool();
    pool.mint(wallet(), -300, 300, expand(10_000)).unwrap();
    let (word, bit_pos) = word_and_bit(-300, SPACING);
    assert_eq!((word, bit_pos), (-1, 251));
    assert_eq!(pool.store.bitmap_word(pool.pool, word), bit(bit_pos));
    let (word, bit_pos) = word_and_bit(300, SPACING);
    assert_eq!((word, bit_pos), (0, 5));
    assert_eq!(pool.store.bitmap_word(pool.pool, word), bit(bit_pos));
}

#[test]
fn test_get_position_info() {
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, expand(10_000)).unwrap();
    pool.swap_exact0_for1(expand(10));
    assert_ne!(pool.state().tick, -139);
    pool.poke(wallet(), -60, 60).unwrap();
    let position = pool.position(wallet(), -60, 60).unwrap();
    assert_eq!(position.liquidity, expand(10_000));
    assert_ne!(position.fee_growth_inside0_last_x128, U256::ZERO);
    assert_eq!(position.fee_growth_inside1_last_x128, U256::ZERO);
}

#[test]
fn test_get_tick_fee_growth_outside() {
    let pool = crossed_pool();
    let crossed = pool.tick(-60).unwrap();
    assert_eq!(
        crossed.fee_growth_outside0_x128,
        U256::from(3_076_214_778_951_936_192_155_253_373_200_636_u128)
    );
    assert_eq!(crossed.fee_growth_outside1_x128, U256::ZERO);
    let above = pool.tick(60).unwrap();
    assert_eq!(above.fee_growth_outside0_x128, U256::ZERO);
    assert_eq!(above.fee_growth_outside1_x128, U256::ZERO);
}

#[test]
fn test_get_tick_info() {
    let pool = crossed_pool();
    let info = pool.tick(-60).unwrap();
    assert_eq!(info.liquidity_gross, expand(10_000));
    assert_eq!(info.liquidity_net, 10_000 * E18 as i128);
    assert_ne!(info.fee_growth_outside0_x128, U256::ZERO);
    assert_eq!(info.fee_growth_outside1_x128, U256::ZERO);
    assert_eq!(pool.liquidity_gross(-60), info.liquidity_gross);
}

#[test]
fn test_get_fee_growth_inside() {
    let mut pool = crossed_pool();
    let live = live_fee_growth_inside(&pool, -60, 60);
    pool.poke(wallet(), -60, 60).unwrap();
    let position = pool.position(wallet(), -60, 60).unwrap();
    assert_ne!(live.token0, U256::ZERO);
    assert_eq!(position.fee_growth_inside0_last_x128, live.token0);
    assert_eq!(position.fee_growth_inside1_last_x128, live.token1);
}

#[test]
fn test_get_position_liquidity() {
    let mut pool = default_pool();
    pool.mint(wallet(), -60, 60, expand(10_000)).unwrap();
    assert_eq!(
        pool.position(wallet(), -60, 60).unwrap().liquidity,
        expand(10_000)
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn test_fuzz_get_tick_liquidity(((lower, upper), liquidity) in fuzzy_position(max_per_tick())) {
        let mut pool = default_pool();
        pool.mint(wallet(), lower, upper, liquidity).unwrap();
        let delta = i128::try_from(liquidity).unwrap();
        let low = pool.tick(lower).unwrap();
        prop_assert_eq!((low.liquidity_gross, low.liquidity_net), (liquidity, delta));
        let high = pool.tick(upper).unwrap();
        prop_assert_eq!((high.liquidity_gross, high.liquidity_net), (liquidity, -delta));
    }

    #[test]
    fn test_fuzz_get_tick_liquidity_two_positions(
        ((lower_a, upper_a), liquidity_a) in fuzzy_position(max_per_tick() / 2),
        ((lower_b, upper_b), liquidity_b) in fuzzy_position(max_per_tick() / 2),
    ) {
        let mut pool = default_pool();
        pool.mint(wallet(), lower_a, upper_a, liquidity_a).unwrap();
        pool.mint(other(), lower_b, upper_b, liquidity_b).unwrap();
        let (a, b) = (i128::try_from(liquidity_a).unwrap(), i128::try_from(liquidity_b).unwrap());
        // Each tick holds the sum of what the two positions put there.
        let mut expected = std::collections::BTreeMap::<i32, (u128, i128)>::new();
        for (tick, liquidity, net) in [
            (lower_a, liquidity_a, a),
            (upper_a, liquidity_a, -a),
            (lower_b, liquidity_b, b),
            (upper_b, liquidity_b, -b),
        ] {
            let entry = expected.entry(tick).or_default();
            entry.0 += liquidity;
            entry.1 += net;
        }
        for (tick, (liquidity, net)) in expected {
            let info = pool.tick(tick).unwrap();
            prop_assert_eq!((info.liquidity_gross, info.liquidity_net), (liquidity, net));
        }
        pool.check();
    }

    #[test]
    fn test_fuzz_get_liquidity(((lower, upper), liquidity) in fuzzy_position(max_per_tick())) {
        let mut pool = default_pool();
        pool.mint(wallet(), lower, upper, liquidity).unwrap();
        let tick = pool.state().tick;
        let expected = if tick < lower || tick >= upper { 0 } else { liquidity };
        prop_assert_eq!(pool.state().liquidity, expected);
    }

    #[test]
    fn test_fuzz_get_tick_bitmap(((lower, upper), liquidity) in fuzzy_position(max_per_tick())) {
        let mut pool = default_pool();
        pool.mint(wallet(), lower, upper, liquidity).unwrap();
        let (word, low_bit) = word_and_bit(lower, SPACING);
        let (upper_word, high_bit) = word_and_bit(upper, SPACING);
        let expected = if word == upper_word { bit(low_bit) | bit(high_bit) } else { bit(low_bit) };
        prop_assert_eq!(pool.store.bitmap_word(pool.pool, word), expected);
    }

    #[test]
    fn test_fuzz_get_position_info(
        ((lower, upper), liquidity) in fuzzy_position(max_per_tick()),
        amount in 1..=i128::MAX.unsigned_abs(),
        zero_for_one in any::<bool>(),
    ) {
        let mut pool = default_pool();
        let (paid0, paid1) = pool.mint(wallet(), lower, upper, liquidity).unwrap();
        let zero_for_one = if paid0 == 0 { true } else if paid1 == 0 { false } else { zero_for_one };
        pool.swap(zero_for_one, SwapAmount::ExactIn(amount), None).unwrap();
        pool.poke(wallet(), lower, upper).unwrap();
        let position = pool.position(wallet(), lower, upper).unwrap();
        prop_assert_eq!(position.liquidity, liquidity);
        let (paid_side, other_side) = if zero_for_one {
            (position.fee_growth_inside0_last_x128, position.fee_growth_inside1_last_x128)
        } else {
            (position.fee_growth_inside1_last_x128, position.fee_growth_inside0_last_x128)
        };
        prop_assert_ne!(paid_side, U256::ZERO);
        prop_assert_eq!(other_side, U256::ZERO);
        pool.check();
    }

    #[test]
    fn test_fuzz_get_fee_growth_inside(
        ((lower, upper), liquidity) in fuzzy_position(max_per_tick() - expand(10_000)),
        zero_for_one in any::<bool>(),
    ) {
        let mut pool = default_pool();
        pool.mint(other(), min_tick(SPACING), max_tick(SPACING), expand(10_000)).unwrap();
        pool.mint(wallet(), lower, upper, liquidity).unwrap();
        pool.swap(zero_for_one, SwapAmount::ExactIn(expand(100)), None).unwrap();
        let live = live_fee_growth_inside(&pool, lower, upper);
        pool.poke(wallet(), lower, upper).unwrap();
        let position = pool.position(wallet(), lower, upper).unwrap();
        prop_assert_eq!(position.fee_growth_inside0_last_x128, live.token0);
        prop_assert_eq!(position.fee_growth_inside1_last_x128, live.token1);
    }

    #[test]
    fn test_fuzz_get_position_liquidity(
        ((lower_a, upper_a), liquidity_a) in fuzzy_position(max_per_tick()),
        ((lower_b, upper_b), liquidity_b) in fuzzy_position(max_per_tick()),
    ) {
        prop_assume!(
            lower_a != lower_b && lower_a != upper_b && lower_b != upper_a && upper_a != upper_b
        );
        let mut pool = default_pool();
        pool.mint(wallet(), lower_a, upper_a, liquidity_a).unwrap();
        pool.mint(wallet(), lower_b, upper_b, liquidity_b).unwrap();
        prop_assert_eq!(pool.position(wallet(), lower_a, upper_a).unwrap().liquidity, liquidity_a);
        prop_assert_eq!(pool.position(wallet(), lower_b, upper_b).unwrap().liquidity, liquidity_b);
    }
}

// PoolManager.t.sol

#[test]
fn test_add_liquidity_fails_if_not_initialized() {
    let mut pool = default_pool();
    let missing = PoolId(7);
    let result = pool.run(|ov| pool::open_position(ov, wallet(), missing, -120, 120, 1));
    assert_eq!(result, Err(PoolError::PoolNotInitialized(missing)));
}

#[test]
fn test_remove_liquidity_fails_if_not_initialized() {
    // Positions live in pools, so a pool that does not exist has none to remove from.
    let mut pool = default_pool();
    let missing = PositionId(7);
    let result = pool.run(|ov| pool::modify_liquidity(ov, missing, -(E18 as i128)));
    assert_eq!(result, Err(PoolError::PositionNotFound(missing)));
}

#[test]
fn test_add_liquidity_succeeds_if_initialized() {
    let mut pool = default_pool();
    check_reference(&mut pool, -120, 120, E18);
    let position = pool.position(wallet(), -120, 120).unwrap();
    assert_eq!(position.liquidity, E18);
    assert_eq!(pool.state().liquidity, E18);
}

#[test]
fn test_remove_liquidity_succeeds_if_initialized() {
    let mut pool = default_pool();
    let paid = pool.mint(wallet(), -120, 120, E18).unwrap();
    let out = pool.burn(wallet(), -120, 120, E18).unwrap();
    assert_eq!((out.0 + 1, out.1 + 1), paid);
    assert_eq!((pool.tick(-120), pool.tick(120)), (None, None));
    assert_eq!(pool.state().liquidity, 0);
    pool.check();
}

#[test]
fn test_add_liquidity_gas() {
    let mut pool = manager_pool();
    check_reference(&mut pool, -300, -180, E18);
}

#[test]
fn test_add_liquidity_second_addition_same_range_gas() {
    let mut pool = manager_pool();
    let first = pool.mint(wallet(), -300, -180, E18).unwrap();
    let second = pool.mint(wallet(), -300, -180, E18).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.0, 0);
    assert_eq!(
        pool.position(wallet(), -300, -180).unwrap().liquidity,
        expand(2)
    );
}

#[test]
fn test_remove_liquidity_gas() {
    let mut pool = manager_pool();
    let paid = pool.mint(wallet(), -300, -180, E18).unwrap();
    let out = pool.burn(wallet(), -300, -180, E18).unwrap();
    assert_eq!((out.0, out.1 + 1), paid);
    assert_eq!((pool.tick(-300), pool.tick(-180)), (None, None));
    pool.check();
}

#[test]
fn test_remove_liquidity_some_liquidity_remains_gas() {
    let mut pool = manager_pool();
    pool.mint(wallet(), -300, -180, E18).unwrap();
    pool.burn(wallet(), -300, -180, E18 / 2).unwrap();
    assert_eq!(
        pool.position(wallet(), -300, -180).unwrap().liquidity,
        E18 / 2
    );
    assert_eq!(
        (pool.liquidity_gross(-300), pool.liquidity_gross(-180)),
        (E18 / 2, E18 / 2)
    );
    pool.check();
}

#[test]
fn test_swap_fails_if_not_initialized() {
    let mut pool = default_pool();
    let missing = PoolId(7);
    let result = pool.run(|ov| {
        let mut budget = pool::StepBudget::new(100);
        pool::swap(
            ov,
            missing,
            true,
            SwapAmount::ExactIn(100),
            limit(SQRT_PRICE_1_2),
            0,
            &mut budget,
        )
    });
    assert_eq!(result, Err(PoolError::PoolNotInitialized(missing)));
}

/// v4's `Swap` event of `SWAP_PARAMS` (100 token0 in, limit 1:2): the pool gets 100 and pays
/// 98, ending at this price on tick -1 with 1e18 active.
#[test]
fn test_swap_succeeds_if_initialized() {
    let mut pool = manager_pool();
    let outcome = pool
        .swap(true, SwapAmount::ExactIn(100), limit(SQRT_PRICE_1_2))
        .unwrap();
    assert_eq!((outcome.amount_in, outcome.amount_out), (100, 98));
    assert_eq!(
        outcome.sqrt_price_after,
        U160::from(79_228_162_514_264_329_749_955_861_424_u128)
    );
    assert_eq!((outcome.tick_after, outcome.liquidity_after), (-1, E18));
    assert_eq!(pool.state().fee.pips(), 3_000);
    pool.check();
}

#[test]
fn test_swap_against_liquidity_gas() {
    let mut pool = manager_pool();
    pool.swap(true, SwapAmount::ExactIn(100), limit(SQRT_PRICE_1_2))
        .unwrap();
    let before = pool.state().sqrt_price_x96;
    let outcome = pool
        .swap(true, SwapAmount::ExactIn(100), limit(SQRT_PRICE_1_4))
        .unwrap();
    assert_eq!((outcome.amount_in, outcome.amount_out), (100, 98));
    assert!(pool.state().sqrt_price_x96 < before);
    assert_eq!(pool.state().tick, -1);
    pool.check();
}

/// The same swap with the protocol fee off and at `divisor`: the trader's amounts are the
/// same, and the protocol share is booked in the input token only.
fn protocol_fee_swap(
    divisor: u8,
    zero_for_one: bool,
    amount: SwapAmount,
    price_limit: Option<U160>,
) {
    let mut off = manager_pool();
    let mut on = manager_pool();
    on.divisor = divisor;
    let off_outcome = off.swap(zero_for_one, amount, price_limit).unwrap();
    let on_outcome = on.swap(zero_for_one, amount, price_limit).unwrap();
    assert_eq!(on_outcome.amount_in, off_outcome.amount_in);
    assert_eq!(on_outcome.amount_out, off_outcome.amount_out);
    assert_eq!(
        on_outcome.lp_fee + on_outcome.protocol_fee,
        off_outcome.lp_fee
    );
    let (fees_in, fees_out) = if zero_for_one {
        on.protocol_fees()
    } else {
        let (token0, token1) = on.protocol_fees();
        (token1, token0)
    };
    assert_eq!((fees_in, fees_out), (on_outcome.protocol_fee, 0));
    if divisor == 0 {
        assert_eq!(on_outcome.protocol_fee, 0);
    } else {
        let whole = off_outcome.lp_fee / u128::from(divisor);
        let steps = u128::from(on_outcome.steps);
        assert!(on_outcome.protocol_fee <= whole && whole <= on_outcome.protocol_fee + steps);
    }
    on.check();
}

fn divisor() -> impl Strategy<Value = u8> {
    prop_oneof![Just(0_u8), 4_u8..=10]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn test_swap_accrues_protocol_fees(
        divisor in divisor(),
        exact_in in any::<bool>(),
        amount in 1..=i128::MAX.unsigned_abs(),
    ) {
        // Adding and removing liquidity books no protocol fee.
        let mut pool = manager_pool();
        pool.divisor = divisor;
        pool.burn(wallet(), -120, 120, E18).unwrap();
        pool.mint(wallet(), -120, 120, E18).unwrap();
        prop_assert_eq!(pool.protocol_fees(), (0, 0));
        let amount = if exact_in { SwapAmount::ExactIn(amount) } else { SwapAmount::ExactOut(amount) };
        protocol_fee_swap(divisor, false, amount, Some(MAX_SQRT_PRICE - U160::ONE));
    }
}

#[test]
fn test_collect_protocol_fees_erc20_accumulate_fees_gas() {
    // v4: 10 of a 10,000 token0 input at its largest protocol fee. Ours: 1/4 of the fee.
    protocol_fee_swap(4, true, SwapAmount::ExactIn(10_000), limit(SQRT_PRICE_1_2));
    let mut pool = manager_pool();
    pool.divisor = 4;
    let outcome = pool
        .swap(true, SwapAmount::ExactIn(10_000), limit(SQRT_PRICE_1_2))
        .unwrap();
    assert_eq!(outcome.lp_fee + outcome.protocol_fee, 30);
    assert_eq!(pool.protocol_fees(), (7, 0));
}

#[test]
fn test_collect_protocol_fees_erc20_accumulate_fees_exact_output() {
    protocol_fee_swap(4, true, SwapAmount::ExactOut(10_000), limit(SQRT_PRICE_1_2));
    let mut pool = manager_pool();
    pool.divisor = 4;
    let outcome = pool
        .swap(true, SwapAmount::ExactOut(10_000), limit(SQRT_PRICE_1_2))
        .unwrap();
    assert_eq!(outcome.amount_out, 10_000);
    let fee = outcome.lp_fee + outcome.protocol_fee;
    assert_eq!(pool.protocol_fees(), (fee / 4, 0));
}

#[test]
fn test_collect_protocol_fees_erc20_returns_all_fees_if0_is_provided_as_parameter() {
    let price_limit = Some(MAX_SQRT_PRICE - U160::ONE);
    protocol_fee_swap(4, false, SwapAmount::ExactIn(10_000), price_limit);
    let mut pool = manager_pool();
    pool.divisor = 4;
    pool.swap(false, SwapAmount::ExactIn(10_000), price_limit)
        .unwrap();
    assert_eq!(pool.protocol_fees(), (0, 7));
}

#[test]
fn test_get_position() {
    let pool = manager_pool();
    assert_eq!(pool.position(wallet(), -120, 120).unwrap().liquidity, E18);
}

// PoolManagerInitialize.t.sol

fn valid_price() -> impl Strategy<Value = U256> {
    let low = MIN_SQRT_PRICE.to::<u128>();
    prop_oneof![
        Just(U256::from(MIN_SQRT_PRICE)),
        Just(U256::from(MAX_SQRT_PRICE - U160::ONE)),
        (low..=u128::MAX).prop_map(U256::from),
        any::<[u8; 20]>().prop_map(|bytes| {
            let price = U256::from_be_slice(&bytes);
            let span = U256::from(MAX_SQRT_PRICE - MIN_SQRT_PRICE);
            U256::from(MIN_SQRT_PRICE) + price % span
        }),
    ]
}

/// Any 160 bit price, the bounds and their neighbours included.
fn any_price() -> impl Strategy<Value = U256> {
    let min = U256::from(MIN_SQRT_PRICE);
    let max = U256::from(MAX_SQRT_PRICE);
    prop_oneof![
        valid_price(),
        any::<[u8; 20]>().prop_map(|bytes| U256::from_be_slice(&bytes)),
        (0_u64..4).prop_map(move |offset| min - U256::from(2) + U256::from(offset)),
        (0_u64..4).prop_map(move |offset| max - U256::from(2) + U256::from(offset)),
        Just(U256::ZERO),
        Just(U256::from(U160::MAX)),
    ]
}

/// A DEX with two approved tokens (a third ledger is not approved) and three tiers.
fn initialize_dex() -> Dex {
    Dex::new(&[(500, 10), (3_000, 60), (10_000, 200)], 2)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn test_fuzz_initialize(
        token0 in 1_u8..=3,
        token1 in 1_u8..=3,
        fee in prop_oneof![Just(500_u32), Just(3_000), Just(10_000), Just(1_234)],
        price in any_price(),
    ) {
        let mut dex = initialize_dex();
        let result = dex.create_pool(token0, token1, fee, price);
        let valid_price = price >= U256::from(MIN_SQRT_PRICE) && price < U256::from(MAX_SQRT_PRICE);
        let expected = if token0 >= token1 {
            Some(CreatePoolFailure::TokensOutOfOrderOrEqual {
                token0: pool_support::ledger(token0),
                token1: pool_support::ledger(token1),
            })
        } else if token1 == 3 {
            Some(CreatePoolFailure::TokenNotApproved(pool_support::ledger(3)))
        } else if fee == 1_234 {
            Some(CreatePoolFailure::FeeTierNotFound(fee))
        } else if !valid_price {
            Some(CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96: price })
        } else {
            None
        };
        match expected {
            Some(failure) => prop_assert_eq!(result, Err(failure)),
            None => {
                let state = dex.pool(result.unwrap());
                prop_assert_eq!(state.sqrt_price_x96, price);
                prop_assert_eq!(state.tick, get_tick_at_sqrt_price(U160::from(price)).unwrap());
                prop_assert_eq!(state.liquidity, 0);
                dex.check();
            }
        }
    }

    #[test]
    fn test_initialize_succeeds_with_max_tick_spacing(price in valid_price()) {
        let mut dex = Dex::new(&[(3_000, TickSpacing::MAX)], 2);
        let id = dex.create_pool(1, 2, 3_000, price).unwrap();
        let state = dex.pool(id);
        prop_assert_eq!(state.tick_spacing.get(), TickSpacing::MAX);
        prop_assert_eq!(state.tick, get_tick_at_sqrt_price(U160::from(price)).unwrap());
    }

    #[test]
    fn test_initialize_reverts_with_identical_tokens(price in valid_price()) {
        let mut dex = initialize_dex();
        let (token0, token1) = (pool_support::ledger(1), pool_support::ledger(1));
        let refused = CreatePoolFailure::TokensOutOfOrderOrEqual { token0, token1 };
        prop_assert_eq!(dex.create_pool(1, 1, 3_000, price), Err(refused));
    }

    #[test]
    fn test_initialize_reverts_with_same_token_combo(price in valid_price()) {
        let mut dex = initialize_dex();
        let (token0, token1) = (pool_support::ledger(2), pool_support::ledger(1));
        let refused = CreatePoolFailure::TokensOutOfOrderOrEqual { token0, token1 };
        prop_assert_eq!(dex.create_pool(2, 1, 3_000, price), Err(refused));
    }

    #[test]
    fn test_initialize_reverts_when_pool_already_initialized(price in valid_price()) {
        let mut dex = initialize_dex();
        let id = dex.create_pool(1, 2, 3_000, price).unwrap();
        let refused = CreatePoolFailure::PoolAlreadyInitialized { pool_id: id };
        prop_assert_eq!(dex.create_pool(1, 2, 3_000, price), Err(refused));
    }

    #[test]
    fn test_pool_initialize(price in any_price()) {
        let key = PoolKey { token0: TokenId(0), token1: TokenId(1), fee: Fee::new(3_000).unwrap() };
        let spacing = TickSpacing::new(SPACING).unwrap();
        let result = pool::initialize(key, spacing, price, EventId(0));
        if price < U256::from(MIN_SQRT_PRICE) || price >= U256::from(MAX_SQRT_PRICE) {
            prop_assert_eq!(result, Err(PoolError::InvalidSqrtPrice { sqrt_price_x96: price }));
        } else {
            let state = result.unwrap();
            prop_assert_eq!(state.sqrt_price_x96, price);
            prop_assert_eq!(state.tick, get_tick_at_sqrt_price(U160::from(price)).unwrap());
            prop_assert!(state.tick < MAX_TICK && state.tick >= MIN_TICK);
        }
    }
}

#[test]
fn test_initialize_fails_if_tick_space_too_large() {
    assert!(TickSpacing::new(TickSpacing::MAX + 1).is_err());
    assert!(TickSpacing::new(MAX_TICK_SPACING).is_err());
}

#[test]
fn test_initialize_fails_if_tick_space_zero() {
    assert!(TickSpacing::new(0).is_err());
}

#[test]
fn test_initialize_fails_if_tick_space_neg() {
    assert!(TickSpacing::new(-1).is_err());
}

#[test]
fn test_initialize_gas() {
    let mut dex = initialize_dex();
    let id = dex.create_pool(1, 2, 3_000, price_1_1()).unwrap();
    let state = dex.pool(id);
    assert_eq!((state.tick, state.liquidity), (0, 0));
    assert_eq!(state.sqrt_price_x96, price_1_1());
    dex.check();
}

// ModifyLiquidity.t.sol

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn test_ffi_fuzz_add_liquidity_default_pool_returns_correct_liquidity_delta(
        ((lower, upper), liquidity) in fuzzy_position(max_per_tick()),
    ) {
        let mut pool = default_pool();
        check_reference(&mut pool, lower, upper, liquidity);
    }
}

#[test]
fn test_ffi_add_liqudity_weird_pool_0_returns_correct_liquidity_delta() {
    let spacing = TickSpacing::MAX;
    let mut pool = Engine::new(500, spacing, price_1_1());
    check_reference(
        &mut pool,
        spacing * -9,
        spacing * 4,
        16_787_899_214_600_939_458,
    );
}

#[test]
fn test_ffi_add_liqudity_weird_pool_1_returns_correct_liquidity_delta() {
    let mut pool = Engine::new(551, 1, price_1_1());
    check_reference(&mut pool, 10, 17, 922_871_614_499_955_267_459_963);
}

fn open(pool: &mut Engine, owner: Account, liquidity: u128) -> PositionId {
    let pool_id = pool.pool;
    let delta = i128::try_from(liquidity).unwrap();
    pool.run(|ov| pool::open_position(ov, owner, pool_id, -120, 120, delta))
        .unwrap()
        .0
}

fn add(pool: &mut Engine, id: PositionId, liquidity: u128) {
    let delta = i128::try_from(liquidity).unwrap();
    pool.run(|ov| pool::modify_liquidity(ov, id, delta))
        .unwrap();
}

fn liquidity(pool: &Engine, id: PositionId) -> u128 {
    pool.store.position(id).unwrap().liquidity
}

#[test]
fn test_modify_liquidity_same_position_zero_salt_is_updated() {
    let mut pool = default_pool();
    let id = open(&mut pool, wallet(), E18);
    assert_eq!(liquidity(&pool, id), E18);
    add(&mut pool, id, E18);
    assert_eq!(liquidity(&pool, id), expand(2));
}

#[test]
fn test_modify_liquidity_same_position_with_salt_is_updated() {
    let mut pool = default_pool();
    let first = open(&mut pool, wallet(), E18);
    let salted = open(&mut pool, wallet(), E18);
    add(&mut pool, salted, E18);
    assert_eq!(
        (liquidity(&pool, first), liquidity(&pool, salted)),
        (E18, expand(2))
    );
    pool.check();
}

#[test]
fn test_modify_liquidity_same_ticks_with_different_salt_is_not_updated() {
    let mut pool = default_pool();
    let salted = open(&mut pool, wallet(), E18);
    let plain = open(&mut pool, wallet(), E18);
    assert_ne!(salted, plain);
    assert_eq!(liquidity(&pool, salted), liquidity(&pool, plain));
    add(&mut pool, salted, E18);
    assert_eq!(
        (liquidity(&pool, salted), liquidity(&pool, plain)),
        (expand(2), E18)
    );
    assert_eq!(pool.liquidity_gross(-120), expand(3));
}

#[test]
fn test_modify_liquidity_same_salt_different_liquidity_routers_do_not_edit_same_position() {
    let mut pool = default_pool();
    let first = open(&mut pool, wallet(), E18);
    let second = open(&mut pool, account(2), expand(2));
    assert_eq!(
        (liquidity(&pool, first), liquidity(&pool, second)),
        (E18, expand(2))
    );
    assert_eq!(pool.store.position(second).unwrap().owner, account(2));
}

#[test]
fn test_gas_modify_liquidity_new_position() {
    let mut pool = default_pool();
    check_reference(&mut pool, -120, 120, E18);
}

#[test]
fn test_gas_modify_liquidity_update_same_position_with_salt() {
    let mut pool = default_pool();
    let first = pool.mint(wallet(), -120, 120, E18).unwrap();
    let second = pool.mint(wallet(), -120, 120, E18).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        pool.position(wallet(), -120, 120).unwrap().liquidity,
        expand(2)
    );
}

// Pool.t.sol

/// A tick for the fuzz tests: anywhere, near the bounds, or on the spacing.
fn fuzz_tick(spacing: i32) -> impl Strategy<Value = i32> {
    prop_oneof![
        -1_000_000_i32..=1_000_000,
        (MIN_TICK - 2)..=(MIN_TICK + 2),
        (MAX_TICK - 2)..=(MAX_TICK + 2),
        (-887_272 / spacing..=887_272 / spacing).prop_map(move |k| k * spacing),
    ]
}

fn liquidity_delta() -> impl Strategy<Value = i128> {
    prop_oneof![
        any::<i128>(),
        -2_i128..=2,
        1_i128..=i128::from(u64::MAX),
        (0_u32..=1_000)
            .prop_map(|offset| i128::try_from(u128::MAX / 2_000).unwrap() - i128::from(offset)),
    ]
}

/// The outcome our checks give a new position, in their order.
fn expected_open(
    price: U256,
    spacing: i32,
    lower: i32,
    upper: i32,
    delta: i128,
) -> Result<(), PoolError> {
    if lower >= upper {
        return Err(PoolError::InvalidTicks(InvalidTicks::TicksMisordered {
            tick_lower: lower,
            tick_upper: upper,
        }));
    }
    if lower < MIN_TICK {
        return Err(PoolError::InvalidTicks(
            InvalidTicks::TickLowerOutOfBounds { tick_lower: lower },
        ));
    }
    if upper > MAX_TICK {
        return Err(PoolError::InvalidTicks(
            InvalidTicks::TickUpperOutOfBounds { tick_upper: upper },
        ));
    }
    for tick in [lower, upper] {
        if tick % spacing != 0 {
            return Err(PoolError::InvalidTicks(InvalidTicks::TickMisaligned {
                tick,
                tick_spacing: spacing,
            }));
        }
    }
    if delta <= 0 {
        return Err(PoolError::ZeroLiquidity);
    }
    if delta.unsigned_abs() > max_liquidity_per_tick(spacing).unwrap() {
        return Err(PoolError::Tick(TickError::TickLiquidityOverflow {
            tick: lower,
        }));
    }
    let (amount0, amount1) = reference_amounts(price, lower, upper, delta.unsigned_abs());
    let most = U512::from(i128::MAX.unsigned_abs());
    if amount0 > most || amount1 > most {
        return Err(PoolError::AmountOverflow);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn test_modify_liquidity(
        price in valid_price(),
        (spacing, lower, upper) in prop_oneof![1_i32..=16_383, Just(1), Just(60), Just(16_383)]
            .prop_flat_map(|s| (Just(s), fuzz_tick(s), fuzz_tick(s))),
        delta in liquidity_delta(),
        near_max in prop::option::of(-1_i128..=1),
    ) {
        let most = i128::try_from(max_liquidity_per_tick(spacing).unwrap()).unwrap();
        let delta = near_max.map_or(delta, |offset| most + offset);
        let mut pool = Engine::new(3_000, spacing, price);
        let pool_id = pool.pool;
        let expected = expected_open(price, spacing, lower, upper, delta);
        let result = pool.run(|ov| pool::open_position(ov, wallet(), pool_id, lower, upper, delta));
        match expected {
            Ok(()) => {
                let (id, _) = result.unwrap();
                prop_assert_eq!(pool.store.position(id).unwrap().liquidity, delta.unsigned_abs());
                pool.check();
            }
            Err(error) => prop_assert_eq!(result.map(|_| ()), Err(error)),
        }
    }

    #[test]
    fn test_fuzz_swap(
        price in valid_price(),
        fee in prop_oneof![0_u32..1_000_000, Just(0), Just(999_999)],
        divisor in divisor(),
        zero_for_one in any::<bool>(),
        amount in prop_oneof![Just(0_u128), any::<u128>(), 1_u128..=1_000_000],
        exact_in in any::<bool>(),
        price_limit in any_price(),
    ) {
        let mut pool = Engine::new(fee, SPACING, price);
        pool.divisor = divisor;
        pool.mint(wallet(), -120, 120, E18).unwrap();
        let start = pool.state().sqrt_price_x96;
        let swap_amount = if exact_in { SwapAmount::ExactIn(amount) } else { SwapAmount::ExactOut(amount) };
        let price_limit = U160::from(price_limit);
        let result = pool.swap(zero_for_one, swap_amount, Some(price_limit));
        let limit_wide = U256::from(price_limit);
        // v4's Pool library returns zero deltas for a zero amount; its manager, as the engine,
        // refuses it first.
        if amount == 0 {
            prop_assert_eq!(result, Err(PoolError::SwapAmountCannotBeZero));
            prop_assert_eq!(pool.state().sqrt_price_x96, start);
        } else if (zero_for_one && limit_wide >= start) || (!zero_for_one && limit_wide <= start) {
            prop_assert_eq!(result, Err(PoolError::PriceLimitAlreadyExceeded {
                sqrt_price: U160::from(start),
                limit: price_limit,
            }));
        } else if (zero_for_one && price_limit <= MIN_SQRT_PRICE)
            || (!zero_for_one && price_limit >= MAX_SQRT_PRICE)
        {
            prop_assert_eq!(result, Err(PoolError::PriceLimitOutOfBounds { limit: price_limit }));
        } else {
            prop_assert!(result.is_ok());
            let after = pool.state().sqrt_price_x96;
            if zero_for_one {
                prop_assert!(after >= limit_wide);
            } else {
                prop_assert!(after <= limit_wide);
            }
            pool.check();
        }
    }
}

// Tick.t.sol: the rows of a tick and of a bitmap word read back as written.

fn any_u256() -> impl Strategy<Value = U256> {
    any::<[u8; 32]>().prop_map(|bytes| U256::from_be_bytes(bytes))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn test_get_pool_tick_info(
        tick in MIN_TICK..=MAX_TICK,
        liquidity_gross in any::<u128>(),
        liquidity_net in any::<i128>(),
        outside0 in any_u256(),
        outside1 in any_u256(),
    ) {
        let info = TickInfo {
            liquidity_gross,
            liquidity_net,
            fee_growth_outside0_x128: outside0,
            fee_growth_outside1_x128: outside1,
        };
        let mut store = MemStore::default();
        store.write_tick(PoolId(0), tick, Some(info));
        prop_assert_eq!(store.tick(PoolId(0), tick), Some(info));
        let mut ov = Overlay::new(&store);
        let changed = TickInfo { liquidity_gross: liquidity_gross / 2, ..info };
        ov.set_tick(PoolId(0), tick, Some(changed));
        prop_assert_eq!(ov.tick(PoolId(0), tick), Some(changed));
    }

    #[test]
    fn test_get_pool_bitmap_info(word in any::<i16>(), bitmap in any_u256()) {
        let mut store = MemStore::default();
        store.write_word(PoolId(0), word, bitmap);
        prop_assert_eq!(store.bitmap_word(PoolId(0), word), bitmap);
    }
}
