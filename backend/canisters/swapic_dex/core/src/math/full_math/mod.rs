//! Multiply then divide without losing high bits, after Uniswap v4 `FullMath` (MIT).
//!
//! The product `a * b` is kept in 512 bits, so the result is exact whenever it fits in 256 bits.

use alloy_primitives::{ruint::UintTryFrom, U256, U512};

use super::MathError;

/// `floor(a * b / denominator)`, exact even when `a * b` needs more than 256 bits.
///
/// Errors when `denominator` is zero or the result does not fit in 256 bits.
pub fn mul_div(a: U256, b: U256, denominator: U256) -> Result<U256, MathError> {
    divide(a, b, denominator).map(|(quotient, _)| quotient)
}

/// `ceil(a * b / denominator)`, exact even when `a * b` needs more than 256 bits.
///
/// Errors when `denominator` is zero or the rounded result does not fit in 256 bits.
pub fn mul_div_rounding_up(a: U256, b: U256, denominator: U256) -> Result<U256, MathError> {
    let (quotient, exact) = divide(a, b, denominator)?;
    if exact {
        return Ok(quotient);
    }
    quotient
        .checked_add(U256::ONE)
        .ok_or(MathError::MulDivOverflow)
}

/// The floor of `a * b / denominator` and whether the division left no remainder.
fn divide(a: U256, b: U256, denominator: U256) -> Result<(U256, bool), MathError> {
    if denominator.is_zero() {
        return Err(MathError::MulDivByZero);
    }
    let product: U512 = a.widening_mul(b);
    // A product below 2^256 divides in 256 bits: the same quotient and remainder as the
    // 512-bit division, for less work. `div_rem` divides by `denominator`, not zero here.
    if let Ok(product) = U256::uint_try_from(product) {
        let (quotient, remainder) = product.div_rem(denominator);
        return Ok((quotient, remainder.is_zero()));
    }
    let (quotient, remainder) = product.div_rem(U512::from(denominator));
    let quotient = U256::uint_try_from(quotient).map_err(|_| MathError::MulDivOverflow)?;
    Ok((quotient, remainder.is_zero()))
}

#[cfg(test)]
mod tests;
