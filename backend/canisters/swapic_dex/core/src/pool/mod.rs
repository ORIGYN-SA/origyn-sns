//! Pool engine: initialize, modify liquidity and the swap loop, after Uniswap v3-core.
//!
//! Every function reads and writes through an overlay. A function that returns an error may
//! have written part of its work to the overlay already; the caller then drops the overlay,
//! so nothing of a failed operation is ever committed.
//!
//! Each pool keeps `reserve0` and `reserve1`: the tokens it holds for its liquidity providers.
//! They grow by what adds and swaps pay in (LP fees included, the protocol share excluded) and
//! shrink by what removes, swaps and fee collections take out. Taking out more than the
//! reserve fails the whole operation with `ReserveShortfall`, so a math error can never pay
//! one pool's providers with another pool's tokens.

use alloy_primitives::{U160, U256};

use crate::math::safe_cast::to_u160;
use crate::math::tick_math::get_tick_at_sqrt_price;
use crate::math::MathError;
use crate::position::PositionError;
use crate::store::{OverlayError, Store};
use crate::tick::{FeeGrowth, TickError};
use crate::tick_bitmap::TickBitmapError;
use crate::types::{EventId, PoolId, PoolKey, PoolState, PositionId, TickSpacing};

mod liquidity;
mod swap;
mod ticks_crossed;

pub use liquidity::{check_ticks, modify_liquidity, open_position, take_owed, ModifyResult};
pub use swap::{swap, HopOutcome, StepBudget, SwapAmount};
pub use ticks_crossed::count_initialized_ticks_crossed;

#[cfg(test)]
mod tests;

/// Why a position's range is refused, with Uniswap v4's names. The checks run in v4's
/// order: the order of the ticks, the lower bound, the upper bound, then the spacing (lower
/// tick first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidTicks {
    /// `tick_lower` is not below `tick_upper`.
    TicksMisordered { tick_lower: i32, tick_upper: i32 },
    /// `tick_lower` is below `MIN_TICK`.
    TickLowerOutOfBounds { tick_lower: i32 },
    /// `tick_upper` is above `MAX_TICK`.
    TickUpperOutOfBounds { tick_upper: i32 },
    /// `tick` is not a multiple of the pool's spacing.
    TickMisaligned { tick: i32, tick_spacing: i32 },
}

/// Why the engine refused an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolError {
    /// No pool has this id (Uniswap's `PoolNotInitialized`).
    PoolNotInitialized(PoolId),
    /// No such position, or a zero change on a position without liquidity (Uniswap's
    /// `CannotUpdateEmptyPosition`).
    PositionNotFound(PositionId),
    /// The starting price is outside `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`.
    InvalidSqrtPrice {
        sqrt_price_x96: U256,
    },
    InvalidTicks(InvalidTicks),
    /// A new position needs positive liquidity.
    ZeroLiquidity,
    Tick(TickError),
    Position(PositionError),
    /// An amount does not fit: a liquidity change's amount above `i128::MAX`, or a swap's
    /// total above `u128::MAX`.
    AmountOverflow,
    /// The pool's reserve of a token is smaller than what an operation takes out.
    ReserveShortfall(PoolId),
    /// The pool's reserve of a token would pass `u128::MAX`.
    ReserveOverflow(PoolId),
    /// The price limit is not on the side the swap moves the price to.
    PriceLimitAlreadyExceeded {
        sqrt_price: U160,
        limit: U160,
    },
    /// The price limit is at or past the edge of the price range.
    PriceLimitOutOfBounds {
        limit: U160,
    },
    /// A swap of zero (v3's `AS`, v4's `SwapAmountCannotBeZero`).
    SwapAmountCannotBeZero,
    /// The swap used its whole step budget before it finished.
    TooManySteps {
        limit: u32,
    },
    /// The bitmap marks a tick as used but its row is missing.
    MissingTick {
        pool: PoolId,
        tick: i32,
    },
    Bitmap(TickBitmapError),
    Math(MathError),
    Overlay(OverlayError),
}

impl From<MathError> for PoolError {
    fn from(error: MathError) -> Self {
        Self::Math(error)
    }
}

impl From<TickError> for PoolError {
    fn from(error: TickError) -> Self {
        Self::Tick(error)
    }
}

impl From<OverlayError> for PoolError {
    fn from(error: OverlayError) -> Self {
        Self::Overlay(error)
    }
}

/// A new pool at `sqrt_price_x96`, with no liquidity, no fee growth and empty reserves.
/// The price must be within `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`; the tick follows from it.
pub fn initialize(
    key: PoolKey,
    tick_spacing: TickSpacing,
    sqrt_price_x96: U256,
    created_event: EventId,
) -> Result<PoolState, PoolError> {
    let invalid = PoolError::InvalidSqrtPrice { sqrt_price_x96 };
    let price = to_u160(sqrt_price_x96).map_err(|_| invalid)?;
    let tick = get_tick_at_sqrt_price(price).map_err(|_| invalid)?;
    Ok(PoolState {
        token0: key.token0,
        token1: key.token1,
        fee: key.fee,
        tick_spacing,
        sqrt_price_x96,
        tick,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event,
    })
}

fn load_pool<S: Store>(store: &S, pool: PoolId) -> Result<PoolState, PoolError> {
    store.pool(pool).ok_or(PoolError::PoolNotInitialized(pool))
}

/// The stored price as the math's type; every stored price is below 2^160.
fn sqrt_price(state: &PoolState) -> Result<U160, PoolError> {
    Ok(to_u160(state.sqrt_price_x96)?)
}

fn fee_growth_global(state: &PoolState) -> FeeGrowth {
    FeeGrowth {
        token0: state.fee_growth_global0_x128,
        token1: state.fee_growth_global1_x128,
    }
}

/// Adds tokens paid into the pool to its reserve.
fn reserve_in(reserve: u128, amount: u128, pool: PoolId) -> Result<u128, PoolError> {
    reserve
        .checked_add(amount)
        .ok_or(PoolError::ReserveOverflow(pool))
}

/// Takes tokens that leave the pool from its reserve.
fn reserve_out(reserve: u128, amount: u128, pool: PoolId) -> Result<u128, PoolError> {
    reserve
        .checked_sub(amount)
        .ok_or(PoolError::ReserveShortfall(pool))
}
