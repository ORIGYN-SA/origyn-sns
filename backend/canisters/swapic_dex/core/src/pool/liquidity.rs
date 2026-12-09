//! Positions and their liquidity, after Uniswap v3-core `UniswapV3Pool._modifyPosition`.

use alloy_primitives::{U160, U256};

use super::{
    fee_growth_global, load_pool, reserve_in, reserve_out, sqrt_price, InvalidTicks, PoolError,
};
use crate::math::liquidity_math::add_delta;
use crate::math::sqrt_price_math::{get_amount0_delta, get_amount1_delta};
use crate::math::tick_math::{get_sqrt_price_at_tick, MAX_TICK, MIN_TICK};
use crate::position::{self, PositionError};
use crate::store::{Overlay, Store};
use crate::tick::{self, fee_growth_inside, max_liquidity_per_tick};
use crate::types::{Account, PoolId, PositionId, PositionState, TickSpacing};

/// What a liquidity change moved. Amounts are signed as in Uniswap v3: positive is paid into
/// the pool (rounded up), negative is paid out of it (rounded down).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModifyResult {
    pub amount0: i128,
    pub amount1: i128,
    /// Fees the position earned since its last update, now added to its `tokens_owed`.
    pub fees_earned0: u128,
    pub fees_earned1: u128,
}

/// The range checks of a new position, in Uniswap v4's order: ordered, inside the tick
/// range (lower bound first), on the spacing (lower tick first).
pub fn check_ticks(
    tick_lower: i32,
    tick_upper: i32,
    tick_spacing: TickSpacing,
) -> Result<(), InvalidTicks> {
    if tick_lower >= tick_upper {
        return Err(InvalidTicks::TicksMisordered {
            tick_lower,
            tick_upper,
        });
    }
    if tick_lower < MIN_TICK {
        return Err(InvalidTicks::TickLowerOutOfBounds { tick_lower });
    }
    if tick_upper > MAX_TICK {
        return Err(InvalidTicks::TickUpperOutOfBounds { tick_upper });
    }
    let spacing = tick_spacing.get();
    for tick in [tick_lower, tick_upper] {
        if tick.checked_rem(spacing) != Some(0) {
            return Err(InvalidTicks::TickMisaligned {
                tick,
                tick_spacing: spacing,
            });
        }
    }
    Ok(())
}

/// Opens a new position of `owner` in `pool` with `liquidity_delta` liquidity. It gets the
/// next position number, never used before, even when the owner already has a position on
/// the same range: the two share the ticks but keep their own liquidity and fees.
pub fn open_position<S: Store>(
    ov: &mut Overlay<'_, S>,
    owner: Account,
    pool: PoolId,
    tick_lower: i32,
    tick_upper: i32,
    liquidity_delta: i128,
) -> Result<(PositionId, ModifyResult), PoolError> {
    let state = load_pool(ov, pool)?;
    check_ticks(tick_lower, tick_upper, state.tick_spacing).map_err(PoolError::InvalidTicks)?;
    if liquidity_delta <= 0 {
        return Err(PoolError::ZeroLiquidity);
    }
    let id = ov.alloc_position_id()?;
    let empty = PositionState {
        owner,
        pool,
        tick_lower,
        tick_upper,
        liquidity: 0,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    };
    ov.set_position(id, Some(empty));
    let result = modify_liquidity(ov, id, liquidity_delta)?;
    Ok((id, result))
}

/// Adds `liquidity_delta` (negative: removes) to a position, as Uniswap v3's
/// `_modifyPosition`: the two ticks change first, then the position takes the fees it earned
/// since its last update into `tokens_owed`, then ticks no position uses any more are
/// deleted, and the pool's active liquidity changes when the range holds the current tick.
/// A zero change only collects the fees into `tokens_owed`.
///
/// The position stays in the store at zero liquidity; the caller pays its fees and deletes it.
pub fn modify_liquidity<S: Store>(
    ov: &mut Overlay<'_, S>,
    position_id: PositionId,
    liquidity_delta: i128,
) -> Result<ModifyResult, PoolError> {
    let held = ov
        .position(position_id)
        .ok_or(PoolError::PositionNotFound(position_id))?;
    let pool = held.pool;
    let mut state = load_pool(ov, pool)?;
    let (lower, upper) = (held.tick_lower, held.tick_upper);
    let global = fee_growth_global(&state);
    let mut lower_row = ov.tick(pool, lower);
    let mut upper_row = ov.tick(pool, upper);
    if liquidity_delta != 0 {
        let max = max_liquidity_per_tick(state.tick_spacing.get())?;
        let tick = state.tick;
        let lower_update =
            tick::update(lower_row, lower, tick, liquidity_delta, global, false, max)?;
        let upper_update =
            tick::update(upper_row, upper, tick, liquidity_delta, global, true, max)?;
        // Fee growth inside reads the updated rows, before empty ones are deleted.
        lower_row = Some(lower_update.info);
        upper_row = Some(upper_update.info);
        ov.set_tick(pool, lower, lower_update.row());
        ov.set_tick(pool, upper, upper_update.row());
    }
    let inside = fee_growth_inside(
        lower_row.as_ref(),
        upper_row.as_ref(),
        lower,
        upper,
        state.tick,
        global,
    );
    let (updated, earned) =
        position::update(&held, liquidity_delta, inside).map_err(|error| match error {
            PositionError::EmptyPosition => PoolError::PositionNotFound(position_id),
            error => PoolError::Position(error),
        })?;
    ov.set_position(position_id, Some(updated));
    let (amount0, amount1) = principal(&mut state, lower, upper, liquidity_delta)?;
    state.reserve0 = settle(state.reserve0, amount0, pool)?;
    state.reserve1 = settle(state.reserve1, amount1, pool)?;
    ov.set_pool(pool, state);
    Ok(ModifyResult {
        amount0,
        amount1,
        fees_earned0: earned.token0,
        fees_earned1: earned.token1,
    })
}

/// The principal a liquidity change moves, and the active liquidity it changes: below the
/// range only token0, inside it both, above it only token1.
fn principal(
    state: &mut super::PoolState,
    lower: i32,
    upper: i32,
    liquidity_delta: i128,
) -> Result<(i128, i128), PoolError> {
    if liquidity_delta == 0 {
        return Ok((0, 0));
    }
    let sqrt_lower = get_sqrt_price_at_tick(lower)?;
    let sqrt_upper = get_sqrt_price_at_tick(upper)?;
    if state.tick < lower {
        Ok((amount0(sqrt_lower, sqrt_upper, liquidity_delta)?, 0))
    } else if state.tick < upper {
        let price = sqrt_price(state)?;
        state.liquidity = add_delta(state.liquidity, liquidity_delta)?;
        Ok((
            amount0(price, sqrt_upper, liquidity_delta)?,
            amount1(sqrt_lower, price, liquidity_delta)?,
        ))
    } else {
        Ok((0, amount1(sqrt_lower, sqrt_upper, liquidity_delta)?))
    }
}

/// Token0 for a liquidity change, with v3's signs and rounding.
fn amount0(a: U160, b: U160, liquidity_delta: i128) -> Result<i128, PoolError> {
    let adding = liquidity_delta > 0;
    let amount = get_amount0_delta(a, b, liquidity_delta.unsigned_abs(), adding)?;
    signed(amount, adding)
}

/// Token1 for a liquidity change, with v3's signs and rounding.
fn amount1(a: U160, b: U160, liquidity_delta: i128) -> Result<i128, PoolError> {
    let adding = liquidity_delta > 0;
    let amount = get_amount1_delta(a, b, liquidity_delta.unsigned_abs(), adding)?;
    signed(amount, adding)
}

fn signed(amount: U256, paid_in: bool) -> Result<i128, PoolError> {
    let magnitude = i128::try_from(amount).map_err(|_| PoolError::AmountOverflow)?;
    if paid_in {
        Ok(magnitude)
    } else {
        magnitude.checked_neg().ok_or(PoolError::AmountOverflow)
    }
}

/// The reserve after a signed principal amount.
fn settle(reserve: u128, amount: i128, pool: PoolId) -> Result<u128, PoolError> {
    if amount >= 0 {
        reserve_in(reserve, amount.unsigned_abs(), pool)
    } else {
        reserve_out(reserve, amount.unsigned_abs(), pool)
    }
}

/// Pays out everything the position is owed: returns the amounts, zeroes `tokens_owed` and
/// takes the amounts from the pool's reserves.
pub fn take_owed<S: Store>(
    ov: &mut Overlay<'_, S>,
    position_id: PositionId,
) -> Result<(u128, u128), PoolError> {
    let held = ov
        .position(position_id)
        .ok_or(PoolError::PositionNotFound(position_id))?;
    let mut state = load_pool(ov, held.pool)?;
    let (taken, owed0, owed1) = position::take_owed(&held);
    state.reserve0 = reserve_out(state.reserve0, owed0, held.pool)?;
    state.reserve1 = reserve_out(state.reserve1, owed1, held.pool)?;
    ov.set_position(position_id, Some(taken));
    ov.set_pool(held.pool, state);
    Ok((owed0, owed1))
}
