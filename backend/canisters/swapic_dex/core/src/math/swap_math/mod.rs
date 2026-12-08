//! One step of a swap inside a single tick range, after Uniswap v4 `SwapMath` (MIT).

use alloy_primitives::{U160, U256};

use super::{full_math, sqrt_price_math, MathError};

/// The largest fee: 1_000_000 pips is 100%.
pub const MAX_SWAP_FEE: u32 = 1_000_000;

/// What is left to swap. Uniswap v4 encodes this as a signed number (negative for exact
/// input); here the side is explicit and the amount is always the magnitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmountRemaining {
    /// Input still to spend, fees included.
    ExactIn(U256),
    /// Output still to receive.
    ExactOut(U256),
}

/// Result of one swap step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapStep {
    /// Sqrt price after the step: the target, or the price where the amount ran out.
    pub sqrt_price_next_x96: U160,
    /// Input taken by the curve, without the fee.
    pub amount_in: U256,
    /// Output paid by the curve.
    pub amount_out: U256,
    /// Fee taken on top of `amount_in`.
    pub fee_amount: U256,
}

/// The price a step may move to: the next tick's price, unless the limit comes first.
///
/// Zero for one moves the price down, so the target is the higher of the two prices; one for
/// zero moves it up, so the target is the lower one.
pub fn get_sqrt_price_target(
    zero_for_one: bool,
    sqrt_price_next_x96: U160,
    sqrt_price_limit_x96: U160,
) -> U160 {
    let limit_first = if zero_for_one {
        sqrt_price_next_x96 < sqrt_price_limit_x96
    } else {
        sqrt_price_next_x96 > sqrt_price_limit_x96
    };
    if limit_first {
        sqrt_price_limit_x96
    } else {
        sqrt_price_next_x96
    }
}

/// Swaps from the current price toward the target price within one tick range.
///
/// The direction comes from the prices: a target at or below the current price is zero for
/// one. The step stops at the target or where the remaining amount runs out, whichever comes
/// first. Errors with `FeeTooLarge` above `MAX_SWAP_FEE`; an exact output step with a fee of
/// exactly 100% fails in the fee division, as in Uniswap.
pub fn compute_swap_step(
    sqrt_price_current_x96: U160,
    sqrt_price_target_x96: U160,
    liquidity: u128,
    amount_remaining: AmountRemaining,
    fee_pips: u32,
) -> Result<SwapStep, MathError> {
    let fee = Fee::new(fee_pips)?;
    let curve = Curve {
        current: sqrt_price_current_x96,
        target: sqrt_price_target_x96,
        liquidity,
        zero_for_one: sqrt_price_current_x96 >= sqrt_price_target_x96,
    };
    match amount_remaining {
        AmountRemaining::ExactIn(amount) => exact_in_step(&curve, amount, &fee),
        AmountRemaining::ExactOut(amount) => exact_out_step(&curve, amount, &fee),
    }
}

/// The part of the curve one step works on.
struct Curve {
    current: U160,
    target: U160,
    liquidity: u128,
    zero_for_one: bool,
}

impl Curve {
    /// Input needed to move from the current price to `to`, rounded up.
    fn amount_in_to(&self, to: U160) -> Result<U256, MathError> {
        if self.zero_for_one {
            sqrt_price_math::get_amount0_delta(to, self.current, self.liquidity, true)
        } else {
            sqrt_price_math::get_amount1_delta(self.current, to, self.liquidity, true)
        }
    }

    /// Output paid when moving from the current price to `to`, rounded down.
    fn amount_out_to(&self, to: U160) -> Result<U256, MathError> {
        if self.zero_for_one {
            sqrt_price_math::get_amount1_delta(to, self.current, self.liquidity, false)
        } else {
            sqrt_price_math::get_amount0_delta(self.current, to, self.liquidity, false)
        }
    }
}

/// The fee in pips and `MAX_SWAP_FEE - fee`, both as `U256`.
struct Fee {
    pips: U256,
    complement: U256,
    is_max: bool,
}

impl Fee {
    /// Errors with `FeeTooLarge` above `MAX_SWAP_FEE`.
    fn new(fee_pips: u32) -> Result<Self, MathError> {
        let complement = MAX_SWAP_FEE
            .checked_sub(fee_pips)
            .ok_or(MathError::FeeTooLarge(fee_pips))?;
        Ok(Self {
            pips: U256::from(fee_pips),
            complement: U256::from(complement),
            is_max: complement == 0,
        })
    }

    /// `ceil(amount_in * fee / (MAX_SWAP_FEE - fee))`: the fee on top of a curve input.
    fn on_top_of(&self, amount_in: U256) -> Result<U256, MathError> {
        full_math::mul_div_rounding_up(amount_in, self.pips, self.complement)
    }
}

fn exact_in_step(curve: &Curve, amount: U256, fee: &Fee) -> Result<SwapStep, MathError> {
    let max_fee = U256::from(MAX_SWAP_FEE);
    let amount_less_fee = full_math::mul_div(amount, fee.complement, max_fee)?;
    let amount_in_to_target = curve.amount_in_to(curve.target)?;
    let (next, amount_in, fee_amount) = if amount_less_fee >= amount_in_to_target {
        // The target caps the input. With a 100% fee `amount_less_fee` is zero, so the input
        // and the fee are zero too.
        let fee_amount = if fee.is_max {
            amount_in_to_target
        } else {
            fee.on_top_of(amount_in_to_target)?
        };
        (curve.target, amount_in_to_target, fee_amount)
    } else {
        // The amount runs out before the target; whatever is not input is fee.
        let next = sqrt_price_math::get_next_sqrt_price_from_input(
            curve.current,
            curve.liquidity,
            amount_less_fee,
            curve.zero_for_one,
        )?;
        let fee_amount = amount
            .checked_sub(amount_less_fee)
            .ok_or(MathError::Overflow)?;
        (next, amount_less_fee, fee_amount)
    };
    Ok(SwapStep {
        sqrt_price_next_x96: next,
        amount_in,
        amount_out: curve.amount_out_to(next)?,
        fee_amount,
    })
}

fn exact_out_step(curve: &Curve, amount: U256, fee: &Fee) -> Result<SwapStep, MathError> {
    let amount_out_to_target = curve.amount_out_to(curve.target)?;
    let (next, amount_out) = if amount >= amount_out_to_target {
        (curve.target, amount_out_to_target)
    } else {
        let next = sqrt_price_math::get_next_sqrt_price_from_output(
            curve.current,
            curve.liquidity,
            amount,
            curve.zero_for_one,
        )?;
        (next, amount)
    };
    let amount_in = curve.amount_in_to(next)?;
    Ok(SwapStep {
        sqrt_price_next_x96: next,
        amount_in,
        amount_out,
        fee_amount: fee.on_top_of(amount_in)?,
    })
}

#[cfg(test)]
mod tests;
