//! Positions: fee accounting on update, after Uniswap v3-core Position.
//!
//! A position earns `(fee_growth_inside - checkpoint) * liquidity / 2^128` of each token
//! between two updates. The earned fees wait in `tokens_owed` until `take_owed` pays them.

use alloy_primitives::U256;

use crate::math::constants::Q128;
use crate::math::full_math::mul_div;
use crate::math::liquidity_math::add_delta;
use crate::math::MathError;
use crate::tick::FeeGrowth;
use crate::types::PositionState;

#[cfg(test)]
mod tests;

/// Why a position refused a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionError {
    /// A zero change on a position without liquidity (Uniswap's `CannotUpdateEmptyPosition`,
    /// v3 `NP`).
    EmptyPosition,
    /// The liquidity would leave the `u128` range.
    Liquidity(MathError),
    /// The fees earned would take `tokens_owed` past `u128::MAX`. Uniswap v3 lets the owed
    /// amount wrap and loses the fees; this refuses instead.
    FeesOverflow,
}

/// Fees a position earned in one update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeesEarned {
    pub token0: u128,
    pub token1: u128,
}

/// The fee checkpoints of a position.
pub fn checkpoints(position: &PositionState) -> FeeGrowth {
    FeeGrowth {
        token0: position.fee_growth_inside0_last_x128,
        token1: position.fee_growth_inside1_last_x128,
    }
}

/// Adds `liquidity_delta` and credits the fees earned since the last update
/// (Uniswap v3 `Position.update`). The fees use the liquidity from before the change, and the
/// checkpoints move to `fee_growth_inside`.
pub fn update(
    position: &PositionState,
    liquidity_delta: i128,
    fee_growth_inside: FeeGrowth,
) -> Result<(PositionState, FeesEarned), PositionError> {
    let liquidity = if liquidity_delta == 0 {
        if position.liquidity == 0 {
            return Err(PositionError::EmptyPosition);
        }
        position.liquidity
    } else {
        add_delta(position.liquidity, liquidity_delta).map_err(PositionError::Liquidity)?
    };
    let grown = fee_growth_inside.wrapping_sub(checkpoints(position));
    let earned = FeesEarned {
        token0: earned(grown.token0, position.liquidity)?,
        token1: earned(grown.token1, position.liquidity)?,
    };
    let tokens_owed0 = position.tokens_owed0.checked_add(earned.token0);
    let tokens_owed1 = position.tokens_owed1.checked_add(earned.token1);
    let (Some(tokens_owed0), Some(tokens_owed1)) = (tokens_owed0, tokens_owed1) else {
        return Err(PositionError::FeesOverflow);
    };
    let updated = PositionState {
        liquidity,
        fee_growth_inside0_last_x128: fee_growth_inside.token0,
        fee_growth_inside1_last_x128: fee_growth_inside.token1,
        tokens_owed0,
        tokens_owed1,
        ..*position
    };
    Ok((updated, earned))
}

/// `growth * liquidity / 2^128`, rounded down. `growth` is a wrapped difference of fee
/// growth values, as in Uniswap.
fn earned(growth: U256, liquidity: u128) -> Result<u128, PositionError> {
    let fees =
        mul_div(growth, U256::from(liquidity), Q128).map_err(|_| PositionError::FeesOverflow)?;
    u128::try_from(fees).map_err(|_| PositionError::FeesOverflow)
}

/// The position with nothing owed, and the amounts it owed.
pub fn take_owed(position: &PositionState) -> (PositionState, u128, u128) {
    let taken = PositionState {
        tokens_owed0: 0,
        tokens_owed1: 0,
        ..*position
    };
    (taken, position.tokens_owed0, position.tokens_owed1)
}
