//! Ports of v4 `BitMath.t.sol`, v3 `BitMath.spec.ts` and `BitMathEchidnaTest.sol`, plus our own
//! checks. The gas tests run the calls they measure and check v4's results, from the oracle;
//! gas itself does not apply.

use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_u256, config};

/// Bit-by-bit references, as in the v4 test file.
fn most_significant_bit_reference(mut x: U256) -> u8 {
    let mut i = 0;
    while {
        x >>= 1;
        !x.is_zero()
    } {
        i += 1;
    }
    i
}

fn least_significant_bit_reference(x: U256) -> u8 {
    let mut i = 0;
    while !x.bit(i) {
        i += 1;
    }
    i as u8
}

fn two_pow(exponent: u8) -> U256 {
    U256::ONE << usize::from(exponent)
}

#[test]
fn test_most_significant_bit_reverts_when_zero() {
    assert_eq!(
        most_significant_bit(U256::ZERO),
        Err(MathError::ZeroHasNoBits)
    );
}

#[test]
fn test_most_significant_bit_one() {
    assert_eq!(most_significant_bit(U256::ONE), Ok(0));
}

#[test]
fn test_most_significant_bit_two() {
    assert_eq!(most_significant_bit(U256::from(2)), Ok(1));
}

#[test]
fn test_most_significant_bit_powers_of_two() {
    for i in 0..255u8 {
        assert_eq!(most_significant_bit(two_pow(i)), Ok(i));
    }
}

#[test]
fn test_most_significant_bit_max_uint256() {
    assert_eq!(most_significant_bit(U256::MAX), Ok(255));
}

#[test]
fn test_least_significant_bit_reverts_when_zero() {
    assert_eq!(
        least_significant_bit(U256::ZERO),
        Err(MathError::ZeroHasNoBits)
    );
}

#[test]
fn test_least_significant_bit_one() {
    assert_eq!(least_significant_bit(U256::ONE), Ok(0));
}

#[test]
fn test_least_significant_bit_two() {
    assert_eq!(least_significant_bit(U256::from(2)), Ok(1));
}

#[test]
fn test_least_significant_bit_powers_of_two() {
    for i in 0..255u8 {
        assert_eq!(least_significant_bit(two_pow(i)), Ok(i));
    }
}

#[test]
fn test_least_significant_bit_max_uint256() {
    assert_eq!(least_significant_bit(U256::MAX), Ok(0));
}

// v3 BitMath.spec.ts

#[test]
fn v3_most_significant_bit_0() {
    assert_eq!(
        most_significant_bit(U256::ZERO),
        Err(MathError::ZeroHasNoBits)
    );
}

#[test]
fn v3_most_significant_bit_1() {
    assert_eq!(most_significant_bit(U256::ONE), Ok(0));
}

#[test]
fn v3_most_significant_bit_2() {
    assert_eq!(most_significant_bit(U256::from(2)), Ok(1));
}

#[test]
fn v3_most_significant_bit_all_powers_of_2() {
    let results: Vec<u8> = (0..255u8)
        .map(|i| most_significant_bit(two_pow(i)).unwrap())
        .collect();
    assert_eq!(results, (0..255u8).collect::<Vec<_>>());
}

#[test]
fn v3_most_significant_bit_uint256_minus_1() {
    assert_eq!(most_significant_bit(U256::MAX), Ok(255));
}

#[test]
fn v3_least_significant_bit_0() {
    assert_eq!(
        least_significant_bit(U256::ZERO),
        Err(MathError::ZeroHasNoBits)
    );
}

#[test]
fn v3_least_significant_bit_1() {
    assert_eq!(least_significant_bit(U256::ONE), Ok(0));
}

#[test]
fn v3_least_significant_bit_2() {
    assert_eq!(least_significant_bit(U256::from(2)), Ok(1));
}

#[test]
fn v3_least_significant_bit_all_powers_of_2() {
    let results: Vec<u8> = (0..255u8)
        .map(|i| least_significant_bit(two_pow(i)).unwrap())
        .collect();
    assert_eq!(results, (0..255u8).collect::<Vec<_>>());
}

#[test]
fn v3_least_significant_bit_uint256_minus_1() {
    assert_eq!(least_significant_bit(U256::MAX), Ok(0));
}

// Our own edge cases.

#[test]
fn both_bits_of_every_single_bit_number_are_its_index() {
    for i in 0..=255u8 {
        assert_eq!(most_significant_bit(two_pow(i)), Ok(i));
        assert_eq!(least_significant_bit(two_pow(i)), Ok(i));
    }
}

#[test]
fn edge_values() {
    assert_eq!(most_significant_bit(U256::MAX - U256::ONE), Ok(255));
    assert_eq!(least_significant_bit(U256::MAX - U256::ONE), Ok(1));
    assert_eq!(most_significant_bit(U256::from(3568)), Ok(11));
    assert_eq!(least_significant_bit(U256::from(3568)), Ok(4));
    assert_eq!(most_significant_bit(U256::from(u128::MAX)), Ok(127));
    assert_eq!(least_significant_bit(U256::from(u128::MAX)), Ok(0));
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_fuzz_most_significant_bit(x in any_u256()) {
        prop_assume!(!x.is_zero());
        prop_assert_eq!(most_significant_bit(x), Ok(most_significant_bit_reference(x)));
    }

    #[test]
    fn test_invariant_most_significant_bit(x in any_u256()) {
        prop_assume!(!x.is_zero());
        let msb = most_significant_bit(x).unwrap();
        prop_assert!(x >= two_pow(msb));
        prop_assert!(msb == 255 || x < two_pow(msb + 1));
    }

    #[test]
    fn test_fuzz_least_significant_bit(x in any_u256()) {
        prop_assume!(!x.is_zero());
        prop_assert_eq!(least_significant_bit(x), Ok(least_significant_bit_reference(x)));
    }

    #[test]
    fn test_invariant_least_significant_bit(x in any_u256()) {
        prop_assume!(!x.is_zero());
        let lsb = least_significant_bit(x).unwrap();
        prop_assert!(!(x & two_pow(lsb)).is_zero());
        prop_assert!((x & (two_pow(lsb) - U256::ONE)).is_zero());
    }

    /// Echidna `mostSignificantBitInvariant`: zero reverts there and errors here.
    #[test]
    fn echidna_most_significant_bit_invariant(input in any_u256()) {
        match most_significant_bit(input) {
            Ok(msb) => {
                prop_assert!(input >= two_pow(msb));
                prop_assert!(msb == 255 || input < two_pow(msb + 1));
            }
            Err(error) => {
                prop_assert!(input.is_zero());
                prop_assert_eq!(error, MathError::ZeroHasNoBits);
            }
        }
    }

    /// Echidna `leastSignificantBitInvariant`: zero reverts there and errors here.
    #[test]
    fn echidna_least_significant_bit_invariant(input in any_u256()) {
        match least_significant_bit(input) {
            Ok(lsb) => {
                prop_assert!(!(input & two_pow(lsb)).is_zero());
                prop_assert!((input & (two_pow(lsb) - U256::ONE)).is_zero());
            }
            Err(error) => {
                prop_assert!(input.is_zero());
                prop_assert_eq!(error, MathError::ZeroHasNoBits);
            }
        }
    }

    #[test]
    fn least_significant_bit_is_at_most_most_significant_bit(x in any_u256()) {
        prop_assume!(!x.is_zero());
        prop_assert!(least_significant_bit(x).unwrap() <= most_significant_bit(x).unwrap());
    }
}

// Gas tests: v4 `test_mostSignificantBit_gas` and `test_leastSignificantBit_gas`, and v3's
// "gas cost of smaller number", "of max uint128" and "of max uint256" with their snapshot
// entries, which measure the same three calls.

#[test]
fn test_most_significant_bit_gas() {
    assert_eq!(most_significant_bit(U256::from(3568)), Ok(11));
    assert_eq!(most_significant_bit(U256::from(u128::MAX)), Ok(127));
    assert_eq!(most_significant_bit(U256::MAX), Ok(255));
}

#[test]
fn test_least_significant_bit_gas() {
    assert_eq!(least_significant_bit(U256::from(3568)), Ok(4));
    assert_eq!(least_significant_bit(U256::from(u128::MAX)), Ok(0));
    assert_eq!(least_significant_bit(U256::MAX), Ok(0));
}
