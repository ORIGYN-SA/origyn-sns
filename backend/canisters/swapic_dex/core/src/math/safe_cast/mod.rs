//! Checked narrowing and sign casts, after Uniswap v4 `SafeCast` (MIT).
//!
//! Every function errors with `CastOverflow` when the value does not fit the target type.

use alloy_primitives::{ruint::UintTryFrom, I256, U160, U256};

use super::MathError;

/// `U256` to `U160`.
pub fn to_u160(x: U256) -> Result<U160, MathError> {
    U160::uint_try_from(x).map_err(|_| MathError::CastOverflow)
}

/// `U256` to `u128`.
pub fn to_u128(x: U256) -> Result<u128, MathError> {
    u128::try_from(x).map_err(|_| MathError::CastOverflow)
}

/// `i128` to `u128`; errors for negative values.
pub fn to_u128_from_i128(x: i128) -> Result<u128, MathError> {
    u128::try_from(x).map_err(|_| MathError::CastOverflow)
}

/// `I256` to `i128`.
pub fn to_i128(x: I256) -> Result<i128, MathError> {
    i128::try_from(x).map_err(|_| MathError::CastOverflow)
}

/// `U256` to `I256`; errors from 2^255 up.
pub fn to_i256(x: U256) -> Result<I256, MathError> {
    I256::try_from(x).map_err(|_| MathError::CastOverflow)
}

/// `U256` to `i128`; errors from 2^127 up.
pub fn to_i128_from_u256(x: U256) -> Result<i128, MathError> {
    i128::try_from(x).map_err(|_| MathError::CastOverflow)
}

#[cfg(test)]
mod tests;
