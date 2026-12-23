//! The pool and position reads: a pool by its key, pools by id, a position by its number, and
//! one account's positions through the owner index. A position shows its unclaimed fees and
//! what its liquidity is worth at the pool's current price, computed now with core's math, as
//! Uniswap's PositionValue computes them.

use ic_stable_structures::Memory;
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::{PoolKey as WirePoolKey, PoolView, PositionView};
use swapic_dex_core::math::liquidity_amounts::get_amounts_for_liquidity;
use swapic_dex_core::math::safe_cast::to_u160;
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::position::{update as update_position, PositionError};
use swapic_dex_core::store::Store;
use swapic_dex_core::tick::{fee_growth_inside, FeeGrowth};
use swapic_dex_core::types::{PoolId, PositionId, PositionState};

use super::{page_limit, pool_view};
use crate::state::State;
use crate::wire::{
    account_from_wire, account_to_wire, nat_from_u128, nat_from_u256, pool_key_from_wire,
    pool_key_to_wire,
};

/// The pool with this key; `None` when no pool has it, unsorted keys included.
pub fn pool_by_key<M: Memory>(state: &State<M>, key: &WirePoolKey) -> Option<PoolView> {
    let store = &state.store;
    let id = pool_key_from_wire(key, store).and_then(|key| store.pool_by_key(&key))?;
    pool_view(id, &store.pool(id)?, store)
}

/// Pools in id order, from the first id after `start_after`.
pub fn pools_page<M: Memory>(state: &State<M>, args: &GetPoolsArgs) -> Vec<PoolView> {
    let store = &state.store;
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    store
        .pools_after(args.start_after.map(PoolId), limit)
        .into_iter()
        .filter_map(|(id, pool)| pool_view(id, &pool, store))
        .collect()
}

/// Position `id`; `None` when there is no such position, closed ones included.
pub fn position<M: Memory>(state: &State<M>, id: u64) -> Option<PositionView> {
    let store = &state.store;
    let id = PositionId(id);
    position_view(id, &store.position(id)?, store)
}

/// The positions of one account in opening order, read through the owner index only: from
/// the first number after `start_after`. An account with an invalid subaccount has none.
pub fn positions_page<M: Memory>(state: &State<M>, args: &GetPositionsArgs) -> Vec<PositionView> {
    let store = &state.store;
    let Ok(owner) = account_from_wire(&args.owner) else {
        return Vec::new();
    };
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    store
        .position_ids_of(&owner, args.start_after.map(PositionId), limit)
        .into_iter()
        .filter_map(|id| position_view(id, &store.position(id)?, store))
        .collect()
}

/// The view of position `id` as `position` holds it. Its unclaimed fees are the stored ones
/// plus what it earned since its last update (Uniswap's `PositionValue.fees`), and its amounts
/// are its liquidity's tokens at the pool's current price (`PositionValue.principal`). `None`
/// when a row it names is missing or the math fails, which the engine never allows.
pub fn position_view(
    id: PositionId,
    position: &PositionState,
    store: &impl Store,
) -> Option<PositionView> {
    let pool = store.pool(position.pool)?;
    let (lower, upper) = (position.tick_lower, position.tick_upper);
    let global = FeeGrowth {
        token0: pool.fee_growth_global0_x128,
        token1: pool.fee_growth_global1_x128,
    };
    let inside = fee_growth_inside(
        store.tick(position.pool, lower).as_ref(),
        store.tick(position.pool, upper).as_ref(),
        lower,
        upper,
        pool.tick,
        global,
    );
    let owed = match update_position(position, 0, inside) {
        Ok((updated, _)) => updated,
        // Without liquidity it earns nothing.
        Err(PositionError::EmptyPosition) => *position,
        Err(_) => return None,
    };
    let (amount0, amount1) = get_amounts_for_liquidity(
        to_u160(pool.sqrt_price_x96).ok()?,
        get_sqrt_price_at_tick(lower).ok()?,
        get_sqrt_price_at_tick(upper).ok()?,
        position.liquidity,
    )
    .ok()?;
    Some(PositionView {
        position_id: id.0,
        owner: account_to_wire(&position.owner),
        pool: pool_key_to_wire(&pool.key(), store)?,
        tick_lower: lower,
        tick_upper: upper,
        liquidity: nat_from_u128(position.liquidity),
        fee_growth_inside0_last_x128: nat_from_u256(position.fee_growth_inside0_last_x128),
        fee_growth_inside1_last_x128: nat_from_u256(position.fee_growth_inside1_last_x128),
        tokens_owed0: nat_from_u128(owed.tokens_owed0),
        tokens_owed1: nat_from_u128(owed.tokens_owed1),
        amount0: nat_from_u256(amount0),
        amount1: nat_from_u256(amount1),
    })
}

#[cfg(test)]
mod tests;
