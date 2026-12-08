//! Ports of v4 `LiquidityMath.t.sol` and v3 `LiquidityMath.spec.ts`, plus our own checks. The
//! gas tests run the calls they measure and check v4's results, from the oracle; gas itself
//! does not apply.

use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_i128, any_u128, config};

/// The reference implementation from the v4 test file: `None` where Solidity panics.
fn add_delta_reference(x: u128, y: i128) -> Option<u128> {
    if y < 0 {
        x.checked_sub(y.checked_neg()? as u128)
    } else {
        x.checked_add(y as u128)
    }
}

#[test]
fn test_add_delta_throws_for_underflow() {
    assert_eq!(add_delta(0, -1), Err(MathError::LiquidityUnderflow));
    assert_eq!(
        add_delta(i128::MAX as u128, i128::MIN),
        Err(MathError::LiquidityUnderflow)
    );
}

#[test]
fn test_add_delta_throws_for_overflow() {
    assert_eq!(add_delta(u128::MAX, 1), Err(MathError::LiquidityOverflow));
}

#[test]
fn test_add_delta_sub_int128min_throws_for_reference_only() {
    let x = i128::MIN.unsigned_abs();
    assert_eq!(add_delta(x, i128::MIN), Ok(0));
    assert_eq!(add_delta_reference(x, i128::MIN), None);
}

// v3 LiquidityMath.spec.ts

#[test]
fn v3_add_delta_1_plus_0() {
    assert_eq!(add_delta(1, 0), Ok(1));
}

#[test]
fn v3_add_delta_1_plus_minus_1() {
    assert_eq!(add_delta(1, -1), Ok(0));
}

#[test]
fn v3_add_delta_1_plus_1() {
    assert_eq!(add_delta(1, 1), Ok(2));
}

/// v3 reverts with `LA`.
#[test]
fn v3_add_delta_2_128_minus_15_plus_15_overflows() {
    assert_eq!(
        add_delta(u128::MAX - 14, 15),
        Err(MathError::LiquidityOverflow)
    );
}

/// v3 reverts with `LS`.
#[test]
fn v3_add_delta_0_plus_minus_1_underflows() {
    assert_eq!(add_delta(0, -1), Err(MathError::LiquidityUnderflow));
}

/// v3 reverts with `LS`.
#[test]
fn v3_add_delta_3_plus_minus_4_underflows() {
    assert_eq!(add_delta(3, -4), Err(MathError::LiquidityUnderflow));
}

#[test]
fn edge_values() {
    assert_eq!(add_delta(u128::MAX, 0), Ok(u128::MAX));
    assert_eq!(add_delta(u128::MAX, i128::MIN), Ok(u128::MAX - (1 << 127)));
    assert_eq!(add_delta(0, i128::MAX), Ok(i128::MAX as u128));
    assert_eq!(
        add_delta(u128::MAX - (i128::MAX as u128), i128::MAX),
        Ok(u128::MAX)
    );
    assert_eq!(
        add_delta(u128::MAX - (i128::MAX as u128) + 1, i128::MAX),
        Err(MathError::LiquidityOverflow)
    );
    assert_eq!(
        add_delta((1 << 127) - 1, i128::MIN),
        Err(MathError::LiquidityUnderflow)
    );
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_add_delta_sub_int128min_fuzz(x in any_u128()) {
        let x = x.max(i128::MIN.unsigned_abs());
        prop_assert_eq!(add_delta(x, i128::MIN), Ok(x - i128::MIN.unsigned_abs()));
    }

    #[test]
    fn test_add_delta_fuzz(x in any_u128(), y in any_i128()) {
        prop_assume!(y != i128::MIN);
        match add_delta(x, y) {
            Ok(z) => prop_assert_eq!(Some(z), add_delta_reference(x, y)),
            Err(_) => prop_assert_eq!(add_delta_reference(x, y), None),
        }
    }

    /// The exact sum in 129-bit signed arithmetic decides the result and the error.
    #[test]
    fn matches_wide_arithmetic(x in any_u128(), y in any_i128()) {
        let sum = alloy_primitives::I256::try_from(x).unwrap()
            + alloy_primitives::I256::try_from(y).unwrap();
        let expected = if sum.is_negative() {
            Err(MathError::LiquidityUnderflow)
        } else {
            u128::try_from(sum).map_err(|_| MathError::LiquidityOverflow)
        };
        prop_assert_eq!(add_delta(x, y), expected);
    }
}

// Gas tests: v3 "gas add" and "gas sub", with their snapshot entries.

#[test]
fn v3_add_delta_gas_add() {
    assert_eq!(add_delta(15, 4), Ok(19));
}

#[test]
fn v3_add_delta_gas_sub() {
    assert_eq!(add_delta(15, -4), Ok(11));
}
