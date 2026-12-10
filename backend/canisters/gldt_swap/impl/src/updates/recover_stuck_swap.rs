use crate::guards::reject_anonymous_caller;
use crate::jobs::manage_token_supply::end_abandoned_swaps;
use crate::jobs::settle_swaps::{settle_one, IcSettleIo, SettleError};
use crate::model::settlement::{Attempt, RECOVER_SPACING_NANOS};
use crate::state::{read_state, RuntimeState};
use candid::Principal;
pub use gldt_swap_api_canister::recover_stuck_swap::{
    Args as RecoverStuckSwapArgs, RecoverSwapError, Response as RecoverStuckSwapResponse,
};
use ic_cdk::api::msg_caller;
use ic_cdk::update;
use utils::env::Environment;

/// Tries now to settle a failed swap of the caller's that is not settled: a forward swap gets
/// its NFT back, a reverse swap its GLDT, less the swap fee. The settlement job tries every
/// such swap each hour; this is the same attempt, on demand. The swap's user or an authorized
/// principal may call it, at most once every 10 minutes per swap.
#[update(guard = "crate::guards::small_arg", guard = "reject_anonymous_caller")]
async fn recover_stuck_swap(index: RecoverStuckSwapArgs) -> RecoverStuckSwapResponse {
    let _span = tracing::info_span!("RECOVER_STUCK_SWAP").entered();
    let caller = msg_caller();
    // a swap a trapped call left active becomes a failed swap this can settle
    end_abandoned_swaps();
    read_state(|s| may_recover(s, &index, caller))?;
    settle_one(&IcSettleIo, &index, Attempt::Recover)
        .await
        .map_err(|e| match e {
            SettleError::NoSwap => RecoverSwapError::NoSwapExists,
            SettleError::NotStuck => RecoverSwapError::SwapIsNotStuck,
            SettleError::Manual(reason) => RecoverSwapError::NeedsManualCheck(reason),
            SettleError::InProgress => RecoverSwapError::InProgress,
            SettleError::AttemptFailed(reason) => RecoverSwapError::AttemptFailed(reason),
        })
}

fn may_recover(
    s: &RuntimeState,
    index: &RecoverStuckSwapArgs,
    caller: Principal,
) -> Result<(), RecoverSwapError> {
    let system = &s.data.swap_system;
    let swap = system
        .failed_swaps
        .get(index)
        .ok_or(RecoverSwapError::NoSwapExists)?;
    if swap.user_account.owner != caller && !s.is_caller_authorized() {
        return Err(RecoverSwapError::NotAllowed);
    }
    let last_attempt = system
        .settlements
        .get(index)
        .and_then(|settlement| settlement.last_attempt_at);
    if let Some(at) = last_attempt {
        let next = at.saturating_add(RECOVER_SPACING_NANOS);
        let now = s.env.now_nanos();
        if now < next {
            return Err(RecoverSwapError::TryAgainLater((next - now) / 1_000_000));
        }
    }
    Ok(())
}
