//! Uniswap v3-core `UniswapV3Pool.gas.spec.ts` and its gas snapshot, as value checks: every
//! scenario runs with the protocol fee off and at 1/6, and checks the ticks the spec checks
//! plus what each action paid, the protocol share and every invariant. Gas itself does not
//! exist here. v3's "after some time passes" moves the oracle clock; the engine has no clock,
//! so those scenarios run as the others. The observation scenarios are not ported (no price
//! oracle).

mod pool_support;

use alloy_primitives::{aliases::U160, U256};
use pool_support::engine::Engine;
use pool_support::{encode_price_sqrt, expand, max_tick, min_tick, other, wallet, E18};
use swapic_dex_core::pool::HopOutcome;

const SPACING: i32 = 60;
const START_TICK: i32 = 0;

fn starting_price() -> U256 {
    encode_price_sqrt(100_001, 100_000)
}

/// The spec's fixture: 2e18 of full range liquidity, a swap down and back up to tick 0.
fn gas_pool(divisor: u8) -> Engine {
    let mut pool = Engine::new(3_000, SPACING, encode_price_sqrt(1, 1));
    pool.divisor = divisor;
    pool.mint(wallet(), min_tick(SPACING), max_tick(SPACING), expand(2))
        .unwrap();
    pool.swap_exact0_for1(E18);
    pool.swap_to_higher_price(U160::from(starting_price()));
    assert_eq!(pool.state().tick, START_TICK);
    assert_eq!(pool.state().sqrt_price_x96, starting_price());
    pool
}

/// Runs `scenario` with the protocol fee off and on.
fn both(scenario: impl Fn(&mut Engine)) {
    for divisor in [0, 6] {
        let mut pool = gas_pool(divisor);
        scenario(&mut pool);
        pool.check();
    }
}

/// The swap a scenario measures: the protocol share is 1/6 of the fee or nothing.
fn measured_swap(pool: &mut Engine, amount: u128) -> HopOutcome {
    let fees_before = pool.protocol_fees().0;
    let outcome = pool.swap_exact0_for1(amount);
    assert!(outcome.amount_in > 0);
    assert_eq!(pool.protocol_fees().0, fees_before + outcome.protocol_fee);
    let fee = outcome.lp_fee + outcome.protocol_fee;
    if pool.divisor == 0 {
        assert_eq!(outcome.protocol_fee, 0);
    } else {
        assert!(outcome.protocol_fee <= fee / 6 && fee / 6 <= outcome.protocol_fee + 4);
    }
    outcome
}

fn two_ranges_below(pool: &mut Engine) {
    pool.mint(
        wallet(),
        START_TICK - 3 * SPACING,
        START_TICK - SPACING,
        E18,
    )
    .unwrap();
    pool.mint(
        wallet(),
        START_TICK - 4 * SPACING,
        START_TICK - 2 * SPACING,
        E18,
    )
    .unwrap();
}

#[test]
fn first_swap_in_block_with_no_tick_movement() {
    both(|pool| {
        measured_swap(pool, 2000);
        assert_ne!(pool.state().sqrt_price_x96, starting_price());
        assert_eq!(pool.state().tick, START_TICK);
    });
}

#[test]
fn first_swap_in_block_moves_tick_no_initialized_crossings() {
    both(|pool| {
        measured_swap(pool, E18 / 10_000);
        assert_eq!(pool.state().tick, START_TICK - 1);
    });
}

#[test]
fn second_swap_in_block_with_no_tick_movement() {
    both(|pool| {
        pool.swap_exact0_for1(E18 / 10_000);
        assert_eq!(pool.state().tick, START_TICK - 1);
        measured_swap(pool, 2000);
        assert_eq!(pool.state().tick, START_TICK - 1);
    });
}

#[test]
fn second_swap_in_block_moves_tick_no_initialized_crossings() {
    both(|pool| {
        pool.swap_exact0_for1(1000);
        assert_eq!(pool.state().tick, START_TICK);
        measured_swap(pool, E18 / 10_000);
        assert_eq!(pool.state().tick, START_TICK - 1);
    });
}

#[test]
fn first_swap_in_block_large_swap_no_initialized_crossings() {
    both(|pool| {
        measured_swap(pool, expand(10));
        assert_eq!(pool.state().tick, -35787);
    });
}

#[test]
fn first_swap_in_block_large_swap_crossing_several_initialized_ticks() {
    both(|pool| {
        two_ranges_below(pool);
        assert_eq!(pool.state().tick, START_TICK);
        measured_swap(pool, E18);
        assert!(pool.state().tick < START_TICK - 4 * SPACING);
        assert_eq!(pool.state().liquidity, expand(2));
    });
}

#[test]
fn first_swap_in_block_large_swap_crossing_a_single_initialized_tick() {
    both(|pool| {
        pool.mint(wallet(), min_tick(SPACING), START_TICK - 2 * SPACING, E18)
            .unwrap();
        measured_swap(pool, E18);
        assert!(pool.state().tick < START_TICK - 2 * SPACING);
        assert_eq!(pool.state().liquidity, expand(3));
    });
}

#[test]
fn second_swap_in_block_large_swap_crossing_several_initialized_ticks() {
    both(|pool| {
        two_ranges_below(pool);
        pool.swap_exact0_for1(E18 / 10_000);
        measured_swap(pool, E18);
        assert!(pool.state().tick < START_TICK - 4 * SPACING);
    });
}

#[test]
fn second_swap_in_block_large_swap_crossing_a_single_initialized_tick() {
    both(|pool| {
        pool.mint(wallet(), min_tick(SPACING), START_TICK - 2 * SPACING, E18)
            .unwrap();
        pool.swap_exact0_for1(E18 / 10_000);
        assert!(pool.state().tick > START_TICK - 2 * SPACING);
        measured_swap(pool, E18);
        assert!(pool.state().tick < START_TICK - 2 * SPACING);
    });
}

#[test]
fn large_swap_crossing_several_initialized_ticks_after_some_time_passes() {
    both(|pool| {
        two_ranges_below(pool);
        pool.swap_exact0_for1(2);
        measured_swap(pool, E18);
        assert!(pool.state().tick < START_TICK - 4 * SPACING);
    });
}

#[test]
fn large_swap_crossing_several_initialized_ticks_second_time_after_some_time_passes() {
    both(|pool| {
        two_ranges_below(pool);
        pool.swap_exact0_for1(E18);
        pool.swap_to_higher_price(U160::from(starting_price()));
        assert_eq!(pool.state().tick, START_TICK);
        measured_swap(pool, E18);
        assert!(pool.state().tick < SPACING * -4);
    });
}

/// The spec's three ranges: around, below and above the current price.
const RANGES: [(i32, i32); 3] = [
    (START_TICK - SPACING, START_TICK + SPACING),
    (START_TICK - 2 * SPACING, START_TICK - SPACING),
    (START_TICK + SPACING, START_TICK + 2 * SPACING),
];

/// Which tokens a range takes or gives at tick 0: both around it, token1 below, token0 above.
fn check_sides(range: (i32, i32), amounts: (u128, u128)) {
    let (lower, upper) = range;
    let expect0 = upper > START_TICK;
    let expect1 = lower <= START_TICK;
    assert_eq!(
        (amounts.0 > 0, amounts.1 > 0),
        (expect0, expect1),
        "{range:?}"
    );
}

/// Runs `scenario` on every range, with the protocol fee off and on.
fn each_range(scenario: impl Fn(&mut Engine, (i32, i32))) {
    for range in RANGES {
        both(|pool| scenario(pool, range));
    }
}

#[test]
fn new_position_mint_first_in_range() {
    each_range(|pool, (lower, upper)| {
        let paid = pool.mint(wallet(), lower, upper, E18).unwrap();
        check_sides((lower, upper), paid);
        assert_eq!(pool.liquidity_gross(lower), E18);
    });
}

#[test]
fn add_to_position_existing() {
    each_range(|pool, (lower, upper)| {
        let first = pool.mint(wallet(), lower, upper, E18).unwrap();
        let second = pool.mint(wallet(), lower, upper, E18).unwrap();
        assert_eq!(second, first);
        assert_eq!(
            pool.position(wallet(), lower, upper).unwrap().liquidity,
            expand(2)
        );
    });
}

#[test]
fn second_position_in_same_range() {
    each_range(|pool, (lower, upper)| {
        pool.mint(wallet(), lower, upper, E18).unwrap();
        pool.mint(other(), lower, upper, E18).unwrap();
        assert_ne!(
            pool.id(wallet(), lower, upper),
            pool.id(other(), lower, upper)
        );
        assert_eq!(pool.liquidity_gross(lower), expand(2));
        assert_eq!(pool.liquidity_gross(upper), expand(2));
    });
}

#[test]
fn add_to_position_after_some_time_passes() {
    each_range(|pool, (lower, upper)| {
        let first = pool.mint(wallet(), lower, upper, E18).unwrap();
        assert_eq!(pool.mint(wallet(), lower, upper, E18), Ok(first));
    });
}

#[test]
fn burn_when_only_position_using_ticks() {
    each_range(|pool, (lower, upper)| {
        pool.mint(wallet(), lower, upper, E18).unwrap();
        let paid = pool.burn(wallet(), lower, upper, E18).unwrap();
        check_sides((lower, upper), paid);
        assert_eq!((pool.tick(lower), pool.tick(upper)), (None, None));
    });
}

#[test]
fn partial_position_burn() {
    each_range(|pool, (lower, upper)| {
        let paid = pool.mint(wallet(), lower, upper, E18).unwrap();
        let (out0, out1) = pool.burn(wallet(), lower, upper, E18 / 2).unwrap();
        assert!(out0 * 2 <= paid.0 && paid.0 <= out0 * 2 + 2);
        assert!(out1 * 2 <= paid.1 && paid.1 <= out1 * 2 + 2);
        assert_eq!(pool.liquidity_gross(lower), E18 / 2);
    });
}

#[test]
fn entire_position_burn_but_other_positions_are_using_the_ticks() {
    each_range(|pool, (lower, upper)| {
        pool.mint(wallet(), lower, upper, E18).unwrap();
        pool.mint(other(), lower, upper, E18).unwrap();
        pool.burn(wallet(), lower, upper, E18).unwrap();
        assert_eq!(
            (pool.liquidity_gross(lower), pool.liquidity_gross(upper)),
            (E18, E18)
        );
    });
}

#[test]
fn burn_entire_position_after_some_time_passes() {
    each_range(|pool, (lower, upper)| {
        let paid = pool.mint(wallet(), lower, upper, E18).unwrap();
        let out = pool.burn(wallet(), lower, upper, E18).unwrap();
        assert!(out.0 <= paid.0 && paid.0 <= out.0 + 1);
        assert!(out.1 <= paid.1 && paid.1 <= out.1 + 1);
    });
}

#[test]
fn best_case() {
    both(|pool| {
        let (lower, upper) = (START_TICK - SPACING, START_TICK + SPACING);
        pool.mint(wallet(), lower, upper, E18).unwrap();
        pool.swap_exact0_for1(E18 / 100);
        pool.poke(wallet(), lower, upper).unwrap();
        let first = pool.position(wallet(), lower, upper).unwrap().tokens_owed0;
        pool.swap_exact0_for1(E18 / 100);
        pool.poke(wallet(), lower, upper).unwrap();
        let second = pool.position(wallet(), lower, upper).unwrap().tokens_owed0;
        // The first swap takes the price below the range, so the second earns it nothing.
        assert!(pool.state().tick < lower);
        assert!(first > 0 && second == first);
    });
}

#[test]
fn close_to_worst_case() {
    both(|pool| {
        let (lower, upper) = (START_TICK - SPACING, START_TICK + SPACING);
        pool.mint(wallet(), lower, upper, E18).unwrap();
        pool.swap_exact0_for1(E18 / 100);
        pool.poke(wallet(), lower, upper).unwrap();
        let owed = pool.position(wallet(), lower, upper).unwrap().tokens_owed0;
        assert!(owed > 0);
        assert_eq!(pool.collect(wallet(), lower, upper), Ok((owed, 0)));
        assert_eq!(
            pool.position(wallet(), lower, upper).unwrap().tokens_owed0,
            0
        );
    });
}
