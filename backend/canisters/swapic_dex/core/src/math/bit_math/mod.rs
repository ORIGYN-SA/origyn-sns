//! Index of the highest and lowest set bit, after Uniswap v4 `BitMath` (MIT).

use alloy_primitives::U256;

use super::MathError;

/// Index of the most significant set bit: `2^msb <= x < 2^(msb + 1)`.
///
/// Errors for zero, which has no set bit.
pub fn most_significant_bit(x: U256) -> Result<u8, MathError> {
    let index = x.bit_len().checked_sub(1).ok_or(MathError::ZeroHasNoBits)?;
    // A non-zero 256-bit number has its top bit at index 0 to 255, so the index fits in a u8.
    u8::try_from(index).map_err(|_| MathError::ZeroHasNoBits)
}

/// Index of the least significant set bit: `x & 2^lsb != 0` and `x & (2^lsb - 1) == 0`.
///
/// Errors for zero, which has no set bit.
pub fn least_significant_bit(x: U256) -> Result<u8, MathError> {
    if x.is_zero() {
        return Err(MathError::ZeroHasNoBits);
    }
    // A non-zero 256-bit number has at most 255 trailing zeros, so the count fits in a u8.
    u8::try_from(x.trailing_zeros()).map_err(|_| MathError::ZeroHasNoBits)
}

#[cfg(test)]
mod tests;
