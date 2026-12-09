//! Ports of Uniswap v3-core `Tick.spec.ts`, v4-core `Tick.t.sol`, the v3 Echidna tick
//! properties and v4 `Pool.t.sol`'s spacing check, plus our own cases.
//!
//! The maximum liquidity per tick uses v3's count of usable ticks, so these v4 values differ
//! and the tests check v3's numbers instead:
//! - `test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_low_fee`
//!   (v4 1917559095893846719543856547154045)
//! - `..._for_medium_fee` (v4 11505354575363080317263139282924270)
//! - `..._for_high_fee` (v4 38345995821606768476828330790147420)
//! - `..._for_max_tick_spacing` (v4 6076470837873901133274546561281575204)
//! - `..._for2302` (v4 440780268032303709149448973357212709)
//!
//! v3 refuses removals that leave `liquidity_gross` above the maximum; v4 and this code
//! check the maximum only when adding, so a position can always leave.

use std::collections::BTreeMap;

use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::math::liquidity_math::add_delta;
use crate::math::tick_math::{MAX_TICK, MAX_TICK_SPACING, MIN_TICK, MIN_TICK_SPACING};

const LOW: i32 = 10;
const MEDIUM: i32 = 60;
const HIGH: i32 = 200;

fn growth(token0: u64, token1: u64) -> FeeGrowth {
    FeeGrowth {
        token0: U256::from(token0),
        token1: U256::from(token1),
    }
}

fn row(outside0: U256, outside1: U256, liquidity_gross: u128, liquidity_net: i128) -> TickInfo {
    TickInfo {
        liquidity_gross,
        liquidity_net,
        fee_growth_outside0_x128: outside0,
        fee_growth_outside1_x128: outside1,
    }
}

/// Tick rows by index, like the `ticks` mapping of Uniswap's test contracts. It keeps every
/// row `update` returns, even at a zero `liquidity_gross`, as the Solidity mapping does.
#[derive(Default)]
struct Ticks(BTreeMap<i32, TickInfo>);

impl Ticks {
    #[allow(clippy::too_many_arguments)]
    fn update(
        &mut self,
        tick: i32,
        tick_current: i32,
        liquidity_delta: i128,
        global0: u64,
        global1: u64,
        upper: bool,
        max_liquidity: u128,
    ) -> Result<bool, TickError> {
        let updated = update(
            self.0.get(&tick).copied(),
            tick,
            tick_current,
            liquidity_delta,
            growth(global0, global1),
            upper,
            max_liquidity,
        )?;
        self.0.insert(tick, updated.info);
        Ok(updated.flipped)
    }

    fn get(&self, tick: i32) -> TickInfo {
        self.0
            .get(&tick)
            .copied()
            .unwrap_or(row(U256::ZERO, U256::ZERO, 0, 0))
    }

    fn inside(&self, lower: i32, upper: i32, current: i32, global: FeeGrowth) -> FeeGrowth {
        fee_growth_inside(
            self.0.get(&lower),
            self.0.get(&upper),
            lower,
            upper,
            current,
            global,
        )
    }
}

fn max_liquidity(spacing: i32) -> u128 {
    max_liquidity_per_tick(spacing).unwrap()
}

/// v3's `getMaxLiquidityPerTick` helper, written out.
fn v3_max_liquidity(spacing: i32) -> u128 {
    let min = (MIN_TICK / spacing) * spacing;
    let max = (MAX_TICK / spacing) * spacing;
    u128::MAX / u128::try_from((max - min) / spacing + 1).unwrap()
}

// ---------------------------------------------------------------------------------------------
// v3 Tick.spec.ts: #tickSpacingToMaxLiquidityPerTick

#[test]
fn returns_the_correct_value_for_low_fee() {
    assert_eq!(max_liquidity(LOW), 1917569901783203986719870431555990);
    assert_eq!(max_liquidity(LOW), v3_max_liquidity(LOW));
}

#[test]
fn returns_the_correct_value_for_medium_fee() {
    assert_eq!(max_liquidity(MEDIUM), 11505743598341114571880798222544994);
    assert_eq!(max_liquidity(MEDIUM), v3_max_liquidity(MEDIUM));
}

#[test]
fn returns_the_correct_value_for_high_fee() {
    assert_eq!(max_liquidity(HIGH), 38350317471085141830651933667504588);
    assert_eq!(max_liquidity(HIGH), v3_max_liquidity(HIGH));
}

#[test]
fn returns_the_correct_value_for_entire_range() {
    assert_eq!(max_liquidity(887272), u128::MAX / 3);
    assert_eq!(max_liquidity(887272), v3_max_liquidity(887272));
}

#[test]
fn returns_the_correct_value_for_2302() {
    assert_eq!(max_liquidity(2302), 441351967472034323558203122479595605);
    assert_eq!(max_liquidity(2302), v3_max_liquidity(2302));
}

// ---------------------------------------------------------------------------------------------
// v3 Tick.spec.ts: #getFeeGrowthInside

#[test]
fn returns_all_for_two_uninitialized_ticks_if_tick_is_inside() {
    assert_eq!(
        Ticks::default().inside(-2, 2, 0, growth(15, 15)),
        growth(15, 15)
    );
}

#[test]
fn returns_0_for_two_uninitialized_ticks_if_tick_is_above() {
    assert_eq!(
        Ticks::default().inside(-2, 2, 4, growth(15, 15)),
        growth(0, 0)
    );
}

#[test]
fn returns_0_for_two_uninitialized_ticks_if_tick_is_below() {
    assert_eq!(
        Ticks::default().inside(-2, 2, -4, growth(15, 15)),
        growth(0, 0)
    );
}

#[test]
fn subtracts_upper_tick_if_below() {
    let mut ticks = Ticks::default();
    ticks.0.insert(2, row(U256::from(2), U256::from(3), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(13, 12));
}

#[test]
fn subtracts_lower_tick_if_above() {
    let mut ticks = Ticks::default();
    ticks.0.insert(-2, row(U256::from(2), U256::from(3), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(13, 12));
}

#[test]
fn subtracts_upper_and_lower_tick_if_inside() {
    let mut ticks = Ticks::default();
    ticks.0.insert(-2, row(U256::from(2), U256::from(3), 0, 0));
    ticks.0.insert(2, row(U256::from(4), U256::from(1), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(9, 11));
}

#[test]
fn works_correctly_with_overflow_on_inside_tick() {
    let mut ticks = Ticks::default();
    let lower = row(U256::MAX - U256::from(3), U256::MAX - U256::from(2), 0, 0);
    ticks.0.insert(-2, lower);
    ticks.0.insert(2, row(U256::from(3), U256::from(5), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(16, 13));
}

// ---------------------------------------------------------------------------------------------
// v3 Tick.spec.ts: #update

#[test]
fn flips_from_zero_to_nonzero() {
    assert_eq!(Ticks::default().update(0, 0, 1, 0, 0, false, 3), Ok(true));
}

#[test]
fn does_not_flip_from_nonzero_to_greater_nonzero() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 1, 0, 0, false, 3).unwrap();
    assert_eq!(ticks.update(0, 0, 1, 0, 0, false, 3), Ok(false));
}

#[test]
fn flips_from_nonzero_to_zero() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 1, 0, 0, false, 3).unwrap();
    assert_eq!(ticks.update(0, 0, -1, 0, 0, false, 3), Ok(true));
}

#[test]
fn does_not_flip_from_nonzero_to_lesser_nonzero() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 2, 0, 0, false, 3).unwrap();
    assert_eq!(ticks.update(0, 0, -1, 0, 0, false, 3), Ok(false));
}

#[test]
fn reverts_if_total_liquidity_gross_is_greater_than_max() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 2, 0, 0, false, 3).unwrap();
    ticks.update(0, 0, 1, 0, 0, true, 3).unwrap();
    assert_eq!(
        ticks.update(0, 0, 1, 0, 0, false, 3),
        Err(TickError::TickLiquidityOverflow { tick: 0 })
    );
    // Removing is never stopped by the maximum, even from above it.
    ticks.0.insert(0, row(U256::ZERO, U256::ZERO, 5, 0));
    assert_eq!(ticks.update(0, 0, -1, 0, 0, false, 3), Ok(false));
}

#[test]
fn nets_the_liquidity_based_on_upper_flag() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 2, 0, 0, false, 10).unwrap();
    ticks.update(0, 0, 1, 0, 0, true, 10).unwrap();
    ticks.update(0, 0, 3, 0, 0, true, 10).unwrap();
    ticks.update(0, 0, 1, 0, 0, false, 10).unwrap();
    assert_eq!(ticks.get(0).liquidity_gross, 2 + 1 + 3 + 1);
    assert_eq!(ticks.get(0).liquidity_net, 2 - 1 - 3 + 1);
}

#[test]
fn reverts_on_overflow_liquidity_gross() {
    let mut ticks = Ticks::default();
    let delta = i128::try_from(u128::MAX / 2 - 1).unwrap();
    ticks.update(0, 0, delta, 0, 0, false, u128::MAX).unwrap();
    assert_eq!(
        ticks.update(0, 0, delta, 0, 0, false, u128::MAX),
        Err(TickError::LiquidityNetOverflow { tick: 0 })
    );
}

#[test]
fn assumes_all_growth_happens_below_ticks_lte_current_tick() {
    let mut ticks = Ticks::default();
    ticks.update(1, 1, 1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(1)), growth(1, 2));
    assert!(ticks.get(1).liquidity_gross > 0);
}

#[test]
fn does_not_set_any_growth_fields_if_tick_is_already_initialized() {
    let mut ticks = Ticks::default();
    ticks.update(1, 1, 1, 1, 2, false, u128::MAX).unwrap();
    ticks.update(1, 1, 1, 6, 7, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(1)), growth(1, 2));
}

#[test]
fn does_not_set_any_growth_fields_for_ticks_gt_current_tick() {
    let mut ticks = Ticks::default();
    ticks.update(2, 1, 1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(2)), growth(0, 0));
    assert!(ticks.get(2).liquidity_gross > 0);
}

// ---------------------------------------------------------------------------------------------
// v3 Tick.spec.ts: #clear and #cross

/// Clearing deletes the row: once the last liquidity leaves, `row` is `None`.
#[test]
fn deletes_all_the_data_in_the_tick() {
    let stored = row(U256::from(1), U256::from(2), 3, 4);
    let updated = update(Some(stored), 2, 0, -3, growth(9, 9), false, u128::MAX).unwrap();
    assert!(updated.flipped);
    assert_eq!(updated.row(), None);
    let kept = update(Some(stored), 2, 0, -1, growth(9, 9), false, u128::MAX).unwrap();
    assert_eq!(kept.row(), Some(row(U256::from(1), U256::from(2), 2, 3)));
}

#[test]
fn flips_the_growth_variables() {
    let crossed = cross(row(U256::from(1), U256::from(2), 3, 4), growth(7, 9));
    assert_eq!(FeeGrowth::outside(&crossed), growth(6, 7));
    assert_eq!((crossed.liquidity_gross, crossed.liquidity_net), (3, 4));
}

#[test]
fn two_flips_are_no_op() {
    let stored = row(U256::from(1), U256::from(2), 3, 4);
    let twice = cross(cross(stored, growth(7, 9)), growth(7, 9));
    assert_eq!(twice, stored);
}

// ---------------------------------------------------------------------------------------------
// v4 Tick.t.sol

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_low_fee() {
    assert_eq!(max_liquidity(LOW), 1917569901783203986719870431555990);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_medium_fee() {
    assert_eq!(max_liquidity(MEDIUM), 11505743598341114571880798222544994);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_high_fee() {
    assert_eq!(max_liquidity(HIGH), 38350317471085141830651933667504588);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_min_tick_spacing()
{
    // Spacing 1 divides 887272, so v3 and v4 agree here.
    assert_eq!(
        max_liquidity(MIN_TICK_SPACING),
        191757530477355301479181766273477
    );
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_max_tick_spacing()
{
    // 27 * 32767 is the largest usable tick, so there are 55 usable ticks.
    assert_eq!(max_liquidity(MAX_TICK_SPACING), u128::MAX / 55);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for_entire_range() {
    assert_eq!(max_liquidity(MAX_TICK), u128::MAX / 3);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_returns_the_correct_value_for2302() {
    assert_eq!(max_liquidity(2302), 441351967472034323558203122479595605);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_gas_cost_min_tick_spacing() {
    assert_eq!(
        max_liquidity(MIN_TICK_SPACING),
        v3_max_liquidity(MIN_TICK_SPACING)
    );
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_gas_cost60_tick_spacing() {
    assert_eq!(max_liquidity(60), 11505743598341114571880798222544994);
}

#[test]
fn test_tick_tick_spacing_to_max_liquidity_per_tick_gas_cost_max_tick_spacing() {
    assert_eq!(
        max_liquidity(MAX_TICK_SPACING),
        v3_max_liquidity(MAX_TICK_SPACING)
    );
}

#[test]
fn max_liquidity_per_tick_refuses_spacings_below_one() {
    for spacing in [0, -1, i32::MIN] {
        assert_eq!(
            max_liquidity_per_tick(spacing),
            Err(TickError::InvalidTickSpacing(spacing))
        );
    }
    // A spacing wider than the whole range leaves the single tick 0.
    assert_eq!(max_liquidity(i32::MAX), u128::MAX);
}

#[test]
fn test_tick_get_fee_growth_inside_returns_all_for_two_uninitialized_ticks_if_tick_is_inside() {
    assert_eq!(
        Ticks::default().inside(-2, 2, 0, growth(15, 15)),
        growth(15, 15)
    );
}

#[test]
fn test_tick_get_fee_growth_inside_returns0_for_two_uninitialized_ticks_if_tick_is_above() {
    assert_eq!(
        Ticks::default().inside(-2, 2, 4, growth(15, 15)),
        growth(0, 0)
    );
}

#[test]
fn test_tick_get_fee_growth_inside_returns0_for_two_uninitialized_ticks_if_tick_is_below() {
    assert_eq!(
        Ticks::default().inside(-2, 2, -4, growth(15, 15)),
        growth(0, 0)
    );
}

#[test]
fn test_tick_get_fee_growth_inside_subtracts_upper_tick_if_below() {
    let mut ticks = Ticks::default();
    ticks.0.insert(2, row(U256::from(2), U256::from(3), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(13, 12));
}

#[test]
fn test_tick_get_fee_growth_inside_subtracts_lower_tick_if_above() {
    let mut ticks = Ticks::default();
    ticks.0.insert(-2, row(U256::from(2), U256::from(3), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(13, 12));
}

#[test]
fn test_tick_get_fee_growth_inside_subtracts_upper_and_lower_tick_if_inside() {
    let mut ticks = Ticks::default();
    ticks.0.insert(-2, row(U256::from(2), U256::from(3), 0, 0));
    ticks.0.insert(2, row(U256::from(4), U256::from(1), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(9, 11));
}

#[test]
fn test_tick_get_fee_growth_inside_works_correctly_with_overflow_on_inside_tick() {
    let mut ticks = Ticks::default();
    let lower = row(U256::MAX - U256::from(3), U256::MAX - U256::from(2), 0, 0);
    ticks.0.insert(-2, lower);
    ticks.0.insert(2, row(U256::from(3), U256::from(5), 0, 0));
    assert_eq!(ticks.inside(-2, 2, 0, growth(15, 15)), growth(16, 13));
}

/// v4's `update` helper returns the flip and `liquidity_gross` after.
fn update_v4(ticks: &mut Ticks, tick: i32, current: i32, delta: i128) -> (bool, u128) {
    let flipped = ticks
        .update(tick, current, delta, 0, 0, false, u128::MAX)
        .unwrap();
    (flipped, ticks.get(tick).liquidity_gross)
}

#[test]
fn test_tick_update_flips_from_zero_to_nonzero() {
    assert_eq!(update_v4(&mut Ticks::default(), 0, 0, 1), (true, 1));
}

#[test]
fn test_tick_update_does_not_flip_from_nonzero_to_greater_nonzero() {
    let mut ticks = Ticks::default();
    update_v4(&mut ticks, 0, 0, 1);
    assert_eq!(update_v4(&mut ticks, 0, 0, 1), (false, 2));
}

#[test]
fn test_tick_update_flips_from_nonzero_to_zero() {
    let mut ticks = Ticks::default();
    update_v4(&mut ticks, 0, 0, 1);
    assert_eq!(update_v4(&mut ticks, 0, 0, -1), (true, 0));
}

#[test]
fn test_tick_update_does_not_flip_from_nonzero_to_lesser_zero() {
    let mut ticks = Ticks::default();
    update_v4(&mut ticks, 0, 0, 2);
    assert_eq!(update_v4(&mut ticks, 0, 0, -1), (false, 1));
}

#[test]
fn test_tick_update_nets_the_liquidity_based_on_upper_flag() {
    let mut ticks = Ticks::default();
    ticks.update(0, 0, 2, 0, 0, false, u128::MAX).unwrap();
    ticks.update(0, 0, 1, 0, 0, true, u128::MAX).unwrap();
    ticks.update(0, 0, 3, 0, 0, true, u128::MAX).unwrap();
    ticks.update(0, 0, 1, 0, 0, false, u128::MAX).unwrap();
    assert_eq!(ticks.get(0).liquidity_gross, 2 + 1 + 3 + 1);
    assert_eq!(ticks.get(0).liquidity_net, 2 - 1 - 3 + 1);
}

#[test]
fn test_tick_update_reverts_on_overflow_liquidity_gross() {
    let mut ticks = Ticks::default();
    let delta = i128::try_from(u128::MAX / 2 - 1).unwrap();
    ticks.update(0, 0, delta, 0, 0, false, u128::MAX).unwrap();
    assert!(ticks.update(0, 0, delta, 0, 0, false, u128::MAX).is_err());
}

#[test]
fn test_tick_update_assumes_all_growth_happens_below_ticks_lte_current_tick() {
    let mut ticks = Ticks::default();
    ticks.update(1, 1, 1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(1)), growth(1, 2));
}

#[test]
fn test_tick_update_does_not_set_any_growth_fields_if_tick_is_already_initialized() {
    let mut ticks = Ticks::default();
    ticks.update(1, 1, 1, 1, 2, false, u128::MAX).unwrap();
    ticks.update(1, 1, 1, 6, 7, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(1)), growth(1, 2));
}

#[test]
fn test_tick_update_does_not_set_any_growth_fields_for_ticks_gt_current_tick() {
    let mut ticks = Ticks::default();
    ticks.update(2, 1, 1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(FeeGrowth::outside(&ticks.get(2)), growth(0, 0));
}

#[test]
fn test_tick_update_liquidity_parsing_parses_max_uint128_stored_liquidity_gross_before_update() {
    let mut ticks = Ticks::default();
    ticks.0.insert(2, row(U256::ZERO, U256::ZERO, u128::MAX, 0));
    ticks.update(2, 1, -1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(ticks.get(2).liquidity_gross, u128::MAX - 1);
    assert_eq!(ticks.get(2).liquidity_net, -1);
}

#[test]
fn test_tick_update_liquidity_parsing_parses_max_uint128_stored_liquidity_gross_after_update() {
    let mut ticks = Ticks::default();
    ticks
        .0
        .insert(2, row(U256::ZERO, U256::ZERO, u128::MAX / 2 + 1, 0));
    let delta = i128::try_from(u128::MAX / 2).unwrap();
    ticks.update(2, 1, delta, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(ticks.get(2).liquidity_gross, u128::MAX);
    assert_eq!(ticks.get(2).liquidity_net, delta);
}

#[test]
fn test_tick_update_liquidity_parsing_parses_max_int128_stored_liquidity_gross_before_update() {
    let mut ticks = Ticks::default();
    let net = i128::try_from(u128::MAX / 2).unwrap();
    ticks.0.insert(2, row(U256::ZERO, U256::ZERO, 1, net));
    ticks.update(2, 1, -1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(ticks.get(2).liquidity_gross, 0);
    assert_eq!(ticks.get(2).liquidity_net, net - 1);
}

#[test]
fn test_tick_update_liquidity_parsing_parses_max_int128_stored_liquidity_gross_after_update() {
    let mut ticks = Ticks::default();
    let net = i128::try_from(u128::MAX / 2 - 1).unwrap();
    ticks.0.insert(2, row(U256::ZERO, U256::ZERO, 0, net));
    ticks.update(2, 1, 1, 1, 2, false, u128::MAX).unwrap();
    assert_eq!(ticks.get(2).liquidity_gross, 1);
    assert_eq!(ticks.get(2).liquidity_net, net + 1);
}

#[test]
fn test_tick_clear_deletes_all_the_data_in_the_tick() {
    let stored = row(U256::from(1), U256::from(2), 3, 4);
    let cleared = update(Some(stored), 2, 0, -3, growth(1, 1), true, u128::MAX).unwrap();
    assert_eq!(cleared.row(), None);
}

#[test]
fn test_tick_cross_flips_the_growth_variables() {
    let crossed = cross(row(U256::from(1), U256::from(2), 3, 4), growth(7, 9));
    assert_eq!(FeeGrowth::outside(&crossed), growth(6, 7));
}

#[test]
fn test_tick_cross_two_flips_are_no_op() {
    let stored = row(U256::from(1), U256::from(2), 3, 4);
    assert_eq!(cross(cross(stored, growth(7, 9)), growth(7, 9)), stored);
}

/// The v4 test checks that the tick count times the maximum fits `u128` for every spacing.
fn check_spacing_invariants(spacing: i32) {
    let min_tick = (MIN_TICK / spacing) * spacing;
    let max_tick = (MAX_TICK / spacing) * spacing;
    let max = max_liquidity(spacing);
    assert_eq!(max_tick, -min_tick);
    assert!(max_tick > 0);
    assert_eq!((max_tick - min_tick) % spacing, 0);
    let num_ticks = u128::try_from((max_tick - min_tick) / spacing).unwrap() + 1;
    assert!(max.checked_mul(num_ticks).is_some());
    // The largest value with that property: one more per tick would not fit.
    assert!((max + 1).checked_mul(num_ticks).is_none());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn test_tick_update_fuzz(
        liquidity_gross in any::<u128>(),
        net in any::<i128>(),
        delta in any::<i128>(),
        upper in any::<bool>(),
    ) {
        let mut ticks = Ticks::default();
        ticks.0.insert(2, row(U256::ZERO, U256::ZERO, liquidity_gross, net));
        let result = ticks.update(2, 1, delta, 0, 0, upper, u128::MAX);
        let liquidity_gross_after = add_delta(liquidity_gross, delta);
        let net_after = if upper { net.checked_sub(delta) } else { net.checked_add(delta) };
        match (liquidity_gross_after, net_after) {
            (Ok(liquidity_gross_after), Some(net_after)) => {
                let flipped = (liquidity_gross_after == 0) != (liquidity_gross == 0);
                prop_assert_eq!(result, Ok(flipped));
                prop_assert_eq!(ticks.get(2).liquidity_gross, liquidity_gross_after);
                prop_assert_eq!(ticks.get(2).liquidity_net, net_after);
            }
            (Err(error), _) => {
                prop_assert_eq!(result, Err(TickError::LiquidityGross { tick: 2, error }));
            }
            (Ok(_), None) => {
                prop_assert_eq!(result, Err(TickError::LiquidityNetOverflow { tick: 2 }));
            }
        }
    }

    #[test]
    fn test_tick_tick_spacing_to_parameters_invariants_fuzz(
        spacing in MIN_TICK_SPACING..=MAX_TICK_SPACING,
    ) {
        check_spacing_invariants(spacing);
    }

    /// v3's Echidna property, over every spacing up to the whole tick range.
    #[test]
    fn check_tick_spacing_to_parameters_invariants(spacing in 1..=MAX_TICK) {
        check_spacing_invariants(spacing);
    }

    /// v4 `Pool.t.sol`: the result is v3's count or lower; here it is exactly v3's.
    #[test]
    fn test_fuzz_tick_spacing_to_max_liquidity_per_tick(
        spacing in MIN_TICK_SPACING..=MAX_TICK_SPACING,
    ) {
        prop_assert_eq!(max_liquidity(spacing), v3_max_liquidity(spacing));
    }

    /// Two readings of fee growth inside differ by what grew inside in between, even after
    /// both global values and the outside values wrapped around 2^256.
    #[test]
    fn fee_growth_inside_differences_survive_wrapping(
        start in any::<[u64; 2]>(),
        outside in any::<[u64; 2]>(),
        growth_inside in any::<u64>(),
    ) {
        let near_wrap = U256::MAX - U256::from(start[0]);
        let global = FeeGrowth { token0: near_wrap, token1: near_wrap };
        let mut ticks = Ticks::default();
        ticks.0.insert(-10, row(U256::from(outside[0]), U256::from(outside[1]), 1, 1));
        ticks.0.insert(10, row(U256::from(outside[1]), U256::from(outside[0]), 1, -1));
        let before = ticks.inside(-10, 10, 0, global);
        let grown = U256::from(growth_inside);
        let later = FeeGrowth {
            token0: global.token0.wrapping_add(grown),
            token1: global.token1.wrapping_add(grown),
        };
        let after = ticks.inside(-10, 10, 0, later);
        prop_assert_eq!(after.wrapping_sub(before), FeeGrowth { token0: grown, token1: grown });
    }
}

// ---------------------------------------------------------------------------------------------
// v3 TickOverflowSafetyEchidnaTest: ticks in (-16, 16), a cap of u128::MAX / 32 per tick and
// global fee growth starting half way to the wrap. Echidna calls the four functions in any
// order; the properties are the asserts inside them.

#[derive(Clone, Debug)]
enum EchidnaCall {
    IncreaseFeeGrowthGlobal0(U256),
    IncreaseFeeGrowthGlobal1(U256),
    SetPosition { lower: i32, upper: i32, delta: i128 },
    MoveToTick(i32),
}

fn echidna_call() -> impl Strategy<Value = EchidnaCall> {
    let amount = any::<[u64; 4]>().prop_map(U256::from_limbs);
    prop_oneof![
        amount
            .clone()
            .prop_map(EchidnaCall::IncreaseFeeGrowthGlobal0),
        amount.prop_map(EchidnaCall::IncreaseFeeGrowthGlobal1),
        (-15..15i32, 1..15i32, any::<i64>()).prop_map(|(lower, width, delta)| {
            EchidnaCall::SetPosition {
                lower,
                upper: (lower + width).min(15),
                delta: i128::from(delta),
            }
        }),
        (-15..=15i32).prop_map(EchidnaCall::MoveToTick),
    ]
}

struct EchidnaState {
    ticks: Ticks,
    tick: i32,
    total_liquidity: i128,
    global: FeeGrowth,
    total_growth: [U256; 2],
}

impl EchidnaState {
    const MAX_LIQUIDITY: u128 = u128::MAX / 32;

    fn new() -> Self {
        Self {
            ticks: Ticks::default(),
            tick: 0,
            total_liquidity: 0,
            global: FeeGrowth {
                token0: U256::MAX / U256::from(2),
                token1: U256::MAX / U256::from(2),
            },
            total_growth: [U256::ZERO; 2],
        }
    }

    fn call(&mut self, call: &EchidnaCall) {
        match *call {
            EchidnaCall::IncreaseFeeGrowthGlobal0(amount) => {
                if let Some(total) = self.total_growth[0].checked_add(amount) {
                    self.total_growth[0] = total;
                    self.global.token0 = self.global.token0.wrapping_add(amount);
                }
            }
            EchidnaCall::IncreaseFeeGrowthGlobal1(amount) => {
                if let Some(total) = self.total_growth[1].checked_add(amount) {
                    self.total_growth[1] = total;
                    self.global.token1 = self.global.token1.wrapping_add(amount);
                }
            }
            EchidnaCall::SetPosition {
                lower,
                upper,
                delta,
            } => self.set_position(lower, upper, delta),
            EchidnaCall::MoveToTick(target) => self.move_to_tick(target),
        }
    }

    fn set_position(&mut self, lower: i32, upper: i32, delta: i128) {
        if lower >= upper {
            return;
        }
        // Echidna reverts the whole call on any failure; apply both updates or neither.
        let before = self.ticks.0.clone();
        let flipped = self
            .tick_update(lower, delta, false)
            .and_then(|lower| Ok((lower, self.tick_update(upper, delta, true)?)));
        let Ok((flipped_lower, flipped_upper)) = flipped else {
            self.ticks.0 = before;
            return;
        };
        for (tick, flipped) in [(lower, flipped_lower), (upper, flipped_upper)] {
            let liquidity_gross = self.ticks.get(tick).liquidity_gross;
            if flipped && delta < 0 {
                assert_eq!(liquidity_gross, 0);
                self.ticks.0.remove(&tick);
            } else if flipped {
                assert!(liquidity_gross > 0);
            }
        }
        self.total_liquidity += delta;
        assert!(self.total_liquidity >= 0);
        if self.total_liquidity == 0 {
            self.total_growth = [U256::ZERO; 2];
        }
    }

    fn tick_update(&mut self, tick: i32, delta: i128, upper: bool) -> Result<bool, TickError> {
        let updated = update(
            self.ticks.0.get(&tick).copied(),
            tick,
            self.tick,
            delta,
            self.global,
            upper,
            Self::MAX_LIQUIDITY,
        )?;
        self.ticks.0.insert(tick, updated.info);
        Ok(updated.flipped)
    }

    fn move_to_tick(&mut self, target: i32) {
        while self.tick != target {
            let crossing = if self.tick < target {
                self.tick + 1
            } else {
                self.tick
            };
            if let Some(info) = self.ticks.0.get(&crossing).copied() {
                if info.liquidity_gross > 0 {
                    self.ticks.0.insert(crossing, cross(info, self.global));
                }
            }
            self.tick += if self.tick < target { 1 } else { -1 };
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    /// Maps the four Echidna entry points: `increaseFeeGrowthGlobal0X128`,
    /// `increaseFeeGrowthGlobal1X128`, `setPosition` and `moveToTick`.
    #[test]
    fn tick_overflow_safety_echidna_test(calls in prop::collection::vec(echidna_call(), 1..60)) {
        let mut state = EchidnaState::new();
        for call in &calls {
            state.call(call);
        }
        // Every remaining tick is in use, and the net liquidity of all ticks sums to zero.
        let net: i128 = state.ticks.0.values().map(|info| info.liquidity_net).sum();
        prop_assert_eq!(net, 0);
    }
}
