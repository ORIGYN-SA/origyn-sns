//! Ticks and sqrt prices, after Uniswap v4 `TickMath` (MIT).
//!
//! A tick `t` stands for the price `1.0001^t`. Sqrt prices are Q64.96 numbers:
//! `sqrt(1.0001^t) * 2^96`, rounded as Uniswap rounds them.

use alloy_primitives::{uint, I256, U160, U256};

use super::{bit_math, constants::Q128, safe_cast, shr, MathError};

/// Lowest tick: `get_sqrt_price_at_tick` works on `[MIN_TICK, MAX_TICK]`.
pub const MIN_TICK: i32 = -887_272;
/// Highest tick.
pub const MAX_TICK: i32 = 887_272;

/// Smallest tick spacing a pool may use.
pub const MIN_TICK_SPACING: i32 = 1;
/// Largest tick spacing a pool may use (`i16::MAX`).
pub const MAX_TICK_SPACING: i32 = 32_767;

/// Sqrt price at `MIN_TICK`: the lowest price a pool can reach.
pub const MIN_SQRT_PRICE: U160 = uint!(4295128739_U160);
/// Sqrt price at `MAX_TICK`: the highest price a pool can reach.
pub const MAX_SQRT_PRICE: U160 = uint!(1461446703485210103287273052203988822378723970342_U160);
/// `MAX_SQRT_PRICE - MIN_SQRT_PRICE - 1`.
pub const MAX_SQRT_PRICE_MINUS_MIN_SQRT_PRICE_MINUS_ONE: U160 =
    uint!(1461446703485210103287273052203988822374428841602_U160);

/// Bit masks of the absolute tick and the Q128 factor `1 / sqrt(1.0001)^mask` each one applies.
pub(super) const TICK_FACTORS: [(u32, U256); 20] = [
    (0x1, uint!(0xfffcb933bd6fad37aa2d162d1a594001_U256)),
    (0x2, uint!(0xfff97272373d413259a46990580e213a_U256)),
    (0x4, uint!(0xfff2e50f5f656932ef12357cf3c7fdcc_U256)),
    (0x8, uint!(0xffe5caca7e10e4e61c3624eaa0941cd0_U256)),
    (0x10, uint!(0xffcb9843d60f6159c9db58835c926644_U256)),
    (0x20, uint!(0xff973b41fa98c081472e6896dfb254c0_U256)),
    (0x40, uint!(0xff2ea16466c96a3843ec78b326b52861_U256)),
    (0x80, uint!(0xfe5dee046a99a2a811c461f1969c3053_U256)),
    (0x100, uint!(0xfcbe86c7900a88aedcffc83b479aa3a4_U256)),
    (0x200, uint!(0xf987a7253ac413176f2b074cf7815e54_U256)),
    (0x400, uint!(0xf3392b0822b70005940c7a398e4b70f3_U256)),
    (0x800, uint!(0xe7159475a2c29b7443b29c7fa6e889d9_U256)),
    (0x1000, uint!(0xd097f3bdfd2022b8845ad8f792aa5825_U256)),
    (0x2000, uint!(0xa9f746462d870fdf8a65dc1f90e061e5_U256)),
    (0x4000, uint!(0x70d869a156d2a1b890bb3df62baf32f7_U256)),
    (0x8000, uint!(0x31be135f97d08fd981231505542fcfa6_U256)),
    (0x10000, uint!(0x9aa508b5b7a84e1c677de54f3e99bc9_U256)),
    (0x20000, uint!(0x5d6af8dedb81196699c329225ee604_U256)),
    (0x40000, uint!(0x2216e584f5fa1ea926041bedfe98_U256)),
    (0x80000, uint!(0x48a170391f7dc42444e8fa2_U256)),
];

/// `2^32 - 1`: added before the final shift so the Q128 price rounds up to Q96.
const ROUND_UP_32: U256 = uint!(0xffffffff_U256);

/// 128 and 2^64 as signed numbers, for the Q64.64 base 2 logarithm.
const SIGNED_128: I256 = I256::from_raw(uint!(128_U256));
const SIGNED_Q64: I256 = I256::from_raw(uint!(0x10000000000000000_U256));
/// `log2` to `log_sqrt(1.0001)` factor, Q22.128.
const LOG_SQRT_10001: I256 = I256::from_raw(uint!(255738958999603826347141_U256));
/// Error bounds of the logarithm, Q128: the true tick lies between the two results.
const TICK_LOW_ERROR: I256 = I256::from_raw(uint!(3402992956809132418596140100660247210_U256));
const TICK_HIGH_ERROR: I256 = I256::from_raw(uint!(291339464771989622907027621153398088495_U256));

/// Highest tick that is a multiple of `tick_spacing`, as v4 computes it: `(MAX_TICK / s) * s`
/// with division toward zero.
///
/// Errors for a zero spacing, like Solidity's division by zero.
pub fn max_usable_tick(tick_spacing: i32) -> Result<i32, MathError> {
    usable_tick(MAX_TICK, tick_spacing)
}

/// Lowest tick that is a multiple of `tick_spacing`: `(MIN_TICK / s) * s`, dividing toward zero.
///
/// Errors for a zero spacing, like Solidity's division by zero.
pub fn min_usable_tick(tick_spacing: i32) -> Result<i32, MathError> {
    usable_tick(MIN_TICK, tick_spacing)
}

fn usable_tick(bound: i32, tick_spacing: i32) -> Result<i32, MathError> {
    let steps = bound
        .checked_div(tick_spacing)
        .ok_or(MathError::DivisionByZero)?;
    steps.checked_mul(tick_spacing).ok_or(MathError::Overflow)
}

/// `sqrt(1.0001^tick) * 2^96`, rounded up to the next Q96 value from a Q128 result.
///
/// Errors with `InvalidTick` when `tick` is outside `[MIN_TICK, MAX_TICK]`.
pub fn get_sqrt_price_at_tick(tick: i32) -> Result<U160, MathError> {
    let abs_tick = tick.unsigned_abs();
    if abs_tick > MAX_TICK.unsigned_abs() {
        return Err(MathError::InvalidTick(tick));
    }
    // Starting from one in Q128, each set bit of |tick| multiplies by its factor. The price is
    // at most 2^128 (one, then a factor below 2^128 times a price at most 2^128, shifted down
    // 128 bits) and every factor is below 2^128, so each product is below 2^256 and the
    // multiplication never wraps: Uniswap multiplies unchecked here for the same reason.
    // `tests.rs` checks the bound on every factor and the result against checked products.
    let mut price = Q128;
    for (mask, factor) in TICK_FACTORS {
        if abs_tick & mask != 0 {
            price = shr(price.wrapping_mul(factor), 128);
        }
    }
    // The factors give 1 / sqrt(1.0001^|tick|); a positive tick needs the inverse.
    if tick > 0 {
        price = U256::MAX
            .checked_div(price)
            .ok_or(MathError::DivisionByZero)?;
    }
    let rounded = price.checked_add(ROUND_UP_32).ok_or(MathError::Overflow)?;
    safe_cast::to_u160(shr(rounded, 32))
}

/// The greatest tick whose sqrt price is at or below `sqrt_price_x96`.
///
/// Errors with `InvalidSqrtPrice` when the price is outside `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`.
pub fn get_tick_at_sqrt_price(sqrt_price_x96: U160) -> Result<i32, MathError> {
    if sqrt_price_x96 < MIN_SQRT_PRICE || sqrt_price_x96 >= MAX_SQRT_PRICE {
        return Err(MathError::InvalidSqrtPrice(sqrt_price_x96));
    }
    // The price as a Q128.128 number, below 2^192.
    let price = U256::from(sqrt_price_x96)
        .checked_shl(32)
        .ok_or(MathError::Overflow)?;
    let msb = bit_math::most_significant_bit(price)?;
    // Move the top bit to bit 127: shift it to bit 255 (`!msb` is `255 - msb`), then down 128.
    let normalized = shr(
        price
            .checked_shl(usize::from(!msb))
            .ok_or(MathError::Overflow)?,
        128,
    );
    let integer = I256::from_raw(U256::from(msb))
        .checked_sub(SIGNED_128)
        .ok_or(MathError::Overflow)?;
    let fraction = log2_fraction(normalized).ok_or(MathError::Overflow)?;
    let log_2 = integer
        .checked_mul(SIGNED_Q64)
        .and_then(|log| log.checked_add(I256::from_raw(fraction)))
        .ok_or(MathError::Overflow)?;
    let log_sqrt_10001 = log_2
        .checked_mul(LOG_SQRT_10001)
        .ok_or(MathError::Overflow)?;
    let tick_low = q128_to_tick(log_sqrt_10001.checked_sub(TICK_LOW_ERROR))?;
    let tick_high = q128_to_tick(log_sqrt_10001.checked_add(TICK_HIGH_ERROR))?;
    if tick_low == tick_high || get_sqrt_price_at_tick(tick_high)? > sqrt_price_x96 {
        Ok(tick_low)
    } else {
        Ok(tick_high)
    }
}

/// Fraction bits 63 down to 50 of `log2(r / 2^127)` for `r` in `[2^127, 2^128)`, by repeated
/// squaring, as in Uniswap.
fn log2_fraction(mut r: U256) -> Option<U256> {
    let mut fraction = U256::ZERO;
    for bit in (50..64).rev() {
        // `r` is below 2^129, so `r * r` fits in 256 bits.
        r = shr(r.checked_mul(r)?, 127);
        if r.bit(128) {
            fraction.set_bit(bit, true);
            r = shr(r, 1);
        }
    }
    Some(fraction)
}

/// Floor of a Q128 logarithm as a tick.
fn q128_to_tick(log: Option<I256>) -> Result<i32, MathError> {
    let log = log.ok_or(MathError::Overflow)?;
    i32::try_from(log.asr(128)).map_err(|_| MathError::Overflow)
}

#[cfg(test)]
mod tests;
