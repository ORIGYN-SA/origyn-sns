//! Ports of v4 `UnsafeMath.t.sol` and `UnsafeMathEchidnaTest.sol`, plus our own checks.

use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_u256, config};

fn q128() -> U256 {
    U256::ONE << 128
}

#[test]
fn test_div_rounding_up_max_input() {
    assert_eq!(div_rounding_up(U256::MAX, U256::MAX), U256::ONE);
}

#[test]
fn test_div_rounding_up_rounds_up() {
    assert_eq!(
        div_rounding_up(q128(), U256::from(3)),
        q128() / U256::from(3) + U256::ONE
    );
}

#[test]
fn test_simple_mul_div_succeeds() {
    assert_eq!(
        simple_mul_div(q128(), U256::from(3), U256::from(2)),
        q128() * U256::from(3) / U256::from(2)
    );
}

#[test]
fn test_simple_mul_div_no_overflow() {
    // `int128.max * 2^128` fits in 256 bits, the bound `test_fuzz_simple_mul_div_bounded` uses.
    let product = U256::from(i128::MAX as u128).checked_mul(q128());
    assert!(product.is_some());
}

#[test]
fn edge_values() {
    assert_eq!(div_rounding_up(U256::ZERO, U256::ONE), U256::ZERO);
    assert_eq!(div_rounding_up(U256::ONE, U256::MAX), U256::ONE);
    assert_eq!(div_rounding_up(U256::MAX, U256::ONE), U256::MAX);
    assert_eq!(div_rounding_up(U256::MAX, U256::from(2)), U256::ONE << 255);
    assert_eq!(div_rounding_up(U256::MAX, U256::ZERO), U256::ZERO);
    // The product wraps: (2^255 * 2) mod 2^256 = 0.
    assert_eq!(
        simple_mul_div(U256::ONE << 255, U256::from(2), U256::ONE),
        U256::ZERO
    );
    assert_eq!(simple_mul_div(U256::MAX, U256::MAX, U256::ZERO), U256::ZERO);
    assert_eq!(simple_mul_div(U256::MAX, U256::ONE, U256::MAX), U256::ONE);
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_div_rounding_up_zero_does_not_revert(x in any_u256()) {
        prop_assert_eq!(div_rounding_up(x, U256::ZERO), U256::ZERO);
    }

    #[test]
    fn test_fuzz_div_rounding_up(x in any_u256(), y in any_u256()) {
        prop_assume!(!y.is_zero());
        let result = div_rounding_up(x, y);
        prop_assert!(result == x / y || result == x / y + U256::ONE);
    }

    #[test]
    fn test_invariant_div_rounding_up(x in any_u256(), y in any_u256()) {
        prop_assume!(!y.is_zero());
        let diff = div_rounding_up(x, y) - x / y;
        let expected = if (x % y).is_zero() { U256::ZERO } else { U256::ONE };
        prop_assert_eq!(diff, expected);
    }

    #[test]
    fn test_simple_mul_div_zero_does_not_revert(a in any_u256(), b in any_u256()) {
        prop_assert_eq!(simple_mul_div(a, b, U256::ZERO), U256::ZERO);
    }

    #[test]
    fn test_fuzz_simple_mul_div_succeeds(a in any_u256(), b in any_u256(), denominator in any_u256()) {
        prop_assume!(!denominator.is_zero());
        prop_assert_eq!(simple_mul_div(a, b, denominator), a.wrapping_mul(b) / denominator);
    }

    #[test]
    fn test_fuzz_simple_mul_div_bounded(a in any_u256(), denominator in any_u256()) {
        let a = a % (U256::from(i128::MAX as u128) + U256::ONE);
        let denominator = denominator % U256::from(u128::MAX) + U256::ONE;
        prop_assert_eq!(simple_mul_div(a, q128(), denominator), a * q128() / denominator);
    }

    /// Echidna `checkDivRoundingUp`.
    #[test]
    fn echidna_check_div_rounding_up(x in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero());
        let diff = div_rounding_up(x, d) - x / d;
        prop_assert_eq!(diff, if (x % d).is_zero() { U256::ZERO } else { U256::ONE });
    }
}
