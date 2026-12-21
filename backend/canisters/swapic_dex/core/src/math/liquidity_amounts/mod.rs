//! Liquidity for token amounts and token amounts for liquidity, a Rust rewrite of the formulas in
//! Uniswap v3-periphery `LiquidityAmounts`.
//!
//! Prices are Q64.96 sqrt prices; each range bound may be given in either order. Every result
//! rounds down.

use alloy_primitives::{U160, U256};

use super::{
    constants::{Q96, RESOLUTION},
    full_math, MathError,
};

/// Liquidity that `amount0` of token0 buys over the range:
/// `amount0 * sqrt(a) * sqrt(b) / (sqrt(b) - sqrt(a))`.
///
/// Errors when the range is empty or the liquidity does not fit in `u128`.
pub fn get_liquidity_for_amount0(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    amount0: U256,
) -> Result<u128, MathError> {
    let (lower, upper) = sorted(sqrt_price_a_x96, sqrt_price_b_x96);
    let intermediate = full_math::mul_div(lower, upper, Q96)?;
    let width = upper.checked_sub(lower).ok_or(MathError::Overflow)?;
    to_liquidity(full_math::mul_div(amount0, intermediate, width)?)
}

/// Liquidity that `amount1` of token1 buys over the range: `amount1 / (sqrt(b) - sqrt(a))`.
///
/// Errors when the range is empty or the liquidity does not fit in `u128`.
pub fn get_liquidity_for_amount1(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    amount1: U256,
) -> Result<u128, MathError> {
    let (lower, upper) = sorted(sqrt_price_a_x96, sqrt_price_b_x96);
    let width = upper.checked_sub(lower).ok_or(MathError::Overflow)?;
    to_liquidity(full_math::mul_div(amount1, Q96, width)?)
}

/// The most liquidity both amounts can buy at the current price `sqrt_price_x96`.
///
/// Below the range only token0 counts, above it only token1, inside it the smaller of the two.
pub fn get_liquidity_for_amounts(
    sqrt_price_x96: U160,
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    amount0: U256,
    amount1: U256,
) -> Result<u128, MathError> {
    let (lower, upper) = sorted_u160(sqrt_price_a_x96, sqrt_price_b_x96);
    if sqrt_price_x96 <= lower {
        get_liquidity_for_amount0(lower, upper, amount0)
    } else if sqrt_price_x96 < upper {
        let liquidity0 = get_liquidity_for_amount0(sqrt_price_x96, upper, amount0)?;
        let liquidity1 = get_liquidity_for_amount1(lower, sqrt_price_x96, amount1)?;
        Ok(liquidity0.min(liquidity1))
    } else {
        get_liquidity_for_amount1(lower, upper, amount1)
    }
}

/// Token0 held by `liquidity` over the range:
/// `L * (sqrt(b) - sqrt(a)) / (sqrt(b) * sqrt(a))`, rounded down.
///
/// Errors when a range bound is zero.
pub fn get_amount0_for_liquidity(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: u128,
) -> Result<U256, MathError> {
    let (lower, upper) = sorted(sqrt_price_a_x96, sqrt_price_b_x96);
    let numerator = U256::from(liquidity)
        .checked_shl(RESOLUTION)
        .ok_or(MathError::Overflow)?;
    let width = upper.checked_sub(lower).ok_or(MathError::Overflow)?;
    full_math::mul_div(numerator, width, upper)?
        .checked_div(lower)
        .ok_or(MathError::DivisionByZero)
}

/// Token1 held by `liquidity` over the range: `L * (sqrt(b) - sqrt(a))`, rounded down.
///
/// The result is below 2^192, so the error never happens; it stays for uniform handling.
pub fn get_amount1_for_liquidity(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: u128,
) -> Result<U256, MathError> {
    let (lower, upper) = sorted(sqrt_price_a_x96, sqrt_price_b_x96);
    let width = upper.checked_sub(lower).ok_or(MathError::Overflow)?;
    full_math::mul_div(U256::from(liquidity), width, Q96)
}

/// Token0 and token1 held by `liquidity` at the current price `sqrt_price_x96`.
pub fn get_amounts_for_liquidity(
    sqrt_price_x96: U160,
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: u128,
) -> Result<(U256, U256), MathError> {
    let (lower, upper) = sorted_u160(sqrt_price_a_x96, sqrt_price_b_x96);
    if sqrt_price_x96 <= lower {
        Ok((
            get_amount0_for_liquidity(lower, upper, liquidity)?,
            U256::ZERO,
        ))
    } else if sqrt_price_x96 < upper {
        Ok((
            get_amount0_for_liquidity(sqrt_price_x96, upper, liquidity)?,
            get_amount1_for_liquidity(lower, sqrt_price_x96, liquidity)?,
        ))
    } else {
        Ok((
            U256::ZERO,
            get_amount1_for_liquidity(lower, upper, liquidity)?,
        ))
    }
}

/// The liquidity as `u128`; errors with `LiquidityTooLarge` when it does not fit.
fn to_liquidity(liquidity: U256) -> Result<u128, MathError> {
    u128::try_from(liquidity).map_err(|_| MathError::LiquidityTooLarge)
}

fn sorted_u160(a: U160, b: U160) -> (U160, U160) {
    if a > b {
        (b, a)
    } else {
        (a, b)
    }
}

fn sorted(a: U160, b: U160) -> (U256, U256) {
    let (lower, upper) = sorted_u160(a, b);
    (U256::from(lower), U256::from(upper))
}

#[cfg(test)]
mod tests;
