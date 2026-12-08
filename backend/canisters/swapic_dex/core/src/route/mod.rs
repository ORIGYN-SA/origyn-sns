//! Route validation: a requested path into a `ValidatedRoute`.
//!
//! One validator serves swaps, quotes and consent texts, so what a user is shown, what a
//! quote prices and what a swap runs are the same route.

use candid::Principal;
use minicbor::{Decode, Encode};

use crate::store::Store;
use crate::types::{PoolId, PoolKey, TokenId};

/// The most hops a route may have.
pub const MAX_HOPS: usize = 4;

/// Which amount of a swap is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum SwapMode {
    /// The input amount is fixed; the output must reach a minimum.
    #[n(0)]
    ExactInput,
    /// The output amount is fixed; the input must stay under a maximum.
    #[n(1)]
    ExactOutput,
}

/// One entry of a route path: a token named by its ledger, and the fee tier of the hop's
/// pool in pips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PathKey {
    pub intermediary_token: Principal,
    pub fee: u32,
}

/// A route as a caller gives it. Both paths list the hops in swap order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RouteRequest {
    /// Each path entry names its hop's output token, so the tokens are `token_in`, then
    /// every path token.
    ExactInput {
        token_in: Principal,
        path: Vec<PathKey>,
    },
    /// Each path entry names its hop's input token, so the tokens are every path token,
    /// then `token_out`.
    ExactOutput {
        token_out: Principal,
        path: Vec<PathKey>,
    },
}

/// Why a route is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    EmptyPath,
    TooManyHops {
        hops: usize,
    },
    TokenNotApproved(Principal),
    /// A token appears twice in the route. This refuses loops and any pool used twice.
    RepeatedToken(Principal),
    FeeTierNotFound {
        fee: u32,
    },
    /// No pool between the two tokens with this fee. The tokens are in pool order.
    PoolNotFound {
        token0: Principal,
        token1: Principal,
        fee: u32,
    },
}

/// One hop of a validated route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hop {
    pub pool: PoolId,
    /// True when the hop sells the pool's token0.
    pub zero_for_one: bool,
    pub token_in: TokenId,
    pub token_out: TokenId,
}

/// A route that passed every check. Only `validate` builds one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ValidatedRoute {
    mode: SwapMode,
    token_in: TokenId,
    token_out: TokenId,
    tokens: Vec<TokenId>,
    hops: Vec<Hop>,
}

impl ValidatedRoute {
    pub fn mode(&self) -> SwapMode {
        self.mode
    }

    /// The first token of the route.
    pub fn token_in(&self) -> TokenId {
        self.token_in
    }

    /// The last token of the route.
    pub fn token_out(&self) -> TokenId {
        self.token_out
    }

    /// Every token of the route in swap order, all different.
    pub fn tokens(&self) -> &[TokenId] {
        &self.tokens
    }

    /// The hops in swap order.
    pub fn hops(&self) -> &[Hop] {
        &self.hops
    }
}

impl RouteRequest {
    pub fn mode(&self) -> SwapMode {
        match self {
            Self::ExactInput { .. } => SwapMode::ExactInput,
            Self::ExactOutput { .. } => SwapMode::ExactOutput,
        }
    }

    pub fn path(&self) -> &[PathKey] {
        match self {
            Self::ExactInput { path, .. } | Self::ExactOutput { path, .. } => path,
        }
    }

    /// Every token of the route in swap order, with the end token the caller named.
    fn ledgers(&self) -> Vec<Principal> {
        let path = self.path().iter().map(|key| key.intermediary_token);
        match self {
            Self::ExactInput { token_in, .. } => std::iter::once(*token_in).chain(path).collect(),
            Self::ExactOutput { token_out, .. } => {
                path.chain(std::iter::once(*token_out)).collect()
            }
        }
    }
}

/// Checks a route against the store: 1 to `MAX_HOPS` hops, every token approved and
/// different, every fee an existing tier and every pool existing. Pool liquidity is not
/// checked here; the engine decides.
pub fn validate<S: Store>(request: &RouteRequest, store: &S) -> Result<ValidatedRoute, RouteError> {
    let hops = request.path().len();
    if hops == 0 {
        return Err(RouteError::EmptyPath);
    }
    if hops > MAX_HOPS {
        return Err(RouteError::TooManyHops { hops });
    }
    let ledgers = request.ledgers();
    let tokens = ledgers
        .iter()
        .map(|ledger| {
            store
                .token_by_ledger(ledger)
                .ok_or(RouteError::TokenNotApproved(*ledger))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(repeated) = first_repeat(&ledgers) {
        return Err(RouteError::RepeatedToken(repeated));
    }
    let named: Vec<(TokenId, Principal)> = tokens
        .iter()
        .copied()
        .zip(ledgers.iter().copied())
        .collect();
    let built = named
        .iter()
        .zip(named.iter().skip(1))
        .zip(request.path())
        .map(|((input, output), key)| hop(store, *input, *output, key.fee))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ValidatedRoute {
        mode: request.mode(),
        token_in: *tokens.first().ok_or(RouteError::EmptyPath)?,
        token_out: *tokens.last().ok_or(RouteError::EmptyPath)?,
        tokens,
        hops: built,
    })
}

/// The first ledger that appears twice.
fn first_repeat(ledgers: &[Principal]) -> Option<Principal> {
    ledgers
        .iter()
        .enumerate()
        .find(|(i, ledger)| ledgers.iter().take(*i).any(|earlier| earlier == *ledger))
        .map(|(_, ledger)| *ledger)
}

/// The hop from `input` to `output` through their pool with fee `pips`.
fn hop<S: Store>(
    store: &S,
    input: (TokenId, Principal),
    output: (TokenId, Principal),
    pips: u32,
) -> Result<Hop, RouteError> {
    let tier = store
        .config()
        .fee_tier(pips)
        .ok_or(RouteError::FeeTierNotFound { fee: pips })?;
    // The tokens are different, so a key always exists; the error only keeps this total.
    let key =
        PoolKey::sorted(input, output, tier.fee).map_err(|_| RouteError::RepeatedToken(input.1))?;
    let (token0, token1) = if key.token0 == input.0 {
        (input.1, output.1)
    } else {
        (output.1, input.1)
    };
    let pool = store.pool_by_key(&key).ok_or(RouteError::PoolNotFound {
        token0,
        token1,
        fee: pips,
    })?;
    Ok(Hop {
        pool,
        zero_for_one: key.token0 == input.0,
        token_in: input.0,
        token_out: output.0,
    })
}

#[cfg(test)]
mod tests;
