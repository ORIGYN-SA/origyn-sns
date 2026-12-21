//! Pool invariants: what the engine keeps true after every operation.
//!
//! - Each position holds liquidity on a valid range of its pool, and its pool exists.
//! - Each tick row's `liquidity_gross` and `liquidity_net` are exactly the sums over the
//!   positions using the tick, and no tick row exists without one.
//! - Each pool's active liquidity is the sum over the positions whose range holds the
//!   current tick.
//! - Each pool's reserves cover what every position would get if fully removed now: its
//!   principal at the current price, rounded down, its owed fees and the fees it earned since
//!   its last update.
//! - The books of each token (balances, reserves, protocol fees, withdrawals in flight) fit
//!   `u128`.

use std::collections::{BTreeMap, BTreeSet};

use alloy_primitives::U256;

use super::Violation;
use crate::math::constants::Q128;
use crate::math::full_math::mul_div;
use crate::math::safe_cast::to_u160;
use crate::math::sqrt_price_math::{get_amount0_delta, get_amount1_delta};
use crate::math::tick_math::get_sqrt_price_at_tick;
use crate::math::MathError;
use crate::pool::check_ticks;
use crate::position::checkpoints;
use crate::store::StoreScan;
use crate::tick::{fee_growth_inside, FeeGrowth};
use crate::types::{PoolId, PoolState, PositionState, TickInfo, TokenId};

/// Every broken pool invariant, empty when the pools are sound.
pub fn check_pools<S: StoreScan>(store: &S) -> Vec<Violation> {
    let pools: BTreeMap<PoolId, PoolState> = store.scan_pools().into_iter().collect();
    let ticks: BTreeMap<(PoolId, i32), TickInfo> = store
        .scan_ticks()
        .into_iter()
        .map(|(pool, tick, info)| ((pool, tick), info))
        .collect();
    let mut found = Vec::new();
    let mut expected_ticks: BTreeMap<(PoolId, i32), (u128, i128)> = BTreeMap::new();
    let mut active: BTreeMap<PoolId, u128> = BTreeMap::new();
    let mut owed: BTreeMap<PoolId, [U256; 2]> = BTreeMap::new();
    for (id, position) in store.scan_positions() {
        if position.liquidity == 0 {
            found.push(Violation::PositionWithoutLiquidity { position: id });
        }
        let Some(pool) = pools.get(&position.pool) else {
            found.push(Violation::PositionWithoutPool {
                position: id,
                pool: position.pool,
            });
            continue;
        };
        if check_ticks(position.tick_lower, position.tick_upper, pool.tick_spacing).is_err() {
            found.push(Violation::PositionRange { position: id });
            continue;
        }
        if position.liquidity > 0 {
            count_liquidity(&mut expected_ticks, &mut active, pool, &position);
        }
        match value(pool, &ticks, &position) {
            Ok(amounts) => {
                let sum = owed.entry(position.pool).or_default();
                *sum = [
                    sum[0].saturating_add(amounts[0]),
                    sum[1].saturating_add(amounts[1]),
                ];
            }
            Err(_) => found.push(Violation::PositionValue { position: id }),
        }
    }
    let keys: BTreeSet<&(PoolId, i32)> = ticks.keys().chain(expected_ticks.keys()).collect();
    for key in keys {
        let stored = ticks
            .get(key)
            .map(|info| (info.liquidity_gross, info.liquidity_net));
        if stored != expected_ticks.get(key).copied() {
            found.push(Violation::TickLiquidity {
                pool: key.0,
                tick: key.1,
            });
        }
    }
    for (id, pool) in &pools {
        let expected = active.get(id).copied().unwrap_or(0);
        if pool.liquidity != expected {
            found.push(Violation::ActiveLiquidity {
                pool: *id,
                stored: pool.liquidity,
                expected,
            });
        }
        let [owed0, owed1] = owed.get(id).copied().unwrap_or_default();
        for (token, reserve, owed) in [
            (pool.token0, pool.reserve0, owed0),
            (pool.token1, pool.reserve1, owed1),
        ] {
            if U256::from(reserve) < owed {
                found.push(Violation::PoolCollateral {
                    pool: *id,
                    token,
                    reserve,
                    owed,
                });
            }
        }
    }
    found
}

/// Adds a position's liquidity to the sums its ticks and its pool's active liquidity must
/// equal.
fn count_liquidity(
    ticks: &mut BTreeMap<(PoolId, i32), (u128, i128)>,
    active: &mut BTreeMap<PoolId, u128>,
    pool: &PoolState,
    position: &PositionState,
) {
    let liquidity = position.liquidity;
    let signed = i128::try_from(liquidity).unwrap_or(i128::MAX);
    let lower = ticks
        .entry((position.pool, position.tick_lower))
        .or_default();
    *lower = (
        lower.0.saturating_add(liquidity),
        lower.1.saturating_add(signed),
    );
    let upper = ticks
        .entry((position.pool, position.tick_upper))
        .or_default();
    *upper = (
        upper.0.saturating_add(liquidity),
        upper.1.saturating_sub(signed),
    );
    if position.tick_lower <= pool.tick && pool.tick < position.tick_upper {
        let sum = active.entry(position.pool).or_default();
        *sum = sum.saturating_add(liquidity);
    }
}

/// What a position would get if fully removed now: its principal at the pool's price,
/// rounded down as a removal rounds, plus its owed fees and the fees it earned since its last
/// update.
fn value(
    pool: &PoolState,
    ticks: &BTreeMap<(PoolId, i32), TickInfo>,
    position: &PositionState,
) -> Result<[U256; 2], MathError> {
    let price = to_u160(pool.sqrt_price_x96)?;
    let lower = get_sqrt_price_at_tick(position.tick_lower)?;
    let upper = get_sqrt_price_at_tick(position.tick_upper)?;
    let liquidity = position.liquidity;
    let principal = if pool.tick < position.tick_lower {
        [
            get_amount0_delta(lower, upper, liquidity, false)?,
            U256::ZERO,
        ]
    } else if pool.tick < position.tick_upper {
        [
            get_amount0_delta(price, upper, liquidity, false)?,
            get_amount1_delta(lower, price, liquidity, false)?,
        ]
    } else {
        [
            U256::ZERO,
            get_amount1_delta(lower, upper, liquidity, false)?,
        ]
    };
    let global = FeeGrowth {
        token0: pool.fee_growth_global0_x128,
        token1: pool.fee_growth_global1_x128,
    };
    let inside = fee_growth_inside(
        ticks.get(&(position.pool, position.tick_lower)),
        ticks.get(&(position.pool, position.tick_upper)),
        position.tick_lower,
        position.tick_upper,
        pool.tick,
        global,
    );
    let grown = inside.wrapping_sub(checkpoints(position));
    let liquidity = U256::from(liquidity);
    let earned = [
        mul_div(grown.token0, liquidity, Q128)?,
        mul_div(grown.token1, liquidity, Q128)?,
    ];
    let owed = [
        U256::from(position.tokens_owed0),
        U256::from(position.tokens_owed1),
    ];
    Ok([
        principal[0]
            .saturating_add(earned[0])
            .saturating_add(owed[0]),
        principal[1]
            .saturating_add(earned[1])
            .saturating_add(owed[1]),
    ])
}

/// What the DEX owes in each token: every DEX balance, every pool reserve, the protocol fees
/// and every withdrawal not yet settled, its ledger fee included. The ledger balance of the
/// DEX must cover it.
/// Errors with `HoldingsOverflow` when a token's books pass `u128`.
pub fn holdings<S: StoreScan>(store: &S) -> Result<BTreeMap<TokenId, u128>, Violation> {
    let pools = store
        .scan_pools()
        .into_iter()
        .flat_map(|(_, pool)| [(pool.token0, pool.reserve0), (pool.token1, pool.reserve1)]);
    let balances = store
        .scan_balances()
        .into_iter()
        .map(|(_, token, amount)| (token, amount));
    let fees = store.scan_protocol_fees();
    let withdrawals = store
        .scan_transfers()
        .into_iter()
        .filter(|(_, record)| record.is_withdrawal())
        .map(|(_, record)| {
            let token = record.token;
            let in_transit = record.in_transit();
            in_transit
                .map(|amount| (token, amount))
                .ok_or(Violation::HoldingsOverflow { token })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut totals: BTreeMap<TokenId, u128> = BTreeMap::new();
    for (token, amount) in pools.chain(balances).chain(fees).chain(withdrawals) {
        let total = totals.entry(token).or_default();
        *total = total
            .checked_add(amount)
            .ok_or(Violation::HoldingsOverflow { token })?;
    }
    Ok(totals)
}
