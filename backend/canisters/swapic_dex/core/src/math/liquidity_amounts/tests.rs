//! Ports of v3-periphery `LiquidityAmounts.spec.ts`, plus our own checks. The gas tests run the
//! calls they measure and check v3-periphery's results, from the oracle; gas itself does not
//! apply.

use alloy_primitives::{U160, U256};
use proptest::prelude::*;

use super::*;
use crate::math::sqrt_price_math::{get_amount0_delta, get_amount1_delta};
use crate::math::tests::{any_u128, any_u160, any_u256, config, encode, pool_sqrt_price, u256};
use crate::math::tick_math::{MAX_SQRT_PRICE, MIN_SQRT_PRICE};

/// The range used by every v3 test: `encodePriceSqrt(100, 110)` to `encodePriceSqrt(110, 100)`.
fn range() -> (U160, U160) {
    (encode(100, 110), encode(110, 100))
}

fn liquidity_for_amounts(price: U160, amount0: u64, amount1: u64) -> Result<u128, MathError> {
    let (a, b) = range();
    get_liquidity_for_amounts(price, a, b, U256::from(amount0), U256::from(amount1))
}

fn amounts_for_liquidity(price: U160, liquidity: u128) -> (U256, U256) {
    let (a, b) = range();
    get_amounts_for_liquidity(price, a, b, liquidity).unwrap()
}

fn amounts(amount0: u64, amount1: u64) -> (U256, U256) {
    (U256::from(amount0), U256::from(amount1))
}

#[test]
fn v3_get_liquidity_for_amounts_amounts_for_price_inside() {
    assert_eq!(liquidity_for_amounts(encode(1, 1), 100, 200), Ok(2148));
}

#[test]
fn v3_get_liquidity_for_amounts_amounts_for_price_below() {
    assert_eq!(liquidity_for_amounts(encode(99, 110), 100, 200), Ok(1048));
}

#[test]
fn v3_get_liquidity_for_amounts_amounts_for_price_above() {
    assert_eq!(liquidity_for_amounts(encode(111, 100), 100, 200), Ok(2097));
}

#[test]
fn v3_get_liquidity_for_amounts_amounts_for_price_equal_to_lower_boundary() {
    assert_eq!(liquidity_for_amounts(range().0, 100, 200), Ok(1048));
}

#[test]
fn v3_get_liquidity_for_amounts_amounts_for_price_equal_to_upper_boundary() {
    assert_eq!(liquidity_for_amounts(range().1, 100, 200), Ok(2097));
}

#[test]
fn v3_get_amounts_for_liquidity_amounts_for_price_inside() {
    assert_eq!(amounts_for_liquidity(encode(1, 1), 2148), amounts(99, 99));
}

#[test]
fn v3_get_amounts_for_liquidity_amounts_for_price_below() {
    assert_eq!(amounts_for_liquidity(encode(99, 110), 1048), amounts(99, 0));
}

#[test]
fn v3_get_amounts_for_liquidity_amounts_for_price_above() {
    assert_eq!(
        amounts_for_liquidity(encode(111, 100), 2097),
        amounts(0, 199)
    );
}

#[test]
fn v3_get_amounts_for_liquidity_amounts_for_price_on_lower_boundary() {
    assert_eq!(amounts_for_liquidity(range().0, 1048), amounts(99, 0));
}

#[test]
fn v3_get_amounts_for_liquidity_amounts_for_price_on_upper_boundary() {
    assert_eq!(amounts_for_liquidity(range().1, 2097), amounts(0, 199));
}

// Our own edge cases.

#[test]
fn bounds_may_come_in_either_order() {
    let (a, b) = range();
    let price = encode(1, 1);
    let (x0, x1) = amounts(100, 200);
    assert_eq!(get_liquidity_for_amounts(price, b, a, x0, x1), Ok(2148));
    assert_eq!(
        get_amounts_for_liquidity(price, b, a, 2148),
        Ok(amounts(99, 99))
    );
    assert_eq!(
        get_liquidity_for_amount0(b, a, x0),
        get_liquidity_for_amount0(a, b, x0)
    );
    assert_eq!(
        get_liquidity_for_amount1(b, a, x1),
        get_liquidity_for_amount1(a, b, x1)
    );
}

#[test]
fn an_empty_range_has_no_liquidity_to_buy() {
    let price = encode(1, 1);
    let one = U256::ONE;
    assert_eq!(
        get_liquidity_for_amount0(price, price, one),
        Err(MathError::MulDivByZero)
    );
    assert_eq!(
        get_liquidity_for_amount1(price, price, one),
        Err(MathError::MulDivByZero)
    );
    // At or below an empty range only token0 counts; above it only token1.
    assert_eq!(
        get_liquidity_for_amounts(price, price, price, one, one),
        Err(MathError::MulDivByZero)
    );
    let above = price + U160::ONE;
    assert_eq!(
        get_liquidity_for_amounts(above, price, price, one, one),
        Err(MathError::MulDivByZero)
    );
    // An empty range holds nothing.
    assert_eq!(
        get_amounts_for_liquidity(price, price, price, u128::MAX),
        Ok((U256::ZERO, U256::ZERO))
    );
    assert_eq!(
        get_amounts_for_liquidity(above, price, price, u128::MAX),
        Ok((U256::ZERO, U256::ZERO))
    );
}

#[test]
fn liquidity_above_u128_is_refused() {
    let low = MIN_SQRT_PRICE;
    let high = MIN_SQRT_PRICE + U160::ONE;
    let max = U256::from(u128::MAX);
    assert_eq!(
        get_liquidity_for_amount1(low, high, max),
        Err(MathError::LiquidityTooLarge)
    );
    let q96 = U160::ONE << 96;
    assert_eq!(
        get_liquidity_for_amount0(q96, q96 + U160::ONE, max),
        Err(MathError::LiquidityTooLarge)
    );
    // Inside the range both sides must fit, even when the other one is smaller, as in v3.
    assert_eq!(
        get_liquidity_for_amounts(q96, q96 - U160::ONE, q96 + U160::ONE, max, U256::ONE),
        Err(MathError::LiquidityTooLarge)
    );
    assert_eq!(
        get_liquidity_for_amounts(q96, q96 - U160::ONE, q96 + U160::ONE, U256::ONE, max),
        Err(MathError::LiquidityTooLarge)
    );
    // Below the range only token0 counts, above it only token1.
    assert_eq!(
        get_liquidity_for_amounts(q96, q96, q96 + U160::ONE, max, U256::ZERO),
        Err(MathError::LiquidityTooLarge)
    );
    assert_eq!(
        get_liquidity_for_amounts(high, low, high, U256::ZERO, max),
        Err(MathError::LiquidityTooLarge)
    );
}

#[test]
fn liquidity_above_u256_is_refused() {
    assert_eq!(
        get_liquidity_for_amount1(U160::ZERO, U160::ONE, U256::MAX),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_liquidity_for_amount0(U160::MAX - U160::ONE, U160::MAX, U256::MAX),
        Err(MathError::MulDivOverflow)
    );
    // The same overflows through each side of `get_liquidity_for_amounts`: below the range,
    // inside it on the token0 side and on the token1 side, and above it.
    let two = U160::from(2);
    assert_eq!(
        get_liquidity_for_amounts(
            U160::MAX - U160::ONE,
            U160::MAX - U160::ONE,
            U160::MAX,
            U256::MAX,
            U256::ZERO
        ),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_liquidity_for_amounts(
            U160::MAX - U160::ONE,
            U160::MAX - two,
            U160::MAX,
            U256::MAX,
            U256::ZERO
        ),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_liquidity_for_amounts(U160::ONE, U160::ZERO, two, U256::ZERO, U256::MAX),
        Err(MathError::MulDivOverflow)
    );
    assert_eq!(
        get_liquidity_for_amounts(U160::ONE, U160::ZERO, U160::ONE, U256::ZERO, U256::MAX),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn a_zero_price_bound_holds_no_valued_token0() {
    // Token0 is valued by dividing by both bounds.
    assert_eq!(
        get_amount0_for_liquidity(U160::ZERO, U160::ONE, 1),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(
        get_amount0_for_liquidity(U160::ZERO, U160::ZERO, 1),
        Err(MathError::MulDivByZero)
    );
    assert_eq!(
        get_amounts_for_liquidity(U160::ZERO, U160::ZERO, U160::ONE, 1),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(
        get_amounts_for_liquidity(U160::ZERO, U160::ZERO, U160::ZERO, 1),
        Err(MathError::MulDivByZero)
    );
    // Token1 needs no division.
    assert_eq!(
        get_amount1_for_liquidity(U160::ZERO, U160::MAX, 1),
        Ok(U256::from(U160::MAX) >> 96)
    );
    // And a zero price below a positive range buys no liquidity with token0.
    assert_eq!(
        get_liquidity_for_amount0(U160::ZERO, U160::ONE, U256::MAX),
        Ok(0)
    );
}

#[test]
fn full_range_with_the_most_liquidity() {
    let (low, high) = (MIN_SQRT_PRICE, MAX_SQRT_PRICE);
    let amount0 = u256("6276865795046577716716727052920969657919881535178523893767");
    let amount1 = u256("6276865796315986613307619852238232712829278890652951511957");
    assert_eq!(
        get_amounts_for_liquidity(low, low, high, u128::MAX),
        Ok((amount0, U256::ZERO))
    );
    assert_eq!(
        get_amounts_for_liquidity(high, low, high, u128::MAX),
        Ok((U256::ZERO, amount1))
    );
    // Buying liquidity back with those amounts rounds down.
    assert_eq!(
        get_liquidity_for_amount0(low, high, amount0),
        Ok(340282366920938463463374607427658026921)
    );
    assert_eq!(
        get_liquidity_for_amount1(low, high, amount1),
        Ok(u128::MAX - 1)
    );
    assert_eq!(
        get_amounts_for_liquidity(low, low, high, 0),
        Ok((U256::ZERO, U256::ZERO))
    );
}

proptest! {
    #![proptest_config(config())]

    /// Never panics over the whole input space.
    #[test]
    fn never_panics(
        price in any_u160(),
        a in any_u160(),
        b in any_u160(),
        amount0 in any_u256(),
        amount1 in any_u256(),
        liquidity in any_u128(),
    ) {
        let _ = get_liquidity_for_amounts(price, a, b, amount0, amount1);
        let _ = get_amounts_for_liquidity(price, a, b, liquidity);
    }

    /// Pool prices never fail to value liquidity, and the order of the bounds does not matter.
    #[test]
    fn amounts_for_liquidity_at_pool_prices(
        price in pool_sqrt_price(),
        a in pool_sqrt_price(),
        b in pool_sqrt_price(),
        liquidity in any_u128(),
    ) {
        let held = get_amounts_for_liquidity(price, a, b, liquidity);
        prop_assert!(held.is_ok());
        prop_assert_eq!(held, get_amounts_for_liquidity(price, b, a, liquidity));
    }

    /// The amounts a liquidity holds match the pool's own rounded down deltas.
    #[test]
    fn amounts_match_the_rounded_down_deltas(
        a in any_u160(),
        b in any_u160(),
        liquidity in any_u128(),
    ) {
        let amount0 = get_amount0_for_liquidity(a, b, liquidity);
        let delta0 = get_amount0_delta(a, b, liquidity, false);
        prop_assert_eq!(amount0.ok(), delta0.ok());
        prop_assert_eq!(amount0.is_err(), a.is_zero() || b.is_zero());
        prop_assert_eq!(
            get_amount1_for_liquidity(a, b, liquidity),
            get_amount1_delta(a, b, liquidity, false)
        );
    }

    /// Liquidity bought with some amounts never holds more than those amounts, and valuing it
    /// and buying again never gives more liquidity: rounding favours the pool.
    #[test]
    fn round_trips_round_toward_the_pool(
        price in pool_sqrt_price(),
        a in pool_sqrt_price(),
        b in pool_sqrt_price(),
        amount0 in any_u256(),
        amount1 in any_u256(),
    ) {
        if let Ok(liquidity) = get_liquidity_for_amounts(price, a, b, amount0, amount1) {
            let (held0, held1) = get_amounts_for_liquidity(price, a, b, liquidity).unwrap();
            prop_assert!(held0 <= amount0);
            prop_assert!(held1 <= amount1);
            let again = get_liquidity_for_amounts(price, a, b, held0, held1).unwrap();
            prop_assert!(again <= liquidity);
        }
    }

    /// More of a token never buys less liquidity.
    #[test]
    fn liquidity_grows_with_the_amount(
        a in pool_sqrt_price(),
        b in pool_sqrt_price(),
        x in any_u256(),
        y in any_u256(),
    ) {
        let (small, large) = if x <= y { (x, y) } else { (y, x) };
        if let (Ok(l_small), Ok(l_large)) =
            (get_liquidity_for_amount0(a, b, small), get_liquidity_for_amount0(a, b, large))
        {
            prop_assert!(l_small <= l_large);
        }
        if let (Ok(l_small), Ok(l_large)) =
            (get_liquidity_for_amount1(a, b, small), get_liquidity_for_amount1(a, b, large))
        {
            prop_assert!(l_small <= l_large);
        }
    }
}

// Gas tests, each with its snapshot entry. The cases for `getAmountsForLiquidity` pass other
// liquidities than the value tests at the same prices.

#[test]
fn v3_get_liquidity_for_amount0_gas() {
    let (a, b) = range();
    assert_eq!(get_liquidity_for_amount0(a, b, U256::from(100)), Ok(1048));
}

#[test]
fn v3_get_liquidity_for_amount1_gas() {
    let (a, b) = range();
    assert_eq!(get_liquidity_for_amount1(a, b, U256::from(100)), Ok(1048));
}

#[test]
fn v3_get_liquidity_for_amounts_gas_for_price_below() {
    assert_eq!(liquidity_for_amounts(encode(99, 110), 100, 200), Ok(1048));
}

#[test]
fn v3_get_liquidity_for_amounts_gas_for_price_above() {
    assert_eq!(liquidity_for_amounts(encode(111, 100), 100, 200), Ok(2097));
}

#[test]
fn v3_get_liquidity_for_amounts_gas_for_price_inside() {
    assert_eq!(liquidity_for_amounts(encode(1, 1), 100, 200), Ok(2148));
}

#[test]
fn v3_get_amount0_for_liquidity_gas() {
    let (a, b) = range();
    assert_eq!(get_amount0_for_liquidity(a, b, 100), Ok(U256::from(9)));
}

/// v3's second `#getLiquidityForAmount1` block, which measures `getAmount1ForLiquidity`.
#[test]
fn v3_get_amount1_for_liquidity_gas() {
    let (a, b) = range();
    assert_eq!(get_amount1_for_liquidity(a, b, 100), Ok(U256::from(9)));
}

#[test]
fn v3_get_amounts_for_liquidity_gas_for_price_below() {
    let (a, b) = range();
    assert_eq!(
        get_amounts_for_liquidity(encode(99, 110), a, b, 2148),
        Ok(amounts(204, 0))
    );
}

#[test]
fn v3_get_amounts_for_liquidity_gas_for_price_above() {
    let (a, b) = range();
    assert_eq!(
        get_amounts_for_liquidity(encode(111, 100), a, b, 1048),
        Ok(amounts(0, 99))
    );
}

#[test]
fn v3_get_amounts_for_liquidity_gas_for_price_inside() {
    let (a, b) = range();
    assert_eq!(
        get_amounts_for_liquidity(encode(1, 1), a, b, 2097),
        Ok(amounts(97, 97))
    );
}
