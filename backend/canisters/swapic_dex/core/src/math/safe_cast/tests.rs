//! Ports of v4 `SafeCast.t.sol`, plus our own checks.

use alloy_primitives::{I256, U160, U256};
use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_i128, any_u256, config};

/// Any `I256`, built from a random `U256` of a random length and a sign.
fn any_i256() -> impl Strategy<Value = I256> {
    (any_u256(), any::<bool>()).prop_map(|(x, negative)| {
        let x = I256::from_raw(x);
        if negative {
            x.wrapping_neg()
        } else {
            x
        }
    })
}

fn i128_bounds() -> (I256, I256) {
    (
        I256::try_from(i128::MIN).unwrap(),
        I256::try_from(i128::MAX).unwrap(),
    )
}

#[test]
fn test_to_uint160() {
    assert_eq!(to_u160(U256::ZERO), Ok(U160::ZERO));
    assert_eq!(to_u160(U256::from(U160::MAX)), Ok(U160::MAX));
    assert_eq!(
        to_u160(U256::from(U160::MAX) + U256::ONE),
        Err(MathError::CastOverflow)
    );
}

#[test]
fn test_to_uint128_from_uint256() {
    assert_eq!(to_u128(U256::ZERO), Ok(0));
    assert_eq!(to_u128(U256::from(u128::MAX)), Ok(u128::MAX));
    assert_eq!(
        to_u128(U256::from(u128::MAX) + U256::ONE),
        Err(MathError::CastOverflow)
    );
}

#[test]
fn test_to_int128_from_int256() {
    let (min, max) = i128_bounds();
    assert_eq!(to_i128(I256::ZERO), Ok(0));
    assert_eq!(to_i128(max), Ok(i128::MAX));
    assert_eq!(to_i128(min), Ok(i128::MIN));
    assert_eq!(to_i128(max + I256::ONE), Err(MathError::CastOverflow));
    assert_eq!(to_i128(min - I256::ONE), Err(MathError::CastOverflow));
}

#[test]
fn test_to_int256() {
    assert_eq!(to_i256(U256::ZERO), Ok(I256::ZERO));
    assert_eq!(to_i256(I256::MAX.into_raw()), Ok(I256::MAX));
    assert_eq!(
        to_i256(I256::MAX.into_raw() + U256::ONE),
        Err(MathError::CastOverflow)
    );
}

#[test]
fn test_to_int128_from_uint256() {
    assert_eq!(to_i128_from_u256(U256::ZERO), Ok(0));
    assert_eq!(
        to_i128_from_u256(U256::from(i128::MAX as u128)),
        Ok(i128::MAX)
    );
    assert_eq!(
        to_i128_from_u256(U256::from(i128::MAX as u128) + U256::ONE),
        Err(MathError::CastOverflow)
    );
}

#[test]
fn edge_values() {
    assert_eq!(to_u160(U256::MAX), Err(MathError::CastOverflow));
    assert_eq!(to_u128(U256::MAX), Err(MathError::CastOverflow));
    assert_eq!(to_u128_from_i128(0), Ok(0));
    assert_eq!(to_u128_from_i128(i128::MAX), Ok(i128::MAX as u128));
    assert_eq!(to_u128_from_i128(-1), Err(MathError::CastOverflow));
    assert_eq!(to_u128_from_i128(i128::MIN), Err(MathError::CastOverflow));
    assert_eq!(to_i128(I256::MINUS_ONE), Ok(-1));
    assert_eq!(to_i128(I256::MIN), Err(MathError::CastOverflow));
    assert_eq!(to_i128(I256::MAX), Err(MathError::CastOverflow));
    assert_eq!(to_i256(U256::MAX), Err(MathError::CastOverflow));
    assert_eq!(to_i128_from_u256(U256::MAX), Err(MathError::CastOverflow));
    assert_eq!(
        to_i128_from_u256(U256::from(u128::MAX)),
        Err(MathError::CastOverflow)
    );
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_fuzz_to_uint160(x in any_u256()) {
        if x <= U256::from(U160::MAX) {
            prop_assert_eq!(U256::from(to_u160(x).unwrap()), x);
        } else {
            prop_assert_eq!(to_u160(x), Err(MathError::CastOverflow));
        }
    }

    #[test]
    fn test_fuzz_to_uint128_from_uint256(x in any_u256()) {
        if x <= U256::from(u128::MAX) {
            prop_assert_eq!(U256::from(to_u128(x).unwrap()), x);
        } else {
            prop_assert_eq!(to_u128(x), Err(MathError::CastOverflow));
        }
    }

    #[test]
    fn test_fuzz_to_uint128_from_int128(x in any_i128()) {
        if x < 0 {
            prop_assert_eq!(to_u128_from_i128(x), Err(MathError::CastOverflow));
        } else {
            prop_assert_eq!(to_u128_from_i128(x), Ok(x as u128));
        }
    }

    #[test]
    fn test_fuzz_to_int128_from_int256(x in any_i256()) {
        let (min, max) = i128_bounds();
        if x <= max && x >= min {
            prop_assert_eq!(I256::try_from(to_i128(x).unwrap()).unwrap(), x);
        } else {
            prop_assert_eq!(to_i128(x), Err(MathError::CastOverflow));
        }
    }

    #[test]
    fn test_fuzz_to_int256(x in any_u256()) {
        if x <= I256::MAX.into_raw() {
            prop_assert_eq!(to_i256(x).unwrap().into_raw(), x);
        } else {
            prop_assert_eq!(to_i256(x), Err(MathError::CastOverflow));
        }
    }

    #[test]
    fn test_fuzz_to_int128_from_uint256(x in any_u256()) {
        if x <= U256::from(i128::MAX as u128) {
            prop_assert_eq!(U256::from(to_i128_from_u256(x).unwrap() as u128), x);
        } else {
            prop_assert_eq!(to_i128_from_u256(x), Err(MathError::CastOverflow));
        }
    }
}
