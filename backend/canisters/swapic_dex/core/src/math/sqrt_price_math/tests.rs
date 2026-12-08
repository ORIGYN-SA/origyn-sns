//! Ports of v4 `SqrtPriceMath.t.sol`, v3 `SqrtPriceMath.spec.ts` and
//! `SqrtPriceMathEchidnaTest.sol`, plus our own checks. The gas tests run the calls they measure
//! and check v4's results, from the oracle; gas itself does not apply.
//!
//! v3 values that differ under v4, checked here with v4's results instead:
//! - Echidna `getAmount0DeltaSignedInvariants`, `getAmount1DeltaSignedInvariants`,
//!   `getOutOfRangeMintInvariants` and `getInRangeMintInvariants`: v3 returns a positive amount
//!   when liquidity is added; v4, and this port, return a negative one (and a positive one
//!   when liquidity is removed).

use alloy_primitives::{I256, U160, U256, U512};
use proptest::prelude::*;

use super::*;
use crate::math::full_math::{mul_div, mul_div_rounding_up};
use crate::math::tests::{
    any_i128, any_u128, any_u160, any_u256, config, e18, encode, encode_price_sqrt, u160, u256,
};

fn sqrt_price_1_1() -> U160 {
    encode(1, 1)
}

fn sqrt_price_121_100() -> U160 {
    encode(121, 100)
}

fn tenth() -> U256 {
    e18(1) / U256::from(10)
}

fn e18_u128(n: u64) -> u128 {
    u128::try_from(e18(n)).unwrap()
}

/// The price used by the virtual reserves tests: 1024 liquidity holds 4 token0 and 262144 token1.
fn reserves_price() -> U160 {
    u160("20282409603651670423947251286016")
}

#[test]
fn test_get_next_sqrt_price_from_input_reverts_if_price_is_zero() {
    assert_eq!(
        get_next_sqrt_price_from_input(U160::ZERO, 1, tenth(), false),
        Err(MathError::InvalidPriceOrLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_reverts_if_liquidity_is_zero() {
    assert_eq!(
        get_next_sqrt_price_from_input(U160::ONE, 0, tenth(), true),
        Err(MathError::InvalidPriceOrLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_reverts_if_input_amount_overflows_the_price() {
    let price = U160::MAX - U160::ONE;
    assert_eq!(
        get_next_sqrt_price_from_input(price, 1024, U256::from(1024), false),
        Err(MathError::CastOverflow)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_any_input_amount_cannot_underflow_the_price() {
    assert_eq!(
        get_next_sqrt_price_from_input(U160::ONE, 1, U256::ONE << 255, true),
        Ok(U160::ONE)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_returns_input_price_if_amount_in_is_zero_and_zero_for_one_equals_true(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_input(price, 1, U256::ZERO, true),
        Ok(price)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_returns_input_price_if_amount_in_is_zero_and_zero_for_one_equals_false(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_input(price, 1, U256::ZERO, false),
        Ok(price)
    );
}

/// In the v4 test, `MAX_UINT256 - MAX_UINT128 << 96 / sqrtP` parses as
/// `(MAX_UINT256 - MAX_UINT128) << 0`.
#[test]
fn test_get_next_sqrt_price_from_input_returns_the_minimum_price_for_max_inputs() {
    let sqrt_p = U160::MAX - U160::ONE;
    let amount = U256::MAX - U256::from(u128::MAX);
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_p, u128::MAX, amount, true),
        Ok(U160::ONE)
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_input_amount_of0_1_currency1() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(sqrt_price_121_100())
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_input_amount_of0_1_currency0() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("72025602285694852357767227579"))
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_amount_in_greater_than_type_uint96_max_and_zero_for_one_equals_true(
) {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(10), U256::ONE << 100, true),
        Ok(u160("624999999995069620"))
    );
}

#[test]
fn test_get_next_sqrt_price_from_input_can_return1_with_enough_amount_in_and_zero_for_one_equals_true(
) {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), 1, U256::MAX / U256::from(2), true),
        Ok(U160::ONE)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_price_is_zero() {
    assert_eq!(
        get_next_sqrt_price_from_output(U160::ZERO, 1, tenth(), false),
        Err(MathError::InvalidPriceOrLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_liquidity_is_zero() {
    assert_eq!(
        get_next_sqrt_price_from_output(U160::ONE, 0, tenth(), true),
        Err(MathError::InvalidPriceOrLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_output_amount_is_exactly_the_virtual_reserves_of_currency0(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(4), false),
        Err(MathError::PriceOverflow)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_output_amount_is_greater_than_the_virtual_reserves_of_currency0(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(5), false),
        Err(MathError::PriceOverflow)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_output_amount_is_greater_than_the_virtual_reserves_of_currency1(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262145), true),
        Err(MathError::NotEnoughLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_output_amount_is_exactly_the_virtual_reserves_of_currency1(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262144), true),
        Err(MathError::NotEnoughLiquidity)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_succeeds_if_output_amount_is_just_less_than_the_virtual_reserves_of_currency1(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262143), true),
        Ok(u160("77371252455336267181195264"))
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_puzzling_echidna_test() {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(4), false),
        Err(MathError::PriceOverflow)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_returns_input_price_if_amount_in_is_zero_and_zero_for_one_equals_true(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_output(price, e18_u128(1) / 10, U256::ZERO, true),
        Ok(price)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_returns_input_price_if_amount_in_is_zero_and_zero_for_one_equals_false(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_output(price, e18_u128(1) / 10, U256::ZERO, false),
        Ok(price)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_output_amount_of0_1_currency1() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(u160("88031291682515930659493278152"))
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_output_amount_of0_1_currency0() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("71305346262837903834189555302"))
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_amount_out_is_impossible_in_zero_for_one_direction(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), 1, U256::MAX, true),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn test_get_next_sqrt_price_from_output_reverts_if_amount_out_is_impossible_in_one_for_zero_direction(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), 1, U256::MAX, false),
        Err(MathError::PriceOverflow)
    );
}

#[test]
fn test_get_amount0_delta_returns0_if_liquidity_is0() {
    assert_eq!(
        get_amount0_delta(sqrt_price_1_1(), encode(2, 1), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn test_get_amount0_delta_returns0_if_prices_are_equal() {
    assert_eq!(
        get_amount0_delta(sqrt_price_1_1(), sqrt_price_1_1(), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn test_get_amount0_delta_reverts_if_price_is_zero() {
    assert_eq!(
        get_amount0_delta(U160::ZERO, U160::ONE, 1, true),
        Err(MathError::InvalidPrice)
    );
}

#[test]
fn test_get_amount0_delta_1_amount1_for_price_of1_to1_21() {
    let amount0 = get_amount0_delta(sqrt_price_1_1(), sqrt_price_121_100(), e18_u128(1), true);
    assert_eq!(amount0, Ok(u256("90909090909090910")));
    let rounded_down =
        get_amount0_delta(sqrt_price_1_1(), sqrt_price_121_100(), e18_u128(1), false);
    assert_eq!(rounded_down, Ok(u256("90909090909090909")));
}

#[test]
fn test_get_amount0_delta_works_for_prices_that_overflow() {
    // encodeSqrtPriceX96(2^90, 1) and encodeSqrtPriceX96(2^96, 1)
    let sqrt_p_1 = u160("2787593149816327892691964784081045188247552");
    let sqrt_p_2 = u160("22300745198530623141535718272648361505980416");
    assert_eq!(sqrt_p_1, encode_price_sqrt(U256::ONE << 90, U256::ONE));
    assert_eq!(sqrt_p_2, encode_price_sqrt(U256::ONE << 96, U256::ONE));
    let up = get_amount0_delta(sqrt_p_1, sqrt_p_2, e18_u128(1), true).unwrap();
    let down = get_amount0_delta(sqrt_p_1, sqrt_p_2, e18_u128(1), false).unwrap();
    assert_eq!(up, down + U256::ONE);
}

#[test]
fn test_get_amount1_delta_returns0_if_liquidity_is0() {
    assert_eq!(
        get_amount1_delta(sqrt_price_1_1(), encode(2, 1), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn test_get_amount1_delta_returns0_if_prices_are_equal() {
    assert_eq!(
        get_amount1_delta(sqrt_price_1_1(), sqrt_price_1_1(), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn test_get_amount1_delta_1_amount1_for_price_of1_to1_21() {
    let amount1 = get_amount1_delta(sqrt_price_1_1(), sqrt_price_121_100(), e18_u128(1), true);
    assert_eq!(amount1, Ok(u256("100000000000000000")));
    let rounded_down =
        get_amount1_delta(sqrt_price_1_1(), sqrt_price_121_100(), e18_u128(1), false);
    assert_eq!(rounded_down, Ok(u256("99999999999999999")));
}

#[test]
fn test_swap_computation_sqrt_p_timessqrt_q_overflows() {
    let sqrt_p = u160("1025574284609383690408304870162715216695788925244");
    let liquidity = 50015962439936049619261659728067971248u128;
    let sqrt_q = get_next_sqrt_price_from_input(sqrt_p, liquidity, U256::from(406), true).unwrap();
    assert_eq!(
        sqrt_q,
        u160("1025574284609383582644711336373707553698163132913")
    );
    assert_eq!(
        get_amount0_delta(sqrt_q, sqrt_p, liquidity, true),
        Ok(U256::from(406))
    );
}

// v3 SqrtPriceMath.spec.ts, `#getNextSqrtPriceFromInput`.

#[test]
fn v3_get_next_sqrt_price_from_input_fails_if_price_is_zero() {
    assert!(get_next_sqrt_price_from_input(U160::ZERO, 0, tenth(), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_input_fails_if_liquidity_is_zero() {
    assert!(get_next_sqrt_price_from_input(U160::ONE, 0, tenth(), true).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_input_fails_if_input_amount_overflows_the_price() {
    assert!(get_next_sqrt_price_from_input(U160::MAX, 1024, U256::from(1024), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_input_any_input_amount_cannot_underflow_the_price() {
    assert_eq!(
        get_next_sqrt_price_from_input(U160::ONE, 1, U256::ONE << 255, true),
        Ok(U160::ONE)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_returns_input_price_if_amount_in_is_zero_and_zero_for_one_true(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_input(price, e18_u128(1) / 10, U256::ZERO, true),
        Ok(price)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_returns_input_price_if_amount_in_is_zero_and_zero_for_one_false(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_input(price, e18_u128(1) / 10, U256::ZERO, false),
        Ok(price)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_returns_the_minimum_price_for_max_inputs() {
    let sqrt_p = U160::MAX;
    let liquidity = u128::MAX;
    let max_amount_no_overflow = U256::MAX - (U256::from(liquidity) << 96) / U256::from(sqrt_p);
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_p, liquidity, max_amount_no_overflow, true),
        Ok(U160::ONE)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_input_amount_of_0_1_token1() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(u160("87150978765690771352898345369"))
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_input_amount_of_0_1_token0() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("72025602285694852357767227579"))
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_amount_in_greater_than_uint96_max_and_zero_for_one_true() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(10), U256::ONE << 100, true),
        Ok(u160("624999999995069620"))
    );
}

#[test]
fn v3_get_next_sqrt_price_from_input_can_return_1_with_enough_amount_in_and_zero_for_one_true() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), 1, U256::MAX / U256::from(2), true),
        Ok(U160::ONE)
    );
}

// v3 SqrtPriceMath.spec.ts, `#getNextSqrtPriceFromOutput`.

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_price_is_zero() {
    assert!(get_next_sqrt_price_from_output(U160::ZERO, 0, tenth(), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_liquidity_is_zero() {
    assert!(get_next_sqrt_price_from_output(U160::ONE, 0, tenth(), true).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_output_amount_is_exactly_the_virtual_reserves_of_token0(
) {
    assert!(get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(4), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_output_amount_is_greater_than_virtual_reserves_of_token0(
) {
    assert!(get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(5), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_output_amount_is_greater_than_virtual_reserves_of_token1(
) {
    assert!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262145), true).is_err()
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_fails_if_output_amount_is_exactly_the_virtual_reserves_of_token1(
) {
    assert!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262144), true).is_err()
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_succeeds_if_output_amount_is_just_less_than_the_virtual_reserves_of_token1(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(262143), true),
        Ok(u160("77371252455336267181195264"))
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_puzzling_echidna_test() {
    assert!(get_next_sqrt_price_from_output(reserves_price(), 1024, U256::from(4), false).is_err());
}

#[test]
fn v3_get_next_sqrt_price_from_output_returns_input_price_if_amount_in_is_zero_and_zero_for_one_true(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_output(price, e18_u128(1) / 10, U256::ZERO, true),
        Ok(price)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_returns_input_price_if_amount_in_is_zero_and_zero_for_one_false(
) {
    let price = sqrt_price_1_1();
    assert_eq!(
        get_next_sqrt_price_from_output(price, e18_u128(1) / 10, U256::ZERO, false),
        Ok(price)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_output_amount_of_0_1_token1() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(u160("88031291682515930659493278152"))
    );
}

/// v3 names this test "output amount of 0.1 token1" as well; it takes token1 out, zero for one.
#[test]
fn v3_get_next_sqrt_price_from_output_output_amount_of_0_1_token1_zero_for_one() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("71305346262837903834189555302"))
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_reverts_if_amount_out_is_impossible_in_zero_for_one_direction(
) {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), 1, U256::MAX, true),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_get_next_sqrt_price_from_output_reverts_if_amount_out_is_impossible_in_one_for_zero_direction(
) {
    assert!(get_next_sqrt_price_from_output(sqrt_price_1_1(), 1, U256::MAX, false).is_err());
}

// v3 SqrtPriceMath.spec.ts, `#getAmount0Delta`, `#getAmount1Delta` and "swap computation".

#[test]
fn v3_get_amount0_delta_returns_0_if_liquidity_is_0() {
    assert_eq!(
        get_amount0_delta(encode(1, 1), encode(2, 1), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn v3_get_amount0_delta_returns_0_if_prices_are_equal() {
    assert_eq!(
        get_amount0_delta(encode(1, 1), encode(1, 1), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn v3_get_amount0_delta_returns_0_1_amount1_for_price_of_1_to_1_21() {
    let up = get_amount0_delta(encode(1, 1), encode(121, 100), e18_u128(1), true).unwrap();
    assert_eq!(up, u256("90909090909090910"));
    let down = get_amount0_delta(encode(1, 1), encode(121, 100), e18_u128(1), false).unwrap();
    assert_eq!(down, up - U256::ONE);
}

#[test]
fn v3_get_amount0_delta_works_for_prices_that_overflow() {
    let a = encode_price_sqrt(U256::ONE << 90, U256::ONE);
    let b = encode_price_sqrt(U256::ONE << 96, U256::ONE);
    let up = get_amount0_delta(a, b, e18_u128(1), true).unwrap();
    let down = get_amount0_delta(a, b, e18_u128(1), false).unwrap();
    assert_eq!(up, down + U256::ONE);
}

#[test]
fn v3_get_amount1_delta_returns_0_if_liquidity_is_0() {
    assert_eq!(
        get_amount1_delta(encode(1, 1), encode(2, 1), 0, true),
        Ok(U256::ZERO)
    );
}

/// The v3 test calls `getAmount0Delta` here; we check both.
#[test]
fn v3_get_amount1_delta_returns_0_if_prices_are_equal() {
    assert_eq!(
        get_amount0_delta(encode(1, 1), encode(1, 1), 0, true),
        Ok(U256::ZERO)
    );
    assert_eq!(
        get_amount1_delta(encode(1, 1), encode(1, 1), 0, true),
        Ok(U256::ZERO)
    );
}

#[test]
fn v3_get_amount1_delta_returns_0_1_amount1_for_price_of_1_to_1_21() {
    let up = get_amount1_delta(encode(1, 1), encode(121, 100), e18_u128(1), true).unwrap();
    assert_eq!(up, u256("100000000000000000"));
    let down = get_amount1_delta(encode(1, 1), encode(121, 100), e18_u128(1), false).unwrap();
    assert_eq!(down, up - U256::ONE);
}

#[test]
fn v3_swap_computation_sqrt_p_times_sqrt_q_overflows() {
    let sqrt_p = u160("1025574284609383690408304870162715216695788925244");
    let liquidity = 50015962439936049619261659728067971248u128;
    let sqrt_q = get_next_sqrt_price_from_input(sqrt_p, liquidity, U256::from(406), true).unwrap();
    assert_eq!(
        sqrt_q,
        u160("1025574284609383582644711336373707553698163132913")
    );
    assert_eq!(
        get_amount0_delta(sqrt_q, sqrt_p, liquidity, true),
        Ok(U256::from(406))
    );
}

// Our own edge cases: the raw functions behind the input and output helpers.

#[test]
fn amount0_zero_amount_returns_the_price_even_without_liquidity() {
    for add in [true, false] {
        assert_eq!(
            get_next_sqrt_price_from_amount0_rounding_up(U160::ZERO, 0, U256::ZERO, add),
            Ok(U160::ZERO)
        );
    }
}

#[test]
fn amount0_adding_with_no_price_and_no_liquidity_divides_by_zero() {
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(U160::ZERO, 0, U256::ONE, true),
        Err(MathError::MulDivByZero)
    );
    // With a price but no liquidity the price drops to zero.
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(U160::ONE, 0, U256::ONE, true),
        Ok(U160::ZERO)
    );
}

#[test]
fn amount0_adding_falls_back_when_the_product_overflows() {
    // amount * price overflows, so the price comes from L / (L / P + amount).
    let price = U160::MAX;
    let amount = U256::MAX / U256::from(2);
    let next =
        get_next_sqrt_price_from_amount0_rounding_up(price, u128::MAX, amount, true).unwrap();
    assert_eq!(next, U160::ONE);
    // The sum L / P + amount overflows.
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(U160::ONE, u128::MAX, U256::MAX, true),
        Err(MathError::Overflow)
    );
}

#[test]
fn amount0_removing_errors() {
    // The product overflows.
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(U160::MAX, u128::MAX, U256::MAX, false),
        Err(MathError::PriceOverflow)
    );
    // The new price does not fit in 160 bits.
    let price = U160::MAX;
    let liquidity = u128::MAX;
    let amount = (U256::from(liquidity) << 96) / U256::from(price) - U256::ONE;
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(price, liquidity, amount, false),
        Err(MathError::CastOverflow)
    );
    // The new price does not even fit in 256 bits: `L << 96` is barely above `amount * P`.
    let price = u160("1461501637330902918045228507687754344481729544191");
    let amount = u256("18446744073709551618");
    assert_eq!(
        get_next_sqrt_price_from_amount0_rounding_up(price, liquidity, amount, false),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn amount1_errors() {
    // Adding with no liquidity divides by zero, even for a zero amount.
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::ONE, 0, U256::ZERO, true),
        Err(MathError::DivisionByZero)
    );
    // Above 160 bits the amount goes through mul_div, which also refuses zero liquidity.
    let big = U256::from(U160::MAX) + U256::ONE;
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::ONE, 0, big, true),
        Err(MathError::MulDivByZero)
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::ONE, 0, big, false),
        Err(MathError::MulDivByZero)
    );
    // Adding past 2^256 and past 2^160.
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, 1, U256::MAX >> 96, true),
        Err(MathError::Overflow)
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, 1, U256::ONE, true),
        Err(MathError::CastOverflow)
    );
    // Removing without liquidity rounds the quotient to zero: the price stays unless it is zero.
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::from(5), 0, U256::ONE, false),
        Ok(U160::from(5))
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::ZERO, 0, U256::ONE, false),
        Err(MathError::NotEnoughLiquidity)
    );
    // Large amounts through mul_div.
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, u128::MAX, big, true),
        Err(MathError::CastOverflow)
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, 1, U256::MAX, true),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, 1, U256::MAX, false),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_next_sqrt_price_from_amount1_rounding_down(U160::MAX, u128::MAX, big, false),
        Ok(u160("1461501636990620551282746369252908412224164331517"))
    );
}

#[test]
fn input_and_output_pass_mul_div_overflows_on() {
    // Token1 in: past 160 bits the amount goes through mul_div, whose result does not fit.
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), 1, U256::MAX, false),
        Err(MathError::MulDivOverflow)
    );
    // Token0 out: the new price does not fit in 256 bits, as in `amount0_removing_errors`.
    let price = u160("1461501637330902918045228507687754344481729544191");
    let amount = u256("18446744073709551618");
    assert_eq!(
        get_next_sqrt_price_from_output(price, u128::MAX, amount, false),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn amount0_delta_round_down_divides_by_the_lower_price() {
    // Both prices non-zero, in either order.
    let a = encode(1, 4);
    let b = encode(4, 1);
    assert_eq!(
        get_amount0_delta(a, b, e18_u128(1), false),
        get_amount0_delta(b, a, e18_u128(1), false)
    );
    assert_eq!(
        get_amount0_delta(U160::MAX, U160::ZERO, 1, false),
        Err(MathError::InvalidPrice)
    );
}

#[test]
fn abs_diff_is_symmetric() {
    assert_eq!(abs_diff(U160::MAX, U160::ZERO), U256::from(U160::MAX));
    assert_eq!(abs_diff(U160::ZERO, U160::MAX), U256::from(U160::MAX));
    assert_eq!(abs_diff(U160::from(7), U160::from(7)), U256::ZERO);
}

#[test]
fn amount_deltas_at_the_extremes() {
    // The largest token1 amount: all liquidity across the whole price range.
    let amount1 = get_amount1_delta(U160::ZERO, U160::MAX, u128::MAX, true).unwrap();
    let product = U512::from(u128::MAX) * U512::from(U160::MAX);
    assert_eq!(U512::from(amount1), (product >> 96) + U512::ONE);
    let amount0 = get_amount0_delta(U160::ONE, U160::MAX, u128::MAX, true).unwrap();
    assert!(amount0 <= U256::from(u128::MAX) << 96);
}

#[test]
fn signed_deltas_take_the_v4_signs() {
    let (a, b) = (sqrt_price_1_1(), sqrt_price_121_100());
    let liquidity = e18_u128(1) as i128;
    let added0 = get_amount0_delta_signed(a, b, liquidity).unwrap();
    let removed0 = get_amount0_delta_signed(a, b, -liquidity).unwrap();
    assert_eq!(added0, -I256::try_from(90909090909090910u128).unwrap());
    assert_eq!(removed0, I256::try_from(90909090909090909u128).unwrap());
    let added1 = get_amount1_delta_signed(a, b, liquidity).unwrap();
    let removed1 = get_amount1_delta_signed(a, b, -liquidity).unwrap();
    assert_eq!(added1, -I256::try_from(100000000000000000u128).unwrap());
    assert_eq!(removed1, I256::try_from(99999999999999999u128).unwrap());
    assert_eq!(get_amount0_delta_signed(a, b, 0), Ok(I256::ZERO));
    assert_eq!(get_amount1_delta_signed(a, b, 0), Ok(I256::ZERO));
    // int128.min is a removal of 2^127.
    let min0 = get_amount0_delta_signed(a, b, i128::MIN).unwrap();
    assert_eq!(
        min0,
        I256::try_from(get_amount0_delta(a, b, 1 << 127, false).unwrap()).unwrap()
    );
    assert_eq!(
        get_amount0_delta_signed(U160::ZERO, b, 1),
        Err(MathError::InvalidPrice)
    );
}

proptest! {
    #![proptest_config(config())]

    /// Echidna `mulDivRoundingUpInvariants`.
    #[test]
    fn echidna_mul_div_rounding_up_invariants(x in any_u256(), y in any_u256(), z in any_u256()) {
        prop_assume!(!z.is_zero());
        if let (Ok(not_rounded_up), Ok(rounded_up)) = (mul_div(x, y, z), mul_div_rounding_up(x, y, z)) {
            prop_assert!(rounded_up >= not_rounded_up);
            prop_assert!(rounded_up - not_rounded_up < U256::from(2));
            if rounded_up - not_rounded_up == U256::ONE {
                prop_assert!(!x.mul_mod(y, z).is_zero());
            } else {
                prop_assert!(x.mul_mod(y, z).is_zero());
            }
        }
    }

    /// Echidna `getNextSqrtPriceFromInputInvariants`: calls that revert there are skipped.
    #[test]
    fn echidna_get_next_sqrt_price_from_input_invariants(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        amount_in in any_u256(),
        zero_for_one in any::<bool>(),
    ) {
        if let Ok(sqrt_q) = get_next_sqrt_price_from_input(sqrt_p, liquidity, amount_in, zero_for_one) {
            if zero_for_one {
                prop_assert!(sqrt_q <= sqrt_p);
                if let Ok(needed) = get_amount0_delta(sqrt_q, sqrt_p, liquidity, true) {
                    prop_assert!(amount_in >= needed);
                }
            } else {
                prop_assert!(sqrt_q >= sqrt_p);
                prop_assert!(amount_in >= get_amount1_delta(sqrt_p, sqrt_q, liquidity, true).unwrap());
            }
        }
    }

    /// Echidna `getNextSqrtPriceFromOutputInvariants`.
    #[test]
    fn echidna_get_next_sqrt_price_from_output_invariants(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        amount_out in any_u256(),
        zero_for_one in any::<bool>(),
    ) {
        if let Ok(sqrt_q) = get_next_sqrt_price_from_output(sqrt_p, liquidity, amount_out, zero_for_one) {
            if zero_for_one {
                prop_assert!(sqrt_q <= sqrt_p);
                prop_assert!(amount_out <= get_amount1_delta(sqrt_q, sqrt_p, liquidity, false).unwrap());
            } else {
                prop_assert!(sqrt_q > U160::ZERO);
                prop_assert!(sqrt_q >= sqrt_p);
                prop_assert!(amount_out <= get_amount0_delta(sqrt_p, sqrt_q, liquidity, false).unwrap());
            }
        }
    }

    /// Echidna `getNextSqrtPriceFromAmount0RoundingUpInvariants`.
    #[test]
    fn echidna_get_next_sqrt_price_from_amount0_rounding_up_invariants(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        amount in any_u256(),
        add in any::<bool>(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && liquidity > 0);
        if let Ok(sqrt_q) = get_next_sqrt_price_from_amount0_rounding_up(sqrt_p, liquidity, amount, add) {
            if add {
                prop_assert!(sqrt_q <= sqrt_p);
            } else {
                prop_assert!(sqrt_q >= sqrt_p);
            }
            if amount.is_zero() {
                prop_assert_eq!(sqrt_q, sqrt_p);
            }
        }
    }

    /// Echidna `getNextSqrtPriceFromAmount1RoundingDownInvariants`.
    #[test]
    fn echidna_get_next_sqrt_price_from_amount1_rounding_down_invariants(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        amount in any_u256(),
        add in any::<bool>(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && liquidity > 0);
        if let Ok(sqrt_q) = get_next_sqrt_price_from_amount1_rounding_down(sqrt_p, liquidity, amount, add) {
            if add {
                prop_assert!(sqrt_q >= sqrt_p);
            } else {
                prop_assert!(sqrt_q <= sqrt_p);
            }
            if amount.is_zero() {
                prop_assert_eq!(sqrt_q, sqrt_p);
            }
        }
    }

    /// Echidna `getAmount0DeltaInvariants`.
    #[test]
    fn echidna_get_amount0_delta_invariants(
        sqrt_p in any_u160(),
        sqrt_q in any_u160(),
        liquidity in any_u128(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && !sqrt_q.is_zero());
        let down = get_amount0_delta(sqrt_q, sqrt_p, liquidity, false).unwrap();
        prop_assert_eq!(down, get_amount0_delta(sqrt_p, sqrt_q, liquidity, false).unwrap());
        let up = get_amount0_delta(sqrt_q, sqrt_p, liquidity, true).unwrap();
        prop_assert_eq!(up, get_amount0_delta(sqrt_p, sqrt_q, liquidity, true).unwrap());
        prop_assert!(down <= up);
        prop_assert!(up - down < U256::from(2));
    }

    /// Echidna `getAmount0DeltaEquivalency`: when `sqrtP * sqrtQ` fits in 160 bits, the chained
    /// division equals one full precision division.
    #[test]
    fn echidna_get_amount0_delta_equivalency(
        a in any_u160(),
        b in any_u160(),
        liquidity in any_u128(),
        round_up in any::<bool>(),
    ) {
        // Pick `sqrt_q <= sqrt_p` with a product that fits in 160 bits.
        let sqrt_q = a % ((U160::ONE << 80) - U160::ONE) + U160::ONE;
        let sqrt_p = sqrt_q + b % (U160::MAX / sqrt_q - sqrt_q + U160::ONE);
        let denominator = U256::from(sqrt_p) * U256::from(sqrt_q);
        prop_assert!(denominator <= U256::from(U160::MAX));
        let numerator1 = U256::from(liquidity) << 96;
        let numerator2 = U256::from(sqrt_p - sqrt_q);
        let safe = if round_up {
            mul_div_rounding_up(numerator1, numerator2, denominator)
        } else {
            mul_div(numerator1, numerator2, denominator)
        };
        prop_assert_eq!(safe, get_amount0_delta(sqrt_q, sqrt_p, liquidity, round_up));
    }

    /// Echidna `getAmount1DeltaInvariants`.
    #[test]
    fn echidna_get_amount1_delta_invariants(
        sqrt_p in any_u160(),
        sqrt_q in any_u160(),
        liquidity in any_u128(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && !sqrt_q.is_zero());
        let down = get_amount1_delta(sqrt_p, sqrt_q, liquidity, false).unwrap();
        prop_assert_eq!(down, get_amount1_delta(sqrt_q, sqrt_p, liquidity, false).unwrap());
        let up = get_amount1_delta(sqrt_p, sqrt_q, liquidity, true).unwrap();
        prop_assert_eq!(up, get_amount1_delta(sqrt_q, sqrt_p, liquidity, true).unwrap());
        prop_assert!(down <= up);
        prop_assert!(up - down < U256::from(2));
    }

    /// Echidna `getAmount0DeltaSignedInvariants`, with v4's signs (see the top of the file).
    #[test]
    fn echidna_get_amount0_delta_signed_invariants(
        sqrt_p in any_u160(),
        sqrt_q in any_u160(),
        liquidity in any_i128(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && !sqrt_q.is_zero());
        let amount0 = get_amount0_delta_signed(sqrt_q, sqrt_p, liquidity).unwrap();
        check_signed_amount(amount0, liquidity, sqrt_p == sqrt_q)?;
    }

    /// Echidna `getAmount1DeltaSignedInvariants`, with v4's signs (see the top of the file).
    #[test]
    fn echidna_get_amount1_delta_signed_invariants(
        sqrt_p in any_u160(),
        sqrt_q in any_u160(),
        liquidity in any_i128(),
    ) {
        prop_assume!(!sqrt_p.is_zero() && !sqrt_q.is_zero());
        let amount1 = get_amount1_delta_signed(sqrt_p, sqrt_q, liquidity).unwrap();
        check_signed_amount(amount1, liquidity, sqrt_p == sqrt_q)?;
    }

    /// Echidna `getOutOfRangeMintInvariants`, with v4's signs: adding liquidity costs a strictly
    /// negative amount of both tokens unless the range is empty.
    #[test]
    fn echidna_get_out_of_range_mint_invariants(
        sqrt_a in any_u160(),
        sqrt_b in any_u160(),
        liquidity in positive_i128(),
    ) {
        let (sqrt_a, sqrt_b) = (sqrt_a.max(U160::ONE), sqrt_b.max(U160::ONE));
        let amount0 = get_amount0_delta_signed(sqrt_a, sqrt_b, liquidity).unwrap();
        let amount1 = get_amount1_delta_signed(sqrt_a, sqrt_b, liquidity).unwrap();
        if sqrt_a == sqrt_b {
            prop_assert!(amount0.is_zero() && amount1.is_zero());
        } else {
            prop_assert!(amount0.is_negative() && amount1.is_negative());
        }
    }

    /// Echidna `getInRangeMintInvariants`, with v4's signs: adding liquidity in range costs some
    /// of at least one token.
    #[test]
    fn echidna_get_in_range_mint_invariants(
        sqrt_lower in any_u160(),
        sqrt_current in any_u160(),
        sqrt_upper in any_u160(),
        liquidity in positive_i128(),
    ) {
        let mut prices = [sqrt_lower, sqrt_current, sqrt_upper].map(|p| p.max(U160::ONE));
        prices.sort();
        let [sqrt_lower, sqrt_current, sqrt_upper] = prices;
        prop_assume!(sqrt_lower < sqrt_upper);
        let amount0 = get_amount0_delta_signed(sqrt_current, sqrt_upper, liquidity).unwrap();
        let amount1 = get_amount1_delta_signed(sqrt_lower, sqrt_current, liquidity).unwrap();
        prop_assert!(amount0.is_negative() || amount1.is_negative());
    }

    /// Never panics over the whole input space, and errors only as v4 reverts.
    #[test]
    fn next_price_functions_never_panic(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        amount in any_u256(),
        flag in any::<bool>(),
    ) {
        let _ = get_next_sqrt_price_from_amount0_rounding_up(sqrt_p, liquidity, amount, flag);
        let _ = get_next_sqrt_price_from_amount1_rounding_down(sqrt_p, liquidity, amount, flag);
        let from_input = get_next_sqrt_price_from_input(sqrt_p, liquidity, amount, flag);
        let from_output = get_next_sqrt_price_from_output(sqrt_p, liquidity, amount, flag);
        if sqrt_p.is_zero() || liquidity == 0 {
            prop_assert_eq!(from_input, Err(MathError::InvalidPriceOrLiquidity));
            prop_assert_eq!(from_output, Err(MathError::InvalidPriceOrLiquidity));
        }
    }

    /// Rounding up minus rounding down is 0 or 1, and the signed forms match the unsigned ones.
    #[test]
    fn amount_rounding_and_signs(
        a in any_u160(),
        b in any_u160(),
        liquidity in any_u128(),
    ) {
        let up1 = get_amount1_delta(a, b, liquidity, true).unwrap();
        let down1 = get_amount1_delta(a, b, liquidity, false).unwrap();
        prop_assert!(up1 == down1 || up1 == down1 + U256::ONE);
        let magnitude = liquidity >> 1;
        let signed = magnitude as i128;
        let removed1 = get_amount1_delta_signed(a, b, -signed).unwrap();
        prop_assert_eq!(removed1.into_raw(), get_amount1_delta(a, b, magnitude, false).unwrap());
        match (get_amount0_delta(a, b, liquidity, true), get_amount0_delta(a, b, liquidity, false)) {
            (Ok(up0), Ok(down0)) => {
                prop_assert!(up0 == down0 || up0 == down0 + U256::ONE);
                let added0 = get_amount0_delta_signed(a, b, signed).unwrap();
                prop_assert_eq!(
                    added0.unsigned_abs(),
                    get_amount0_delta(a, b, magnitude, true).unwrap()
                );
            }
            (up0, down0) => {
                prop_assert!(a.is_zero() || b.is_zero());
                prop_assert_eq!(up0, Err(MathError::InvalidPrice));
                prop_assert_eq!(down0, Err(MathError::InvalidPrice));
            }
        }
    }

    /// More input moves the price further (never back).
    #[test]
    fn next_price_is_monotonic_in_the_amount(
        sqrt_p in any_u160(),
        liquidity in any_u128(),
        a in any_u256(),
        b in any_u256(),
        zero_for_one in any::<bool>(),
    ) {
        let (small, large) = if a <= b { (a, b) } else { (b, a) };
        if let (Ok(p_small), Ok(p_large)) = (
            get_next_sqrt_price_from_input(sqrt_p, liquidity, small, zero_for_one),
            get_next_sqrt_price_from_input(sqrt_p, liquidity, large, zero_for_one),
        ) {
            if zero_for_one {
                prop_assert!(p_large <= p_small);
            } else {
                prop_assert!(p_large >= p_small);
            }
        }
    }
}

/// A positive liquidity change.
fn positive_i128() -> impl Strategy<Value = i128> {
    any_i128().prop_map(|x| x.unsigned_abs().clamp(1, i128::MAX as u128) as i128)
}

/// v4 signs: removing liquidity gives a non-negative amount, adding a non-positive one, strictly
/// so when the prices differ.
fn check_signed_amount(
    amount: I256,
    liquidity: i128,
    same_price: bool,
) -> Result<(), TestCaseError> {
    if liquidity < 0 {
        prop_assert!(!amount.is_negative());
    }
    if liquidity > 0 {
        if same_price {
            prop_assert!(amount.is_zero());
        } else {
            prop_assert!(amount.is_negative());
        }
    }
    if liquidity == 0 {
        prop_assert!(amount.is_zero());
    }
    Ok(())
}

// Gas tests. v4 and v3 measure the next prices with the same inputs; each test also stands for
// v3's case and its snapshot entry. For the amount deltas v3 uses other prices, below.

/// v4 `test_getNextSqrtPriceFromInput_zeroForOneEqualsTrueGas`, v3 "zeroForOne = true gas".
#[test]
fn test_get_next_sqrt_price_from_input_zero_for_one_equals_true_gas() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("72025602285694852357767227579"))
    );
}

/// v4 `test_getNextSqrtPriceFromInput_zeroForOneEqualsFalseGas`, v3 "zeroForOne = false gas".
#[test]
fn test_get_next_sqrt_price_from_input_zero_for_one_equals_false_gas() {
    assert_eq!(
        get_next_sqrt_price_from_input(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(u160("87150978765690771352898345369"))
    );
}

/// v4 `test_getNextSqrtPriceFromOutput_zeroForOneEqualsTrueGas`, v3 "zeroForOne = true gas".
#[test]
fn test_get_next_sqrt_price_from_output_zero_for_one_equals_true_gas() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), true),
        Ok(u160("71305346262837903834189555302"))
    );
}

/// v4 `test_getNextSqrtPriceFromOutput_zeroForOneEqualsFalseGas`, v3 "zeroForOne = false gas".
#[test]
fn test_get_next_sqrt_price_from_output_zero_for_one_equals_false_gas() {
    assert_eq!(
        get_next_sqrt_price_from_output(sqrt_price_1_1(), e18_u128(1), tenth(), false),
        Ok(u160("88031291682515930659493278152"))
    );
}

#[test]
fn test_get_amount0_delta_gas_cost_for_amount0_where_round_up_is_true() {
    assert_eq!(
        get_amount0_delta(sqrt_price_121_100(), sqrt_price_1_1(), e18_u128(1), true),
        Ok(u256("90909090909090910"))
    );
}

#[test]
fn test_get_amount0_delta_gas_cost_for_amount0_where_round_up_is_false() {
    assert_eq!(
        get_amount0_delta(sqrt_price_121_100(), sqrt_price_1_1(), e18_u128(1), false),
        Ok(u256("90909090909090909"))
    );
}

#[test]
fn test_get_amount1_delta_gas_cost_for_amount1_where_round_up_is_true() {
    assert_eq!(
        get_amount1_delta(sqrt_price_121_100(), sqrt_price_1_1(), e18_u128(1), true),
        Ok(u256("100000000000000000"))
    );
}

#[test]
fn test_get_amount1_delta_gas_cost_for_amount1_where_round_up_is_false() {
    assert_eq!(
        get_amount1_delta(sqrt_price_121_100(), sqrt_price_1_1(), e18_u128(1), false),
        Ok(u256("99999999999999999"))
    );
}

/// v3 measures `getAmount0Delta` from `encodePriceSqrt(100, 121)`, in four cases: under
/// `#getAmount0Delta`, "roundUp = true" twice (the second passes false); under
/// `#getAmount1Delta`, "for amount0 where roundUp = true" and "= false". This one rounds up.
#[test]
fn v3_get_amount0_delta_gas_cost_for_amount0_where_round_up_is_true() {
    assert_eq!(
        get_amount0_delta(encode(100, 121), sqrt_price_1_1(), e18_u128(1), true),
        Ok(u256("100000000000000001"))
    );
}

/// The two v3 cases above that round down.
#[test]
fn v3_get_amount0_delta_gas_cost_for_amount0_where_round_up_is_false() {
    assert_eq!(
        get_amount0_delta(encode(100, 121), sqrt_price_1_1(), e18_u128(1), false),
        Ok(u256("100000000000000000"))
    );
}
