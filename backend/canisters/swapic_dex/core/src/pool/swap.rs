//! The swap loop of one pool, after Uniswap v3-core `UniswapV3Pool.swap` with v4's swap math.

use alloy_primitives::{U160, U256};

use super::{
    count_initialized_ticks_crossed, fee_growth_global, load_pool, reserve_in, reserve_out,
    sqrt_price, PoolError,
};
use crate::math::constants::Q128;
use crate::math::full_math::mul_div;
use crate::math::liquidity_math::add_delta;
use crate::math::safe_cast::to_u128;
use crate::math::swap_math::{compute_swap_step, get_sqrt_price_target, AmountRemaining};
use crate::math::tick_math::{
    get_sqrt_price_at_tick, get_tick_at_sqrt_price, MAX_SQRT_PRICE, MAX_TICK, MIN_SQRT_PRICE,
    MIN_TICK,
};
use crate::math::MathError;
use crate::store::{Overlay, Store, TickWalk};
use crate::tick::{self, FeeGrowth};
use crate::tick_bitmap::next_initialized_tick_within_one_word;
use crate::types::{PoolId, PoolState};

/// What one pool swap is asked for. Amounts are magnitudes; there are no signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapAmount {
    /// Spend this much input, fees included.
    ExactIn(u128),
    /// Receive this much output.
    ExactOut(u128),
}

/// The loop passes a call may still use. Every pass of the swap loop costs one unit before it
/// does any work, passes over empty bitmap words included, so the work of a call is bounded
/// whatever the pools look like.
///
/// A metered budget also asks its meter before each pass, and a `false` stops the swap as an
/// empty budget does, with `TooManySteps`. A meter changes no result of a pass that runs: it
/// only ends the loop early. A meter that once answers `false` must keep answering `false`.
#[derive(Clone, Copy, Debug)]
pub struct StepBudget {
    limit: u32,
    used: u32,
    meter: Option<fn() -> bool>,
}

impl StepBudget {
    pub fn new(limit: u32) -> Self {
        Self::metered(limit, None)
    }

    /// A budget of `limit` passes that also asks `meter`, when there is one, before each pass.
    pub fn metered(limit: u32, meter: Option<fn() -> bool>) -> Self {
        Self {
            limit,
            used: 0,
            meter,
        }
    }

    /// The units the budget started with.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    pub fn used(&self) -> u32 {
        self.used
    }

    /// Takes one unit; false when none is left or the meter says stop.
    fn charge(&mut self) -> bool {
        if self.used < self.limit && self.meter.is_none_or(|meter| meter()) {
            self.used = self.used.saturating_add(1);
            true
        } else {
            false
        }
    }
}

/// The result of one pool swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HopOutcome {
    /// What the swapper pays, fees included.
    pub amount_in: u128,
    pub amount_out: u128,
    /// The fee left with the liquidity providers.
    pub lp_fee: u128,
    /// The protocol's share of the fee, held apart from the reserves.
    pub protocol_fee: u128,
    pub sqrt_price_after: U160,
    pub tick_after: i32,
    pub liquidity_after: u128,
    /// Loop passes this swap took from the budget.
    pub steps: u32,
    /// The initialized ticks between the tick before and the tick after, as QuoterV2 counts
    /// them (`count_initialized_ticks_crossed`).
    pub initialized_ticks_crossed: u32,
    /// Whether the whole asked amount was swapped; false when the price limit stopped it.
    pub filled: bool,
}

/// The running state of the loop.
struct Run {
    remaining: u128,
    amount_in: u128,
    amount_out: u128,
    lp_fee: u128,
    protocol_fee: u128,
    sqrt_price: U160,
    tick: i32,
    liquidity: u128,
    /// The input token's global fee growth, as it grows during the swap.
    fee_growth: U256,
    steps: u32,
}

/// Swaps in one pool, as Uniswap's swap loop.
///
/// `sqrt_price_limit` defaults to the edge of the price range (`MIN_SQRT_PRICE + 1` selling
/// token0, `MAX_SQRT_PRICE - 1` selling token1). The limit must lie on the side the swap moves
/// the price to and inside the range, else `PriceLimitAlreadyExceeded` or
/// `PriceLimitOutOfBounds` before any work: the step math takes its direction from the prices,
/// so a limit on the wrong side would run the step the wrong way. The loop stops when the
/// amount is used up or the price reaches the limit; in the second case `filled` is false.
///
/// Each loop pass costs one unit of `budget`; an empty budget stops the swap with
/// `TooManySteps`. With `protocol_divisor` N above zero, the protocol takes `floor(fee / N)`
/// of each step's fee; the trader's amounts do not change. A zero amount is refused with
/// `SwapAmountCannotBeZero` before anything else, as Uniswap refuses it.
pub fn swap<S: Store>(
    ov: &mut Overlay<'_, S>,
    pool: PoolId,
    zero_for_one: bool,
    amount: SwapAmount,
    sqrt_price_limit: Option<U160>,
    protocol_divisor: u8,
    budget: &mut StepBudget,
) -> Result<HopOutcome, PoolError> {
    let (exact_in, specified) = match amount {
        SwapAmount::ExactIn(amount) => (true, amount),
        SwapAmount::ExactOut(amount) => (false, amount),
    };
    if specified == 0 {
        return Err(PoolError::SwapAmountCannotBeZero);
    }
    let mut state = load_pool(ov, pool)?;
    // The loop crosses the pool's initialized ticks in order, in the swap's direction, so it
    // reads their rows through one walk over the base's rows: upward when the price rises.
    let mut walk = TickWalk::new(ov.base(), pool, !zero_for_one);
    let tick_before = state.tick;
    let global = fee_growth_global(&state);
    let mut run = Run {
        remaining: specified,
        amount_in: 0,
        amount_out: 0,
        lp_fee: 0,
        protocol_fee: 0,
        sqrt_price: sqrt_price(&state)?,
        tick: state.tick,
        liquidity: state.liquidity,
        fee_growth: if zero_for_one {
            global.token0
        } else {
            global.token1
        },
        steps: 0,
    };
    let limit = price_limit(zero_for_one, run.sqrt_price, sqrt_price_limit)?;
    while run.remaining > 0 && run.sqrt_price != limit {
        if !budget.charge() {
            return Err(PoolError::TooManySteps {
                limit: budget.limit(),
            });
        }
        run.steps = run.steps.checked_add(1).ok_or(MathError::Overflow)?;
        step(
            ov,
            &mut walk,
            &state,
            &mut run,
            zero_for_one,
            exact_in,
            limit,
            protocol_divisor,
        )?;
    }
    finish(ov, pool, &mut state, &run, zero_for_one)?;
    // A swap crosses ticks but never flips one, so the bitmap is the one the loop read.
    let crossed =
        count_initialized_ticks_crossed(state.tick_spacing.get(), tick_before, run.tick, |word| {
            ov.bitmap_word(pool, word)
        })
        .map_err(PoolError::Bitmap)?;
    Ok(run.outcome(crossed))
}

impl Run {
    fn outcome(&self, initialized_ticks_crossed: u32) -> HopOutcome {
        HopOutcome {
            amount_in: self.amount_in,
            amount_out: self.amount_out,
            lp_fee: self.lp_fee,
            protocol_fee: self.protocol_fee,
            sqrt_price_after: self.sqrt_price,
            tick_after: self.tick,
            liquidity_after: self.liquidity,
            steps: self.steps,
            initialized_ticks_crossed,
            filled: self.remaining == 0,
        }
    }
}

/// The limit to use, checked against the current price and the edges of the range.
fn price_limit(
    zero_for_one: bool,
    sqrt_price: U160,
    given: Option<U160>,
) -> Result<U160, PoolError> {
    let (limit, inside_range, on_the_right_side) = if zero_for_one {
        let limit = given.unwrap_or(MIN_SQRT_PRICE.saturating_add(U160::ONE));
        (limit, limit > MIN_SQRT_PRICE, limit < sqrt_price)
    } else {
        let limit = given.unwrap_or(MAX_SQRT_PRICE.saturating_sub(U160::ONE));
        (limit, limit < MAX_SQRT_PRICE, limit > sqrt_price)
    };
    if !on_the_right_side {
        return Err(PoolError::PriceLimitAlreadyExceeded { sqrt_price, limit });
    }
    if !inside_range {
        return Err(PoolError::PriceLimitOutOfBounds { limit });
    }
    Ok(limit)
}

/// One pass of the loop: swap to the next initialized tick, the end of the bitmap word or the
/// limit, whichever comes first, and cross the tick if the price reached it.
#[allow(clippy::too_many_arguments)]
fn step<'a, S: Store>(
    ov: &mut Overlay<'a, S>,
    walk: &mut TickWalk<'a, S>,
    state: &PoolState,
    run: &mut Run,
    zero_for_one: bool,
    exact_in: bool,
    limit: U160,
    protocol_divisor: u8,
) -> Result<(), PoolError> {
    let start = run.sqrt_price;
    let pool = walk.pool();
    let spacing = state.tick_spacing.get();
    let next = next_initialized_tick_within_one_word(run.tick, spacing, zero_for_one, |word| {
        ov.bitmap_word(pool, word)
    })
    .map_err(PoolError::Bitmap)?;
    // The bitmap knows nothing of the tick range; stop at its edges.
    let tick_next = next.tick.clamp(MIN_TICK, MAX_TICK);
    let sqrt_price_next = get_sqrt_price_at_tick(tick_next)?;
    let remaining = U256::from(run.remaining);
    let step = compute_swap_step(
        start,
        get_sqrt_price_target(zero_for_one, sqrt_price_next, limit),
        run.liquidity,
        if exact_in {
            AmountRemaining::ExactIn(remaining)
        } else {
            AmountRemaining::ExactOut(remaining)
        },
        state.fee.pips(),
    )?;
    run.sqrt_price = step.sqrt_price_next_x96;
    let amount_in = amount(step.amount_in)?;
    let amount_out = amount(step.amount_out)?;
    let fee = amount(step.fee_amount)?;
    let paid = amount_in
        .checked_add(fee)
        .ok_or(PoolError::AmountOverflow)?;
    // The step math never spends more than remains.
    run.remaining = run
        .remaining
        .checked_sub(if exact_in { paid } else { amount_out })
        .ok_or(MathError::Overflow)?;
    run.amount_in = total(run.amount_in, paid)?;
    run.amount_out = total(run.amount_out, amount_out)?;
    let protocol = fee.checked_div(u128::from(protocol_divisor)).unwrap_or(0);
    // The share is at most the fee, so this cannot underflow.
    let lp_fee = fee.checked_sub(protocol).ok_or(MathError::Overflow)?;
    run.protocol_fee = total(run.protocol_fee, protocol)?;
    run.lp_fee = total(run.lp_fee, lp_fee)?;
    if run.liquidity > 0 {
        let growth = mul_div(U256::from(lp_fee), Q128, U256::from(run.liquidity))?;
        // Global fee growth wraps around 2^256 on purpose, as in Uniswap: only differences
        // are ever used.
        run.fee_growth = run.fee_growth.wrapping_add(growth);
    }
    if run.sqrt_price == sqrt_price_next {
        if next.initialized {
            cross(ov, walk, state, run, tick_next, zero_for_one)?;
        }
        run.tick = if zero_for_one {
            tick_next.checked_sub(1).ok_or(MathError::Overflow)?
        } else {
            tick_next
        };
    } else if run.sqrt_price != start {
        run.tick = get_tick_at_sqrt_price(run.sqrt_price)?;
    }
    Ok(())
}

/// Crosses an initialized tick: flips its outside fee growth with the input token's growth
/// so far and moves the active liquidity by its net liquidity (negated when moving down).
fn cross<'a, S: Store>(
    ov: &mut Overlay<'a, S>,
    walk: &mut TickWalk<'a, S>,
    state: &PoolState,
    run: &mut Run,
    tick: i32,
    zero_for_one: bool,
) -> Result<(), PoolError> {
    let pool = walk.pool();
    let info = ov
        .tick_walked(pool, tick, walk)
        .ok_or(PoolError::MissingTick { pool, tick })?;
    let global = if zero_for_one {
        FeeGrowth {
            token0: run.fee_growth,
            token1: state.fee_growth_global1_x128,
        }
    } else {
        FeeGrowth {
            token0: state.fee_growth_global0_x128,
            token1: run.fee_growth,
        }
    };
    ov.set_tick(pool, tick, Some(tick::cross(info, global)));
    let net = if zero_for_one {
        info.liquidity_net
            .checked_neg()
            .ok_or(MathError::LiquidityOverflow)?
    } else {
        info.liquidity_net
    };
    run.liquidity = add_delta(run.liquidity, net)?;
    Ok(())
}

/// Writes the pool after the loop: price, tick, active liquidity, the input token's fee
/// growth and both reserves; and the protocol share to the protocol fees.
fn finish<S: Store>(
    ov: &mut Overlay<'_, S>,
    pool: PoolId,
    state: &mut PoolState,
    run: &Run,
    zero_for_one: bool,
) -> Result<(), PoolError> {
    state.sqrt_price_x96 = U256::from(run.sqrt_price);
    state.tick = run.tick;
    state.liquidity = run.liquidity;
    // The protocol share is part of what was paid in but never part of the reserve.
    let kept = run
        .amount_in
        .checked_sub(run.protocol_fee)
        .ok_or(MathError::Overflow)?;
    let token_in = if zero_for_one {
        state.fee_growth_global0_x128 = run.fee_growth;
        state.reserve0 = reserve_in(state.reserve0, kept, pool)?;
        state.reserve1 = reserve_out(state.reserve1, run.amount_out, pool)?;
        state.token0
    } else {
        state.fee_growth_global1_x128 = run.fee_growth;
        state.reserve1 = reserve_in(state.reserve1, kept, pool)?;
        state.reserve0 = reserve_out(state.reserve0, run.amount_out, pool)?;
        state.token1
    };
    ov.set_pool(pool, *state);
    if run.protocol_fee > 0 {
        ov.add_protocol_fees(token_in, run.protocol_fee)?;
    }
    Ok(())
}

fn amount(value: U256) -> Result<u128, PoolError> {
    to_u128(value).map_err(|_| PoolError::AmountOverflow)
}

fn total(sum: u128, add: u128) -> Result<u128, PoolError> {
    sum.checked_add(add).ok_or(PoolError::AmountOverflow)
}
