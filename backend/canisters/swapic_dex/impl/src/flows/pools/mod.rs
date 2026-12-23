//! The `create_pool` call: anyone but the anonymous principal creates a pool between two
//! approved tokens while adding liquidity is on and the event log has room beyond its exit
//! share. It calls no other canister: one commit of `PoolCreated`, whose caller is the
//! creator.

use swapic_dex_api_canister::create_pool::{
    CreatePoolArgs, CreatePoolError, Response as CreatePoolResponse,
};
use swapic_dex_core::ops;
use swapic_dex_core::store::Overlay;

use super::checks::check_create_pool;
use super::{check_entry_room, commit_failure, next_commit};
use crate::custody::Custody;
use crate::env::Env;
use crate::guards::reject_anonymous;
use crate::ledger::LedgerClient;
use crate::state::read_state;
use crate::views::pool_view;
use crate::wire::{create_pool_failure, internal_error};

/// The `create_pool` method.
pub fn create_pool<E, L>(custody: &Custody<E, L>, args: &CreatePoolArgs) -> CreatePoolResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    reject_anonymous(custody.env().caller())?;
    let pool_args = check_create_pool(args)?;
    let commit = next_commit(custody);
    // The reply is read from the overlay before the commit, so nothing fails after it.
    let (kind, view, changes) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let created = ops::create_pool(&mut overlay, &pool_args, commit)
            .map_err(|failure| create_pool_failure(failure, &state.store))?;
        let view = pool_view(created.pool, &created.state, &overlay).ok_or_else(|| {
            internal_error::<CreatePoolError>(&("the new pool has no view", created))
        })?;
        Ok::<_, CreatePoolError>((created.kind(), view, overlay.into_changes()))
    })?;
    check_entry_room::<CreatePoolError>()?;
    custody
        .commit(kind, changes)
        .map_err(|error| commit_failure::<CreatePoolError>(&error))?;
    Ok(view)
}

#[cfg(test)]
mod tests;
