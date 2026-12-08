//! Prices and token amounts along a liquidity curve, after Uniswap v4 `SqrtPriceMath` (MIT).
//!
//! Prices are Q64.96 sqrt prices. Each function rounds the way Uniswap does, so a pool never
//! pays out more than it takes in.

use alloy_primitives::{I256, U160, U256};

use super::{
    constants::{Q96, RESOLUTION},
    full_math, safe_cast, unsafe_math, MathError,
};

/// Sqrt price after adding (`add`) or removing `amount` of token0, rounded up.
///
/// A zero amount returns the price unchanged. Errors when removing would take the price past
/// the token0 reserves (`PriceOverflow`), or when a division has nothing to divide by.
pub fn get_next_sqrt_price_from_amount0_rounding_up(
    sqrt_price_x96: U160,
    liquidity: u128,
    amount: U256,
    add: bool,
) -> Result<U160, MathError> {
    if amount.is_zero() {
        return Ok(sqrt_price_x96);
    }
    let price = U256::from(sqrt_price_x96);
    let numerator1 = shl_96(U256::from(liquidity))?;
    if add {
        price_after_adding_amount0(price, numerator1, amount)
    } else {
        price_after_removing_amount0(price, numerator1, amount)
    }
}

/// `ceil(L * P / (L + amount * P))` in Q96 terms, where `numerator1` is `L << 96`.
fn price_after_adding_amount0(
    price: U256,
    numerator1: U256,
    amount: U256,
) -> Result<U160, MathError> {
    let denominator = amount
        .checked_mul(price)
        .and_then(|product| numerator1.checked_add(product));
    if let Some(denominator) = denominator {
        // The result is at most `price`, so it fits in 160 bits.
        return safe_cast::to_u160(full_math::mul_div_rounding_up(
            numerator1,
            price,
            denominator,
        )?);
    }
    // When `amount * price` does not fit, use `ceil(L / (L / P + amount))`, which also rounds up.
    let denominator = numerator1
        .checked_div(price)
        .ok_or(MathError::DivisionByZero)?
        .checked_add(amount)
        .ok_or(MathError::Overflow)?;
    safe_cast::to_u160(unsafe_math::div_rounding_up(numerator1, denominator))
}

/// `ceil(L * P / (L - amount * P))` in Q96 terms, where `numerator1` is `L << 96`.
fn price_after_removing_amount0(
    price: U256,
    numerator1: U256,
    amount: U256,
) -> Result<U160, MathError> {
    // `amount * price` must fit and stay below `numerator1`: the pool cannot pay out all of its
    // token0 reserves.
    let denominator = amount
        .checked_mul(price)
        .and_then(|product| numerator1.checked_sub(product))
        .filter(|denominator| !denominator.is_zero())
        .ok_or(MathError::PriceOverflow)?;
    safe_cast::to_u160(full_math::mul_div_rounding_up(
        numerator1,
        price,
        denominator,
    )?)
}

/// Sqrt price after adding (`add`) or removing `amount` of token1, rounded down.
///
/// Errors when removing would take the price to zero or below (`NotEnoughLiquidity`), when
/// adding would push it past 160 bits, or when a division has nothing to divide by.
pub fn get_next_sqrt_price_from_amount1_rounding_down(
    sqrt_price_x96: U160,
    liquidity: u128,
    amount: U256,
    add: bool,
) -> Result<U160, MathError> {
    let price = U256::from(sqrt_price_x96);
    let liquidity = U256::from(liquidity);
    // Up to 160 bits, `amount << 96` fits and a plain division is cheaper than `mul_div`.
    let fits_shift = amount <= U256::from(U160::MAX);
    if add {
        let quotient = if fits_shift {
            shl_96(amount)?
                .checked_div(liquidity)
                .ok_or(MathError::DivisionByZero)?
        } else {
            full_math::mul_div(amount, Q96, liquidity)?
        };
        safe_cast::to_u160(price.checked_add(quotient).ok_or(MathError::Overflow)?)
    } else {
        let quotient = if fits_shift {
            unsafe_math::div_rounding_up(shl_96(amount)?, liquidity)
        } else {
            full_math::mul_div_rounding_up(amount, Q96, liquidity)?
        };
        let next = price
            .checked_sub(quotient)
            .filter(|next| !next.is_zero())
            .ok_or(MathError::NotEnoughLiquidity)?;
        safe_cast::to_u160(next)
    }
}

/// Sqrt price after a swap puts `amount_in` into the pool, rounded so it never passes the
/// price the exact amount would reach.
///
/// Errors with `InvalidPriceOrLiquidity` when the price or the liquidity is zero.
pub fn get_next_sqrt_price_from_input(
    sqrt_price_x96: U160,
    liquidity: u128,
    amount_in: U256,
    zero_for_one: bool,
) -> Result<U160, MathError> {
    check_price_and_liquidity(sqrt_price_x96, liquidity)?;
    if zero_for_one {
        get_next_sqrt_price_from_amount0_rounding_up(sqrt_price_x96, liquidity, amount_in, true)
    } else {
        get_next_sqrt_price_from_amount1_rounding_down(sqrt_price_x96, liquidity, amount_in, true)
    }
}

/// Sqrt price after a swap takes `amount_out` from the pool, rounded so it always passes the
/// price the exact amount would reach.
///
/// Errors with `InvalidPriceOrLiquidity` when the price or the liquidity is zero.
pub fn get_next_sqrt_price_from_output(
    sqrt_price_x96: U160,
    liquidity: u128,
    amount_out: U256,
    zero_for_one: bool,
) -> Result<U160, MathError> {
    check_price_and_liquidity(sqrt_price_x96, liquidity)?;
    if zero_for_one {
        get_next_sqrt_price_from_amount1_rounding_down(sqrt_price_x96, liquidity, amount_out, false)
    } else {
        get_next_sqrt_price_from_amount0_rounding_up(sqrt_price_x96, liquidity, amount_out, false)
    }
}

fn check_price_and_liquidity(sqrt_price_x96: U160, liquidity: u128) -> Result<(), MathError> {
    if sqrt_price_x96.is_zero() || liquidity == 0 {
        return Err(MathError::InvalidPriceOrLiquidity);
    }
    Ok(())
}

/// Token0 between two sqrt prices for `liquidity`:
/// `L * (sqrt(upper) - sqrt(lower)) / (sqrt(upper) * sqrt(lower))`, in either price order.
///
/// Errors with `InvalidPrice` when the lower price is zero.
pub fn get_amount0_delta(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: u128,
    round_up: bool,
) -> Result<U256, MathError> {
    let (lower, upper) = sorted(sqrt_price_a_x96, sqrt_price_b_x96);
    if lower.is_zero() {
        return Err(MathError::InvalidPrice);
    }
    let numerator1 = shl_96(U256::from(liquidity))?;
    let numerator2 = upper.checked_sub(lower).ok_or(MathError::Overflow)?;
    if round_up {
        let per_upper = full_math::mul_div_rounding_up(numerator1, numerator2, upper)?;
        Ok(unsafe_math::div_rounding_up(per_upper, lower))
    } else {
        full_math::mul_div(numerator1, numerator2, upper)?
            .checked_div(lower)
            .ok_or(MathError::DivisionByZero)
    }
}

/// `|a - b|`.
pub fn abs_diff(a: U160, b: U160) -> U256 {
    U256::from(a.abs_diff(b))
}

/// Token1 between two sqrt prices for `liquidity`: `L * |sqrt(b) - sqrt(a)|`, in either order.
///
/// The result is below 2^192, so the error never happens; it stays for uniform handling.
pub fn get_amount1_delta(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: u128,
    round_up: bool,
) -> Result<U256, MathError> {
    let numerator = abs_diff(sqrt_price_a_x96, sqrt_price_b_x96);
    let liquidity = U256::from(liquidity);
    if round_up {
        full_math::mul_div_rounding_up(liquidity, numerator, Q96)
    } else {
        full_math::mul_div(liquidity, numerator, Q96)
    }
}

/// Signed token0 amount for a liquidity change, with Uniswap v4's signs: removing liquidity
/// (`liquidity < 0`) gives a positive amount rounded down, adding gives a negative amount
/// rounded up.
pub fn get_amount0_delta_signed(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: i128,
) -> Result<I256, MathError> {
    let magnitude = liquidity.unsigned_abs();
    let removing = liquidity < 0;
    let amount = get_amount0_delta(sqrt_price_a_x96, sqrt_price_b_x96, magnitude, !removing)?;
    signed_amount(amount, removing)
}

/// Signed token1 amount for a liquidity change, with the signs of `get_amount0_delta_signed`.
pub fn get_amount1_delta_signed(
    sqrt_price_a_x96: U160,
    sqrt_price_b_x96: U160,
    liquidity: i128,
) -> Result<I256, MathError> {
    let magnitude = liquidity.unsigned_abs();
    let removing = liquidity < 0;
    let amount = get_amount1_delta(sqrt_price_a_x96, sqrt_price_b_x96, magnitude, !removing)?;
    signed_amount(amount, removing)
}

/// `amount` as a signed number: positive when liquidity is removed, negative when it is added.
fn signed_amount(amount: U256, removing: bool) -> Result<I256, MathError> {
    let amount = safe_cast::to_i256(amount)?;
    if removing {
        Ok(amount)
    } else {
        amount.checked_neg().ok_or(MathError::Overflow)
    }
}

/// The two prices as `U256`, lower first.
fn sorted(a: U160, b: U160) -> (U256, U256) {
    let (lower, upper) = if a > b { (b, a) } else { (a, b) };
    (U256::from(lower), U256::from(upper))
}

/// `x << 96` for values that fit after the shift (liquidity, or amounts up to 160 bits).
fn shl_96(x: U256) -> Result<U256, MathError> {
    x.checked_shl(RESOLUTION).ok_or(MathError::Overflow)
}

#[cfg(test)]
mod tests;
