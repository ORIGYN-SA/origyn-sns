//! Ports of v4 `FullMath.t.sol`, v3 `FullMath.spec.ts` and `FullMathEchidnaTest.sol`, plus our
//! own checks.

use alloy_primitives::{U256, U512};
use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_u256, config, u256};

fn q128() -> U256 {
    U256::ONE << 128
}

fn n(value: u64) -> U256 {
    U256::from(value)
}

/// `x * y / d` computed in 512 bits, or `None` when it does not fit in 256 bits.
fn reference(x: U256, y: U256, d: U256, round_up: bool) -> Option<U256> {
    let product: U512 = x.widening_mul(y);
    let (quotient, remainder) = product.div_rem(U512::from(d));
    let quotient = if round_up && !remainder.is_zero() {
        quotient + U512::ONE
    } else {
        quotient
    };
    U256::uint_try_from(quotient).ok()
}

/// Solidity's `bound(x, 0, max)` for a fuzzed value.
fn bounded(x: U256, max: U256) -> U256 {
    if max == U256::MAX {
        x
    } else {
        x % (max + U256::ONE)
    }
}

/// The v4 test helper: true when `mul_div` or `mul_div_rounding_up` would overflow.
fn result_overflows(x: U256, y: U256, d: U256) -> bool {
    assert!(!d.is_zero());
    if x.is_zero() || y.is_zero() {
        return false;
    }
    reference(x, y, d, true).is_none()
}

#[test]
fn test_mul_div_reverts_with_overflowing_numerator_and_zero_denominator() {
    assert_eq!(
        mul_div(q128(), q128(), U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn test_mul_div_reverts_if_output_overflows() {
    assert_eq!(
        mul_div(q128(), q128(), U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn test_mul_div_reverts_overflow_with_all_max_inputs() {
    assert_eq!(
        mul_div(U256::MAX, U256::MAX, U256::MAX - U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn test_mul_div_valid_all_max_inputs() {
    assert_eq!(mul_div(U256::MAX, U256::MAX, U256::MAX), Ok(U256::MAX));
}

#[test]
fn test_mul_div_valid_without_phantom_overflow() {
    let result = q128() / n(3);
    assert_eq!(
        mul_div(q128(), n(50) * q128() / n(100), n(150) * q128() / n(100)),
        Ok(result)
    );
}

#[test]
fn test_mul_div_valid_with_phantom_overflow() {
    let result = n(4375) * q128() / n(1000);
    assert_eq!(mul_div(q128(), n(35) * q128(), n(8) * q128()), Ok(result));
}

#[test]
fn test_mul_div_phantom_overflow_repeating_decimal() {
    let result = q128() / n(3);
    assert_eq!(
        mul_div(q128(), n(1000) * q128(), n(3000) * q128()),
        Ok(result)
    );
}

#[test]
fn test_mul_div_rounding_up_valid_with_all_max_inputs() {
    assert_eq!(
        mul_div_rounding_up(U256::MAX, U256::MAX, U256::MAX),
        Ok(U256::MAX)
    );
}

#[test]
fn test_mul_div_rounding_up_valid_with_no_phantom_overflow() {
    let result = q128() / n(3) + U256::ONE;
    assert_eq!(
        mul_div_rounding_up(q128(), n(50) * q128() / n(100), n(150) * q128() / n(100)),
        Ok(result)
    );
}

/// The v4 test calls `mulDiv` here; we check both, since the division is exact.
#[test]
fn test_mul_div_rounding_up_valid_with_phantom_overflow() {
    let result = n(4375) * q128() / n(1000);
    assert_eq!(mul_div(q128(), n(35) * q128(), n(8) * q128()), Ok(result));
    assert_eq!(
        mul_div_rounding_up(q128(), n(35) * q128(), n(8) * q128()),
        Ok(result)
    );
}

#[test]
fn test_mul_div_rounding_up_valid_with_phantom_overflow_repeating_decimal() {
    let result = q128() / n(3) + U256::ONE;
    assert_eq!(
        mul_div_rounding_up(q128(), n(1000) * q128(), n(3000) * q128()),
        Ok(result)
    );
}

#[test]
fn test_mul_div_rounding_up_reverts_if_mul_div_overflows256_bits_after_rounding_up() {
    assert_eq!(
        mul_div_rounding_up(
            u256("535006138814359"),
            u256("432862656469423142931042426214547535783388063929571229938474969"),
            n(2),
        ),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn test_mul_div_rounding_up_reverts_if_mul_div_overflows256_bits_after_rounding_up_case2() {
    assert_eq!(
        mul_div_rounding_up(
            u256("115792089237316195423570985008687907853269984659341747863450311749907997002549"),
            u256("115792089237316195423570985008687907853269984659341747863450311749907997002550"),
            u256("115792089237316195423570985008687907853269984653042931687443039491902864365164"),
        ),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn test_result_overflows_helper() {
    assert!(!result_overflows(n(0), n(0), n(1)));
    assert!(!result_overflows(n(1), n(0), n(1)));
    assert!(!result_overflows(n(0), n(1), n(1)));
    assert!(!result_overflows(n(1), n(1), n(1)));
    assert!(!result_overflows(n(10000000), n(10000000), n(1)));
    assert!(!result_overflows(
        q128(),
        n(50) * q128() / n(100),
        n(150) * q128() / n(100)
    ));
    assert!(!result_overflows(q128(), n(35) * q128(), n(8) * q128()));
    assert!(result_overflows(
        U256::MAX,
        U256::MAX,
        U256::MAX - U256::ONE
    ));
    assert!(result_overflows(q128(), U256::MAX, n(1)));
}

// v3 FullMath.spec.ts

#[test]
fn v3_mul_div_reverts_if_denominator_is_0() {
    assert_eq!(
        mul_div(q128(), n(5), U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn v3_mul_div_reverts_if_denominator_is_0_and_numerator_overflows() {
    assert_eq!(
        mul_div(q128(), q128(), U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

/// v3 has this test twice under the same name.
#[test]
fn v3_mul_div_reverts_if_output_overflows_uint256() {
    assert_eq!(
        mul_div(q128(), q128(), U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_reverts_on_overflow_with_all_max_inputs() {
    assert_eq!(
        mul_div(U256::MAX, U256::MAX, U256::MAX - U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_all_max_inputs() {
    assert_eq!(mul_div(U256::MAX, U256::MAX, U256::MAX), Ok(U256::MAX));
}

#[test]
fn v3_mul_div_accurate_without_phantom_overflow() {
    assert_eq!(
        mul_div(q128(), n(50) * q128() / n(100), n(150) * q128() / n(100)),
        Ok(q128() / n(3))
    );
}

#[test]
fn v3_mul_div_accurate_with_phantom_overflow() {
    assert_eq!(
        mul_div(q128(), n(35) * q128(), n(8) * q128()),
        Ok(n(4375) * q128() / n(1000))
    );
}

#[test]
fn v3_mul_div_accurate_with_phantom_overflow_and_repeating_decimal() {
    assert_eq!(
        mul_div(q128(), n(1000) * q128(), n(3000) * q128()),
        Ok(q128() / n(3))
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_if_denominator_is_0() {
    assert_eq!(
        mul_div_rounding_up(q128(), n(5), U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_if_denominator_is_0_and_numerator_overflows() {
    assert_eq!(
        mul_div_rounding_up(q128(), q128(), U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_if_output_overflows_uint256() {
    assert_eq!(
        mul_div_rounding_up(q128(), q128(), U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_on_overflow_with_all_max_inputs() {
    assert_eq!(
        mul_div_rounding_up(U256::MAX, U256::MAX, U256::MAX - U256::ONE),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_if_mul_div_overflows_256_bits_after_rounding_up() {
    assert_eq!(
        mul_div_rounding_up(
            u256("535006138814359"),
            u256("432862656469423142931042426214547535783388063929571229938474969"),
            n(2),
        ),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_rounding_up_reverts_if_mul_div_overflows_256_bits_after_rounding_up_case_2() {
    assert_eq!(
        mul_div_rounding_up(
            u256("115792089237316195423570985008687907853269984659341747863450311749907997002549"),
            u256("115792089237316195423570985008687907853269984659341747863450311749907997002550"),
            u256("115792089237316195423570985008687907853269984653042931687443039491902864365164"),
        ),
        Err(MathError::MulDivOverflow)
    );
}

#[test]
fn v3_mul_div_rounding_up_all_max_inputs() {
    assert_eq!(
        mul_div_rounding_up(U256::MAX, U256::MAX, U256::MAX),
        Ok(U256::MAX)
    );
}

#[test]
fn v3_mul_div_rounding_up_accurate_without_phantom_overflow() {
    assert_eq!(
        mul_div_rounding_up(q128(), n(50) * q128() / n(100), n(150) * q128() / n(100)),
        Ok(q128() / n(3) + U256::ONE)
    );
}

#[test]
fn v3_mul_div_rounding_up_accurate_with_phantom_overflow() {
    assert_eq!(
        mul_div_rounding_up(q128(), n(35) * q128(), n(8) * q128()),
        Ok(n(4375) * q128() / n(1000))
    );
}

#[test]
fn v3_mul_div_rounding_up_accurate_with_phantom_overflow_and_repeating_decimal() {
    assert_eq!(
        mul_div_rounding_up(q128(), n(1000) * q128(), n(3000) * q128()),
        Ok(q128() / n(3) + U256::ONE)
    );
}

// Our own edge cases.

#[test]
fn zero_operands_give_zero() {
    for d in [U256::ONE, n(7), U256::MAX] {
        assert_eq!(mul_div(U256::ZERO, U256::MAX, d), Ok(U256::ZERO));
        assert_eq!(mul_div(U256::MAX, U256::ZERO, d), Ok(U256::ZERO));
        assert_eq!(
            mul_div_rounding_up(U256::ZERO, U256::MAX, d),
            Ok(U256::ZERO)
        );
    }
}

#[test]
fn zero_denominator_is_an_error_for_any_numerator() {
    assert_eq!(
        mul_div(U256::ZERO, U256::ZERO, U256::ZERO),
        Err(MathError::MulDivByZero)
    );
    assert_eq!(
        mul_div_rounding_up(U256::ZERO, U256::ZERO, U256::ZERO),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn results_at_the_top_of_the_range() {
    // floor(MAX * (MAX - 1) / MAX) = MAX - 1, exact.
    assert_eq!(
        mul_div(U256::MAX, U256::MAX - U256::ONE, U256::MAX),
        Ok(U256::MAX - U256::ONE)
    );
    // MAX * 2 / 2 = MAX, exact, with a 257-bit product.
    assert_eq!(mul_div(U256::MAX, n(2), n(2)), Ok(U256::MAX));
    assert_eq!(mul_div_rounding_up(U256::MAX, n(2), n(2)), Ok(U256::MAX));
    // MAX * 3 / 2 does not fit.
    assert_eq!(
        mul_div(U256::MAX, n(3), n(2)),
        Err(MathError::MulDivOverflow)
    );
    // (MAX - 1) * MAX / (MAX - 1) rounds to exactly MAX; one more would not fit.
    assert_eq!(
        mul_div_rounding_up(U256::MAX - U256::ONE, U256::MAX, U256::MAX - U256::ONE),
        Ok(U256::MAX)
    );
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_fuzz_mul_div_reverts_with0_denominator(x in any_u256(), y in any_u256()) {
        prop_assert_eq!(mul_div(x, y, U256::ZERO), Err(MathError::MulDivByZero));
    }

    #[test]
    fn test_fuzz_mul_div(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero() && !y.is_zero());
        let x = bounded(x, U256::MAX / y);
        prop_assert_eq!(mul_div(x, y, d), Ok(x * y / d));
    }

    #[test]
    fn test_fuzz_mul_div_rounding_up_reverts_with0_denominator(x in any_u256(), y in any_u256()) {
        prop_assert_eq!(mul_div_rounding_up(x, y, U256::ZERO), Err(MathError::MulDivByZero));
    }

    #[test]
    fn test_fuzz_mul_div_rounding_up(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero() && !y.is_zero());
        let x = bounded(x, U256::MAX / y);
        let numerator = x * y;
        let expected = if x.mul_mod(y, d).is_zero() {
            numerator / d
        } else {
            numerator / d + U256::ONE
        };
        prop_assert_eq!(mul_div_rounding_up(x, y, d), Ok(expected));
    }

    #[test]
    fn test_invariant_mul_div_rounding(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero() && !result_overflows(x, y, d));
        let ceiled = mul_div_rounding_up(x, y, d).unwrap();
        let floored = mul_div(x, y, d).unwrap();
        if x.mul_mod(y, d).is_zero() {
            prop_assert_eq!(ceiled, floored);
        } else {
            prop_assert_eq!(ceiled - floored, U256::ONE);
        }
    }

    #[test]
    fn test_invariant_mul_div(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero() && !result_overflows(x, y, d));
        let z = mul_div(x, y, d).unwrap();
        if x.is_zero() || y.is_zero() {
            prop_assert_eq!(z, U256::ZERO);
        } else {
            let x2 = mul_div(z, d, y).unwrap();
            let y2 = mul_div(z, d, x).unwrap();
            prop_assert!(x2 <= x);
            prop_assert!(y2 <= y);
            prop_assert!(x - x2 < d);
            prop_assert!(y - y2 < d);
        }
    }

    #[test]
    fn test_invariant_mul_div_rounding_up(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero() && !result_overflows(x, y, d));
        let z = mul_div_rounding_up(x, y, d).unwrap();
        if x.is_zero() || y.is_zero() {
            prop_assert_eq!(z, U256::ZERO);
        } else {
            prop_assume!(!result_overflows(z, d, y) && !result_overflows(z, d, x));
            let x2 = mul_div(z, d, y).unwrap();
            let y2 = mul_div(z, d, x).unwrap();
            prop_assert!(x2 >= x);
            prop_assert!(y2 >= y);
            prop_assert!(x2 - x < d);
            prop_assert!(y2 - y < d);
        }
    }

    /// The v3 JS check, skipped there, run here against a 512-bit reference.
    #[test]
    fn v3_check_a_bunch_of_random_inputs_against_js_implementation(
        x in any_u256(),
        y in any_u256(),
        d in any_u256(),
    ) {
        if d.is_zero() {
            prop_assert_eq!(mul_div(x, y, d), Err(MathError::MulDivByZero));
            prop_assert_eq!(mul_div_rounding_up(x, y, d), Err(MathError::MulDivByZero));
        } else if x.is_zero() || y.is_zero() {
            prop_assert_eq!(mul_div(x, y, d), Ok(U256::ZERO));
            prop_assert_eq!(mul_div_rounding_up(x, y, d), Ok(U256::ZERO));
        } else {
            // A result past 256 bits is the only other error.
            prop_assert_eq!(
                mul_div(x, y, d),
                reference(x, y, d, false).ok_or(MathError::MulDivOverflow)
            );
            prop_assert_eq!(
                mul_div_rounding_up(x, y, d),
                reference(x, y, d, true).ok_or(MathError::MulDivOverflow)
            );
        }
    }

    /// Echidna `checkMulDivRounding`: inputs that revert there must error here.
    #[test]
    fn echidna_check_mul_div_rounding(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero());
        match (mul_div_rounding_up(x, y, d), mul_div(x, y, d)) {
            (Ok(ceiled), Ok(floored)) => {
                let expected = if x.mul_mod(y, d).is_zero() { U256::ZERO } else { U256::ONE };
                prop_assert_eq!(ceiled - floored, expected);
            }
            (ceiled, floored) => {
                prop_assert_eq!(ceiled.ok(), reference(x, y, d, true));
                prop_assert_eq!(floored.ok(), reference(x, y, d, false));
            }
        }
    }

    /// Echidna `checkMulDiv`.
    #[test]
    fn echidna_check_mul_div(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero());
        let Ok(z) = mul_div(x, y, d) else {
            prop_assert!(reference(x, y, d, false).is_none());
            return Ok(());
        };
        if x.is_zero() || y.is_zero() {
            prop_assert_eq!(z, U256::ZERO);
        } else {
            let x2 = mul_div(z, d, y).unwrap();
            let y2 = mul_div(z, d, x).unwrap();
            prop_assert!(x2 <= x && y2 <= y);
            prop_assert!(x - x2 < d && y - y2 < d);
        }
    }

    /// Echidna `checkMulDivRoundingUp`: there the recomputation reverts when it overflows.
    #[test]
    fn echidna_check_mul_div_rounding_up(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assume!(!d.is_zero());
        let Ok(z) = mul_div_rounding_up(x, y, d) else {
            prop_assert!(reference(x, y, d, true).is_none());
            return Ok(());
        };
        if x.is_zero() || y.is_zero() {
            prop_assert_eq!(z, U256::ZERO);
        } else if let (Ok(x2), Ok(y2)) = (mul_div(z, d, y), mul_div(z, d, x)) {
            prop_assert!(x2 >= x && y2 >= y);
            prop_assert!(x2 - x < d && y2 - y < d);
        }
    }

    /// Never panics, and agrees with the 512-bit reference everywhere.
    #[test]
    fn matches_the_reference_everywhere(x in any_u256(), y in any_u256(), d in any_u256()) {
        let expected_floor = if d.is_zero() { None } else { reference(x, y, d, false) };
        let expected_ceil = if d.is_zero() { None } else { reference(x, y, d, true) };
        prop_assert_eq!(mul_div(x, y, d).ok(), expected_floor);
        prop_assert_eq!(mul_div_rounding_up(x, y, d).ok(), expected_ceil);
    }

    /// Rounding up minus rounding down is 0 or 1.
    #[test]
    fn rounding_up_is_floor_or_floor_plus_one(x in any_u256(), y in any_u256(), d in any_u256()) {
        if let (Ok(floor), Ok(ceil)) = (mul_div(x, y, d), mul_div_rounding_up(x, y, d)) {
            prop_assert!(ceil == floor || ceil == floor + U256::ONE);
        }
    }

    /// Multiplication order does not matter.
    #[test]
    fn mul_div_is_symmetric(x in any_u256(), y in any_u256(), d in any_u256()) {
        prop_assert_eq!(mul_div(x, y, d), mul_div(y, x, d));
        prop_assert_eq!(mul_div_rounding_up(x, y, d), mul_div_rounding_up(y, x, d));
    }
}
