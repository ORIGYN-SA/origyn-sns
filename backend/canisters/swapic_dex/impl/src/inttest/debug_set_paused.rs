use candid::{CandidType, Principal};
use ic_cdk::update;
use serde::Deserialize;
pub use swapic_dex_api_canister::PauseState as DebugPauseState;
use swapic_dex_core::events::{EventKind, PauseBy, TokenPauseBy};
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{Config, PauseState};

use crate::env::IcEnv;
use crate::state::mutate_state;

/// Sets the five pause switches as the SNS would, for the custody tests.
#[update(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_set_paused(paused: DebugPauseState) -> Result<(), String> {
    let paused = PauseState {
        swaps: paused.swaps,
        add_liquidity: paused.add_liquidity,
        remove_liquidity: paused.remove_liquidity,
        deposits: paused.deposits,
        withdrawals: paused.withdrawals,
    };
    mutate_state(|state| {
        let config = state.store.config();
        let mut overlay = Overlay::new(&state.store);
        overlay.set_config(Config { paused, ..config });
        let kind = EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused,
        };
        let changes = overlay.into_changes();
        state
            .commit(&IcEnv, kind, changes)
            .map(|_| ())
            .map_err(|error| format!("{error:?}"))
    })
}

/// One token to pause or resume.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct DebugSetTokenPausedArgs {
    pub ledger: Principal,
    pub paused: bool,
}

/// Pauses or resumes one token as the SNS would, for the custody tests.
#[update(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_set_token_paused(args: DebugSetTokenPausedArgs) -> Result<(), String> {
    let DebugSetTokenPausedArgs { ledger, paused } = args;
    mutate_state(|state| {
        let id = state
            .store
            .token_by_ledger(&ledger)
            .ok_or("the ledger is not approved")?;
        let token = state.store.token(id).ok_or("the token has no row")?;
        let mut overlay = Overlay::new(&state.store);
        overlay.set_token(id, token.with_pause(paused.then_some(TokenPauseBy::Sns)));
        let kind = EventKind::TokenPauseChanged {
            token: id,
            paused,
            by: TokenPauseBy::Sns,
        };
        let changes = overlay.into_changes();
        state
            .commit(&IcEnv, kind, changes)
            .map(|_| ())
            .map_err(|error| format!("{error:?}"))
    })
}
