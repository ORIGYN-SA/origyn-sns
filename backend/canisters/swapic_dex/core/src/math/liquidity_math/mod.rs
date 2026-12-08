//! Signed liquidity changes, after Uniswap v4 `LiquidityMath` (MIT).

use super::MathError;

/// `x + y` for a liquidity `x` and a signed change `y`, including `y == i128::MIN`.
///
/// Errors when the result is below zero or above `u128::MAX`.
pub fn add_delta(x: u128, y: i128) -> Result<u128, MathError> {
    x.checked_add_signed(y).ok_or(if y < 0 {
        MathError::LiquidityUnderflow
    } else {
        MathError::LiquidityOverflow
    })
}

#[cfg(test)]
mod tests;
