//! Division helpers with EVM semantics, after Uniswap v4 `UnsafeMath` (MIT).
//!
//! On the EVM a division by zero gives zero instead of reverting. These helpers keep that rule,
//! so they never fail. Callers must make sure a zero divisor cannot reach them, or that zero is
//! the result they want.

use alloy_primitives::U256;

/// `ceil(x / y)`, and zero when `y` is zero (EVM division by zero gives zero).
pub fn div_rounding_up(x: U256, y: U256) -> U256 {
    if y.is_zero() {
        return U256::ZERO;
    }
    // `div_ceil` divides by `y`, which is not zero here.
    x.div_ceil(y)
}

/// `(a * b) / denominator` where the product wraps at 2^256, and zero when `denominator` is
/// zero. Uniswap wraps the product on purpose: callers only pass values whose product fits.
pub fn simple_mul_div(a: U256, b: U256, denominator: U256) -> U256 {
    a.wrapping_mul(b)
        .checked_div(denominator)
        .unwrap_or(U256::ZERO)
}

#[cfg(test)]
mod tests;
