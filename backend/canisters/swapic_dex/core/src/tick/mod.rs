//! Ticks: update, cross, clear and fee growth inside, after Uniswap v3-core Tick.
//!
//! These are pure functions on tick rows; the pool engine reads and writes the rows through
//! its overlay. A tick row exists exactly while some position uses the tick
//! (`liquidity_gross > 0`), so clearing a tick means deleting its row.

use alloy_primitives::U256;

use crate::math::liquidity_math::add_delta;
use crate::math::tick_math::{max_usable_tick, min_usable_tick};
use crate::math::MathError;
use crate::types::TickInfo;

#[cfg(test)]
mod tests;

/// Why a tick refused a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickError {
    /// The tick spacing is not positive.
    InvalidTickSpacing(i32),
    /// Adding would take the tick's gross liquidity above the per-tick maximum
    /// (Uniswap's `TickLiquidityOverflow`, v3 `LO`).
    TickLiquidityOverflow { tick: i32 },
    /// The gross liquidity would leave the `u128` range.
    LiquidityGross { tick: i32, error: MathError },
    /// The net liquidity would leave the `i128` range.
    LiquidityNetOverflow { tick: i32 },
}

/// Fee growth per unit of liquidity for both tokens, as Q128.128 numbers.
///
/// Uniswap lets these values wrap around 2^256: only differences between two readings matter,
/// and a difference stays right modulo 2^256 as long as less than 2^256 grew in between.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeGrowth {
    pub token0: U256,
    pub token1: U256,
}

impl FeeGrowth {
    /// `self - other` per token, wrapping around 2^256 on purpose, as Uniswap does.
    pub fn wrapping_sub(self, other: Self) -> Self {
        Self {
            token0: self.token0.wrapping_sub(other.token0),
            token1: self.token1.wrapping_sub(other.token1),
        }
    }

    /// The outside values of a tick row.
    pub fn outside(info: &TickInfo) -> Self {
        Self {
            token0: info.fee_growth_outside0_x128,
            token1: info.fee_growth_outside1_x128,
        }
    }
}

/// A tick row after `update`, and whether the tick went from unused to used or back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickUpdate {
    pub info: TickInfo,
    pub flipped: bool,
}

impl TickUpdate {
    /// The row to store: none once no position uses the tick, which clears all its data
    /// (Uniswap's `Tick.clear`).
    pub fn row(&self) -> Option<TickInfo> {
        (self.info.liquidity_gross > 0).then_some(self.info)
    }
}

/// The most liquidity that may reference one tick with this spacing, v3's formula: the
/// `u128` range split evenly over every usable tick, so the sum over all ticks fits `u128`.
///
/// Uniswap v4 counts one more tick when the spacing does not divide 887272; this keeps v3's
/// exact count.
pub fn max_liquidity_per_tick(tick_spacing: i32) -> Result<u128, TickError> {
    let invalid = TickError::InvalidTickSpacing(tick_spacing);
    if tick_spacing <= 0 {
        return Err(invalid);
    }
    let min_tick = min_usable_tick(tick_spacing).map_err(|_| invalid)?;
    let max_tick = max_usable_tick(tick_spacing).map_err(|_| invalid)?;
    let num_ticks = max_tick
        .abs_diff(min_tick)
        .checked_div(tick_spacing.unsigned_abs())
        .and_then(|steps| steps.checked_add(1))
        .ok_or(invalid)?;
    u128::MAX.checked_div(u128::from(num_ticks)).ok_or(invalid)
}

/// Adds `liquidity_delta` to the tick at `tick` (Uniswap v3 `Tick.update`).
///
/// `info` is the stored row, if any. A tick that starts being used at or below the current
/// tick takes the global fee growth as its outside value: by convention all growth so far
/// happened below it. Adding is refused when the gross liquidity would pass `max_liquidity`;
/// removing never is, so a position can always leave.
pub fn update(
    info: Option<TickInfo>,
    tick: i32,
    tick_current: i32,
    liquidity_delta: i128,
    fee_growth_global: FeeGrowth,
    upper: bool,
    max_liquidity: u128,
) -> Result<TickUpdate, TickError> {
    let before = info.unwrap_or(TickInfo {
        liquidity_gross: 0,
        liquidity_net: 0,
        fee_growth_outside0_x128: U256::ZERO,
        fee_growth_outside1_x128: U256::ZERO,
    });
    let liquidity_gross = add_delta(before.liquidity_gross, liquidity_delta)
        .map_err(|error| TickError::LiquidityGross { tick, error })?;
    if liquidity_delta > 0 && liquidity_gross > max_liquidity {
        return Err(TickError::TickLiquidityOverflow { tick });
    }
    let liquidity_net = if upper {
        before.liquidity_net.checked_sub(liquidity_delta)
    } else {
        before.liquidity_net.checked_add(liquidity_delta)
    }
    .ok_or(TickError::LiquidityNetOverflow { tick })?;
    let outside = if before.liquidity_gross == 0 && tick <= tick_current {
        fee_growth_global
    } else {
        FeeGrowth::outside(&before)
    };
    Ok(TickUpdate {
        info: TickInfo {
            liquidity_gross,
            liquidity_net,
            fee_growth_outside0_x128: outside.token0,
            fee_growth_outside1_x128: outside.token1,
        },
        flipped: (liquidity_gross == 0) != (before.liquidity_gross == 0),
    })
}

/// The row after the price crosses the tick: each outside value becomes global minus outside,
/// wrapping on purpose as Uniswap does. The caller applies `liquidity_net`.
pub fn cross(info: TickInfo, fee_growth_global: FeeGrowth) -> TickInfo {
    let outside = fee_growth_global.wrapping_sub(FeeGrowth::outside(&info));
    TickInfo {
        fee_growth_outside0_x128: outside.token0,
        fee_growth_outside1_x128: outside.token1,
        ..info
    }
}

/// Fee growth per unit of liquidity inside `[tick_lower, tick_upper)` (Uniswap v3
/// `Tick.getFeeGrowthInside`). An absent row counts as zero outside growth. Every
/// subtraction wraps on purpose: the value is only ever used as a difference.
pub fn fee_growth_inside(
    lower: Option<&TickInfo>,
    upper: Option<&TickInfo>,
    tick_lower: i32,
    tick_upper: i32,
    tick_current: i32,
    fee_growth_global: FeeGrowth,
) -> FeeGrowth {
    let lower_outside = lower.map(FeeGrowth::outside).unwrap_or_default();
    let upper_outside = upper.map(FeeGrowth::outside).unwrap_or_default();
    let below = if tick_current >= tick_lower {
        lower_outside
    } else {
        fee_growth_global.wrapping_sub(lower_outside)
    };
    let above = if tick_current < tick_upper {
        upper_outside
    } else {
        fee_growth_global.wrapping_sub(upper_outside)
    };
    fee_growth_global.wrapping_sub(below).wrapping_sub(above)
}
