//! Core refusals as their public errors. This is the one place where a core result gets
//! its public name, so every endpoint names the same refusal the same way. A refusal only a
//! bug can cause (core's `Unexpected`, a row that is missing) becomes `InternalError`, and the
//! reserve check becomes `NotEnoughLiquidity`; both also write an error line to the canister
//! log. An `InternalError` reply carries one short code; what went wrong goes only to the log.

use std::fmt::Debug;

use candid::Principal;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::create_pool::CreatePoolError;
use swapic_dex_core::ops::{CreatePoolFailure, LiquidityFailure, PoolKeyFailure, SwapFailure};
use swapic_dex_core::route::{RouteError, MAX_HOPS};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{PoolId, TokenId};
use tracing::error;

use super::{
    account_to_wire, nat_from_u128, nat_from_u256, pause_switch_to_wire, pool_key_to_wire,
};

/// A refused route as the swap and quote failure that names it.
pub fn route_error(error: RouteError) -> api::SwapFailure {
    match error {
        RouteError::EmptyPath => api::SwapFailure::EmptyPath,
        RouteError::TooManyHops { hops } => api::SwapFailure::PathTooLong {
            max: u32::try_from(MAX_HOPS).unwrap_or(u32::MAX),
            len: u64::try_from(hops).unwrap_or(u64::MAX),
        },
        RouteError::TokenNotApproved(token) => api::SwapFailure::TokenNotApproved { token },
        RouteError::RepeatedToken(token) => api::SwapFailure::RepeatedToken { token },
        RouteError::FeeTierNotFound { fee } => api::SwapFailure::FeeTierNotFound { fee },
        RouteError::PoolNotFound {
            token0,
            token1,
            fee,
        } => api::SwapFailure::PoolNotInitialized {
            pool: api::PoolKey {
                token0,
                token1,
                fee,
            },
        },
    }
}

/// What every `InternalError` reply says: one short code, the same for every internal error,
/// so a reply never carries internal values or depends on their layout. The error's line in
/// the canister log starts with the same code and has the details.
pub const INTERNAL_ERROR_CODE: &str = "internal error";

/// The public error of a state the code never expects: `InternalError` with
/// `INTERNAL_ERROR_CODE`, and an error line in the canister log that shows `what`. Never the
/// answer to a caller's mistake.
pub fn internal_error<F: From<api::CommonError>>(what: &impl Debug) -> F {
    error!("{INTERNAL_ERROR_CODE}: {what:?}");
    api::CommonError::InternalError {
        message: INTERNAL_ERROR_CODE.to_string(),
    }
    .into()
}

/// The public name of a refused swap or quote.
pub fn swap_failure(failure: SwapFailure, store: &impl Store) -> api::SwapFailure {
    named_swap_failure(&failure, &Names { store }).unwrap_or_else(|| internal_error(&failure))
}

/// The public name of a refused liquidity call. `liquidity` is the liquidity a removal asked
/// for, which `LiquidityAboveOwned` names.
pub fn liquidity_failure(
    failure: LiquidityFailure,
    store: &impl Store,
    liquidity: Option<u128>,
) -> api::LiquidityFailure {
    named_liquidity_failure(&failure, &Names { store }, liquidity)
        .unwrap_or_else(|| internal_error(&failure))
}

/// The public name of a refused `create_pool`.
pub fn create_pool_failure(failure: CreatePoolFailure, store: &impl Store) -> CreatePoolError {
    named_create_pool_failure(&failure, &Names { store })
        .unwrap_or_else(|| internal_error(&failure))
}

/// A pool key that names no pool, as a liquidity call answers it. An unsorted key names no
/// pool either: it is never sorted for the caller.
pub fn pool_key_failure(failure: PoolKeyFailure, key: api::PoolKey) -> api::LiquidityFailure {
    match failure {
        PoolKeyFailure::TokenNotApproved(token) => {
            api::LiquidityFailure::TokenNotApproved { token }
        }
        PoolKeyFailure::TokensOutOfOrderOrEqual { .. } | PoolKeyFailure::PoolNotInitialized => {
            api::LiquidityFailure::PoolNotInitialized { pool: key }
        }
    }
}

/// Turns the ids of a refusal into the ledgers and pool keys of their rows. `None` when a
/// row is missing.
struct Names<'a, S> {
    store: &'a S,
}

impl<S: Store> Names<'_, S> {
    fn ledger(&self, token: TokenId) -> Option<Principal> {
        self.store.token(token).map(|info| info.ledger)
    }

    fn pool(&self, pool: PoolId) -> Option<api::PoolKey> {
        pool_key_to_wire(&self.store.pool(pool)?.key(), self.store)
    }

    /// The key of the pool the reserve check stopped, logged as an error: the check should
    /// never fire.
    fn reserve_shortfall(&self, pool: PoolId) -> Option<api::PoolKey> {
        let key = self.pool(pool)?;
        error!("the reserve check stopped a call in pool {pool:?} ({key:?})");
        Some(key)
    }
}

fn named_swap_failure<S: Store>(
    failure: &SwapFailure,
    names: &Names<'_, S>,
) -> Option<api::SwapFailure> {
    use api::SwapFailure as Wire;
    Some(match failure {
        SwapFailure::DeadlinePassed { deadline, now } => Wire::DeadlinePassed {
            deadline: *deadline,
            now: *now,
        },
        SwapFailure::Paused(switch) => Wire::Paused(pause_switch_to_wire(*switch)),
        SwapFailure::TokenPaused(token) => Wire::TokenPaused {
            token: names.ledger(*token)?,
        },
        SwapFailure::AmountZero => Wire::AmountZero,
        SwapFailure::TooLittleReceived {
            amount_out,
            amount_out_minimum,
        } => Wire::TooLittleReceived {
            amount_out: nat_from_u128(*amount_out),
            amount_out_minimum: nat_from_u128(*amount_out_minimum),
        },
        SwapFailure::TooMuchRequested {
            amount_in,
            amount_in_maximum,
        } => Wire::TooMuchRequested {
            amount_in: nat_from_u128(*amount_in),
            amount_in_maximum: nat_from_u128(*amount_in_maximum),
        },
        SwapFailure::NotEnoughLiquidity { pool } => Wire::NotEnoughLiquidity {
            pool: names.pool(*pool)?,
        },
        SwapFailure::ZeroOutput { pool } => Wire::ZeroOutput {
            pool: names.pool(*pool)?,
        },
        SwapFailure::TooManySteps { limit } => Wire::TooManySteps { limit: *limit },
        SwapFailure::InsufficientDexBalance {
            token,
            balance,
            required,
        } => Wire::InsufficientDexBalance {
            token: names.ledger(*token)?,
            balance: nat_from_u128(*balance),
            required: nat_from_u128(*required),
        },
        SwapFailure::AmountOutBelowFee { amount_out, fee } => Wire::AmountOutBelowFee {
            amount_out: nat_from_u128(*amount_out),
            fee: nat_from_u128(*fee),
        },
        SwapFailure::ReserveShortfall { pool } => Wire::NotEnoughLiquidity {
            pool: names.reserve_shortfall(*pool)?,
        },
        SwapFailure::AmountTooLarge => Wire::AmountTooLarge,
        SwapFailure::Unexpected(_) => return None,
    })
}

fn named_liquidity_failure<S: Store>(
    failure: &LiquidityFailure,
    names: &Names<'_, S>,
    liquidity: Option<u128>,
) -> Option<api::LiquidityFailure> {
    use api::LiquidityFailure as Wire;
    Some(match failure {
        LiquidityFailure::DeadlinePassed { deadline, now } => Wire::DeadlinePassed {
            deadline: *deadline,
            now: *now,
        },
        LiquidityFailure::Paused(switch) => Wire::Paused(pause_switch_to_wire(*switch)),
        LiquidityFailure::TokenPaused(token) => Wire::TokenPaused {
            token: names.ledger(*token)?,
        },
        LiquidityFailure::AmountZero => Wire::AmountZero,
        LiquidityFailure::PoolNotInitialized(pool) => Wire::PoolNotInitialized {
            pool: names.pool(*pool)?,
        },
        LiquidityFailure::TicksMisordered {
            tick_lower,
            tick_upper,
        } => Wire::TicksMisordered {
            tick_lower: *tick_lower,
            tick_upper: *tick_upper,
        },
        LiquidityFailure::TickLowerOutOfBounds { tick_lower } => Wire::TickLowerOutOfBounds {
            tick_lower: *tick_lower,
        },
        LiquidityFailure::TickUpperOutOfBounds { tick_upper } => Wire::TickUpperOutOfBounds {
            tick_upper: *tick_upper,
        },
        LiquidityFailure::TickMisaligned { tick, tick_spacing } => Wire::TickMisaligned {
            tick: *tick,
            tick_spacing: *tick_spacing,
        },
        LiquidityFailure::ZeroLiquidity => Wire::ZeroLiquidity,
        LiquidityFailure::PriceSlippageCheck {
            amount0,
            amount1,
            amount0_min,
            amount1_min,
        } => Wire::PriceSlippageCheck {
            amount0: nat_from_u128(*amount0),
            amount1: nat_from_u128(*amount1),
            amount0_min: nat_from_u128(*amount0_min),
            amount1_min: nat_from_u128(*amount1_min),
        },
        LiquidityFailure::TickLiquidityOverflow { tick } => {
            Wire::TickLiquidityOverflow { tick: *tick }
        }
        LiquidityFailure::InsufficientDexBalance {
            token,
            balance,
            required,
        } => Wire::InsufficientDexBalance {
            token: names.ledger(*token)?,
            balance: nat_from_u128(*balance),
            required: nat_from_u128(*required),
        },
        LiquidityFailure::PositionNotFound(position) => Wire::PositionNotFound {
            position_id: position.0,
        },
        LiquidityFailure::NotOwner { position, owner } => Wire::NotOwner {
            position_id: position.0,
            owner: account_to_wire(owner),
        },
        LiquidityFailure::LiquidityAboveOwned { owned } => Wire::LiquidityAboveOwned {
            liquidity: nat_from_u128(liquidity?),
            owned: nat_from_u128(*owned),
        },
        LiquidityFailure::NothingToCollect(position) => Wire::NothingToCollect {
            position_id: position.0,
        },
        LiquidityFailure::ReserveShortfall(pool) => Wire::NotEnoughLiquidity {
            pool: names.reserve_shortfall(*pool)?,
        },
        LiquidityFailure::AmountTooLarge => Wire::AmountTooLarge,
        LiquidityFailure::Unexpected(_) => return None,
    })
}

fn named_create_pool_failure<S: Store>(
    failure: &CreatePoolFailure,
    names: &Names<'_, S>,
) -> Option<CreatePoolError> {
    use api::create_pool::CreatePoolError as Wire;
    Some(match failure {
        CreatePoolFailure::Paused(switch) => Wire::Paused(pause_switch_to_wire(*switch)),
        CreatePoolFailure::TokensOutOfOrderOrEqual { token0, token1 } => {
            Wire::TokensOutOfOrderOrEqual {
                token0: *token0,
                token1: *token1,
            }
        }
        CreatePoolFailure::TokenNotApproved(token) => Wire::TokenNotApproved { token: *token },
        CreatePoolFailure::TokenPaused(token) => Wire::TokenPaused {
            token: names.ledger(*token)?,
        },
        CreatePoolFailure::FeeTierNotFound(fee) => Wire::FeeTierNotFound { fee: *fee },
        CreatePoolFailure::PoolAlreadyInitialized { pool_id } => {
            Wire::PoolAlreadyInitialized { pool_id: pool_id.0 }
        }
        CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96 } => Wire::InvalidSqrtPrice {
            sqrt_price_x96: nat_from_u256(*sqrt_price_x96),
        },
        CreatePoolFailure::Unexpected(_) => return None,
    })
}
