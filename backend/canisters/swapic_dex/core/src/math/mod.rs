//! Uniswap math: v4 MIT libraries and v3-periphery LiquidityAmounts, rewritten in Rust.
//!
//! Each function keeps the Uniswap result bit for bit: same values, same rounding, and an error
//! wherever the Solidity code reverts. Sqrt prices are `U160` (Solidity `uint160`), liquidity is
//! `u128`, ticks are `i32` checked against the tick range, and wide values are `U256`.
//!
//! Arithmetic that Solidity checks is checked here and returns an error. Arithmetic that Uniswap
//! leaves unchecked because it cannot overflow is still checked here, so a wrong proof shows up as
//! an error instead of a wrong number. Wrapping is used only where Uniswap wraps on purpose, and
//! each place says so. One exception, for speed: the products of the sqrt price at a tick, whose
//! bound a test checks.

use alloy_primitives::{ruint::Uint, U160};

pub mod bit_math;
pub mod constants;
pub mod full_math;
pub mod liquidity_amounts;
pub mod liquidity_math;
pub mod safe_cast;
pub mod sqrt_price_math;
pub mod swap_math;
pub mod tick_math;
pub mod unsafe_math;

#[cfg(test)]
pub(crate) mod tests;

/// Why a math function refused its input.
///
/// Each variant names the Uniswap revert it stands for, so tests can compare our errors with the
/// reverts of the Solidity code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathError {
    /// `FullMath`: the denominator is zero. Uniswap reverts without data.
    MulDivByZero,
    /// `FullMath`: the result does not fit in 256 bits. Uniswap reverts without data.
    MulDivOverflow,
    /// `BitMath`: zero has no set bit. Uniswap reverts without data.
    ZeroHasNoBits,
    /// `SafeCast`: the value does not fit the target type (`SafeCastOverflow`).
    CastOverflow,
    /// `LiquidityMath.addDelta`: the sum is above `u128::MAX` (`SafeCastOverflow`, v3 `LA`).
    LiquidityOverflow,
    /// `LiquidityMath.addDelta`: the sum is below zero (`SafeCastOverflow`, v3 `LS`).
    LiquidityUnderflow,
    /// `LiquidityAmounts`: the liquidity for the amounts does not fit in `u128`.
    /// v3-periphery reverts without data.
    LiquidityTooLarge,
    /// A checked addition or multiplication overflowed (Solidity panic 0x11).
    Overflow,
    /// A checked division by zero (Solidity panic 0x12).
    DivisionByZero,
    /// `TickMath.InvalidTick`: the tick is outside `[MIN_TICK, MAX_TICK]`.
    InvalidTick(i32),
    /// `TickMath.InvalidSqrtPrice`: the price is outside `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`.
    InvalidSqrtPrice(U160),
    /// `SqrtPriceMath.InvalidPriceOrLiquidity`: the price or the liquidity is zero.
    InvalidPriceOrLiquidity,
    /// `SqrtPriceMath.InvalidPrice`: the lower price is zero.
    InvalidPrice,
    /// `SqrtPriceMath.NotEnoughLiquidity`: the output would take the price to zero or below.
    NotEnoughLiquidity,
    /// `SqrtPriceMath.PriceOverflow`: the output is at least the token0 reserves.
    PriceOverflow,
    /// `SwapMath`: the fee is above `MAX_SWAP_FEE`. Uniswap never accepts such a fee.
    FeeTooLarge(u32),
}

/// `x >> bits`. A right shift only drops low bits, so it cannot overflow; ruint names it
/// `wrapping_shr`.
pub(crate) fn shr<const BITS: usize, const LIMBS: usize>(
    x: Uint<BITS, LIMBS>,
    bits: usize,
) -> Uint<BITS, LIMBS> {
    x.wrapping_shr(bits)
}
