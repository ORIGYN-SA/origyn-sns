//! Creating pools, and finding a pool by its key.

use alloy_primitives::U256;
use candid::Principal;

use super::{paused, paused_token, Commit, Unexpected};
use crate::events::EventKind;
use crate::pool::{self, PoolError};
use crate::store::{Overlay, Store};
use crate::types::{PauseSwitch, PoolId, PoolKey, PoolState, TokenId};

/// A new pool between two approved tokens, at a starting price (token1 per token0, Q64.96).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatePoolArgs {
    pub token0: Principal,
    pub token1: Principal,
    /// The fee tier in pips.
    pub fee: u32,
    pub sqrt_price_x96: U256,
}

/// Why `create_pool` refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreatePoolFailure {
    Paused(PauseSwitch),
    /// `token0` must sort before `token1`. A key is never re-sorted, because amount0 and
    /// amount1 would swap meaning.
    TokensOutOfOrderOrEqual {
        token0: Principal,
        token1: Principal,
    },
    TokenNotApproved(Principal),
    TokenPaused(TokenId),
    FeeTierNotFound(u32),
    PoolAlreadyInitialized {
        pool_id: PoolId,
    },
    /// The starting price is outside `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`.
    InvalidSqrtPrice {
        sqrt_price_x96: U256,
    },
    Unexpected(Box<Unexpected>),
}

/// The pool `create_pool` wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolCreated {
    pub pool: PoolId,
    pub state: PoolState,
}

impl PoolCreated {
    /// The payload of the `PoolCreated` event; its caller is the creator.
    pub fn kind(&self) -> EventKind {
        EventKind::PoolCreated {
            pool: self.pool,
            token0: self.state.token0,
            token1: self.state.token1,
            fee: self.state.fee,
            tick_spacing: self.state.tick_spacing,
            sqrt_price_x96: self.state.sqrt_price_x96,
            tick: self.state.tick,
        }
    }
}

/// Creates a pool. Anyone may, while adding liquidity is not paused, between two approved
/// tokens that are not paused, on an existing fee tier, at a price within
/// `[MIN_SQRT_PRICE, MAX_SQRT_PRICE)`. One pool per key, so the number of pools stays bounded
/// by the approved tokens times the tiers. The pool records `commit.event` as its creation.
pub fn create_pool<S: Store>(
    ov: &mut Overlay<'_, S>,
    args: &CreatePoolArgs,
    commit: Commit,
) -> Result<PoolCreated, CreatePoolFailure> {
    let config = ov.config();
    if let Some(switch) = paused(&config, [Some(PauseSwitch::AddLiquidity)]) {
        return Err(CreatePoolFailure::Paused(switch));
    }
    let (token0, token1) = approved_pair(ov, args.token0, args.token1)?;
    if let Some(token) = paused_token(ov, &[token0, token1])? {
        return Err(CreatePoolFailure::TokenPaused(token));
    }
    let tier = config
        .fee_tier(args.fee)
        .ok_or(CreatePoolFailure::FeeTierNotFound(args.fee))?;
    let key = PoolKey {
        token0,
        token1,
        fee: tier.fee,
    };
    if let Some(pool_id) = ov.pool_by_key(&key) {
        return Err(CreatePoolFailure::PoolAlreadyInitialized { pool_id });
    }
    let state = pool::initialize(key, tier.tick_spacing, args.sqrt_price_x96, commit.event)?;
    let id = ov.alloc_pool_id().map_err(Unexpected::Overlay)?;
    ov.set_pool(id, state);
    Ok(PoolCreated { pool: id, state })
}

impl From<Unexpected> for CreatePoolFailure {
    fn from(error: Unexpected) -> Self {
        Self::Unexpected(Box::new(error))
    }
}

impl From<PoolError> for CreatePoolFailure {
    fn from(error: PoolError) -> Self {
        match error {
            PoolError::InvalidSqrtPrice { sqrt_price_x96 } => {
                Self::InvalidSqrtPrice { sqrt_price_x96 }
            }
            error => Self::Unexpected(Box::new(Unexpected::Pool(error))),
        }
    }
}

/// Why two ledgers are not a pool's pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairFailure {
    TokensOutOfOrderOrEqual {
        token0: Principal,
        token1: Principal,
    },
    TokenNotApproved(Principal),
}

impl From<PairFailure> for CreatePoolFailure {
    fn from(failure: PairFailure) -> Self {
        match failure {
            PairFailure::TokensOutOfOrderOrEqual { token0, token1 } => {
                Self::TokensOutOfOrderOrEqual { token0, token1 }
            }
            PairFailure::TokenNotApproved(ledger) => Self::TokenNotApproved(ledger),
        }
    }
}

impl From<PairFailure> for PoolKeyFailure {
    fn from(failure: PairFailure) -> Self {
        match failure {
            PairFailure::TokensOutOfOrderOrEqual { token0, token1 } => {
                Self::TokensOutOfOrderOrEqual { token0, token1 }
            }
            PairFailure::TokenNotApproved(ledger) => Self::TokenNotApproved(ledger),
        }
    }
}

/// The ids of two different approved tokens given in pool order (Uniswap v4's
/// `CurrenciesOutOfOrderOrEqual` check).
fn approved_pair<S: Store>(
    store: &S,
    token0: Principal,
    token1: Principal,
) -> Result<(TokenId, TokenId), PairFailure> {
    if token0 >= token1 {
        return Err(PairFailure::TokensOutOfOrderOrEqual { token0, token1 });
    }
    let id0 = store
        .token_by_ledger(&token0)
        .ok_or(PairFailure::TokenNotApproved(token0))?;
    let id1 = store
        .token_by_ledger(&token1)
        .ok_or(PairFailure::TokenNotApproved(token1))?;
    Ok((id0, id1))
}

/// Why a key names no pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolKeyFailure {
    TokensOutOfOrderOrEqual {
        token0: Principal,
        token1: Principal,
    },
    TokenNotApproved(Principal),
    PoolNotInitialized,
}

/// The pool a key names, for calls that take a key. An unsorted key is refused, never
/// re-sorted.
pub fn pool_for_key<S: Store>(
    store: &S,
    token0: Principal,
    token1: Principal,
    fee: u32,
) -> Result<PoolId, PoolKeyFailure> {
    let (id0, id1) = approved_pair(store, token0, token1)?;
    let tier = store
        .config()
        .fee_tier(fee)
        .ok_or(PoolKeyFailure::PoolNotInitialized)?;
    let key = PoolKey {
        token0: id0,
        token1: id1,
        fee: tier.fee,
    };
    store
        .pool_by_key(&key)
        .ok_or(PoolKeyFailure::PoolNotInitialized)
}
