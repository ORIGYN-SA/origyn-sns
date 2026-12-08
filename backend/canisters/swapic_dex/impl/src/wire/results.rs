//! Core refusals as their public errors. This is the one place where a core result gets
//! its public name, so every endpoint names the same refusal the same way.

use swapic_dex_api_canister as api;
use swapic_dex_core::route::{RouteError, MAX_HOPS};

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
