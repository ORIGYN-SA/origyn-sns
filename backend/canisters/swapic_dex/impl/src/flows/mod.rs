//! The trading calls: `create_pool`, `swap`, `quote`, `quote_many` and the liquidity calls,
//! built on custody's deposits and withdrawals and on core's operations.
//!
//! A call that changes state runs its checks before anything moves, then, when it starts
//! something new, the log's exit share (`check_entry_room`), then the caps, then its wallet
//! deposits, all at once. Then, with no await in between, it runs its core operation on
//! fresh state and makes one commit, which also credits the landed deposits. Its withdrawals
//! go out after that commit. Landed deposits a call cannot use go back in one refund commit.
//! The liquidity add also runs its core operation on a throwaway overlay before its deposits,
//! as the deposit amounts follow from it; a wallet swap deposits what its arguments name and
//! runs the swap only once the deposit landed.

pub mod checks;
mod deliveries;
mod liquidity;
mod pools;
mod quote;
mod swap;
#[cfg(test)]
pub(crate) mod testkit;

use std::fmt::Debug;
use std::num::NonZeroU128;

use candid::Principal;
use swapic_dex_api_canister::open_position::DepositBlock;
use swapic_dex_api_canister::{CommonError, Delivery as WireDelivery};
use swapic_dex_core::events::RefundReason;
use swapic_dex_core::journal::{ErrorText, Purpose};
use swapic_dex_core::ops::Commit;
use swapic_dex_core::types::{Account, TokenId};
use tracing::error;

use crate::custody::{Custody, DepositRequest, LandedDeposit, Opening, Refunds, SaveError};
use crate::env::Env;
use crate::guards::InFlightGuard;
use crate::ledger::LedgerClient;
use crate::state::{read_state, CommitError};
use crate::wire::{internal_error, nat_from_u128};

pub use liquidity::{add_liquidity, collect_fees, open_position, remove_liquidity};
pub use pools::create_pool;
pub use quote::{quote, quote_many};
pub use swap::swap;

/// The time and event number of a commit made now.
fn next_commit<E, L>(custody: &Custody<E, L>) -> Commit
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    Commit {
        now: custody.env().now(),
        event: custody.next_event(),
    }
}

/// Admits a call that opens the transfers `openings` (custody's caps). A call that reaches no
/// ledger never waits, so it needs no admission.
fn admit<E, L>(
    custody: &Custody<E, L>,
    caller: Principal,
    openings: &[Opening],
) -> Result<Option<InFlightGuard>, CommonError>
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    if openings.is_empty() {
        Ok(None)
    } else {
        custody.admit(caller, openings).map(Some)
    }
}

/// Refuses `EventLogNearlyFull` while the event log keeps its last room for exits, for a call
/// that starts something new: a swap, a liquidity add, a pool creation, a partial remove.
/// Checked after the call's own checks and before its caps, so nothing moves; `State::commit`
/// refuses such an event too, should the log fill while the call awaits a deposit.
fn check_entry_room<F: From<CommonError>>() -> Result<(), F> {
    if read_state(|state| state.has_entry_room()) {
        Ok(())
    } else {
        Err(CommonError::EventLogNearlyFull.into())
    }
}

/// The failure of a commit that saved nothing: `EventLogNearlyFull` when the event started
/// something new while the log keeps its last room for exits, otherwise `InternalError`, with
/// an error line in the canister log.
fn commit_failure<F: From<CommonError>>(error: &CommitError) -> F {
    match error {
        CommitError::LogNearlyFull => CommonError::EventLogNearlyFull.into(),
        other => internal_error(other),
    }
}

/// The wallet deposits of a call: `amount` of each token from `from`, zero amounts skipped.
fn deposit_requests(
    from: Account,
    purpose: Purpose,
    amounts: impl IntoIterator<Item = (TokenId, u128)>,
) -> Vec<DepositRequest> {
    amounts
        .into_iter()
        .filter_map(|(token, amount)| {
            let amount = NonZeroU128::new(amount)?;
            Some(DepositRequest {
                token,
                from,
                amount,
                purpose,
            })
        })
        .collect()
}

/// The refund reason of deposits whose call failed with `failure`.
fn operation_failed(failure: &impl Debug) -> RefundReason {
    RefundReason::OperationFailed {
        error: ErrorText::new(&format!("{failure:?}")),
    }
}

/// The landed deposits as a reply names them; `tokens` gives each token's ledger.
fn deposit_blocks(landed: &[LandedDeposit], tokens: &[(TokenId, Principal)]) -> Vec<DepositBlock> {
    landed
        .iter()
        .map(|deposit| {
            let token = deposit.call().token;
            let ledger = tokens.iter().find(|(id, _)| *id == token);
            DepositBlock {
                token: ledger.map_or(Principal::anonymous(), |(_, ledger)| *ledger),
                block_index: nat_from_u128(deposit.block_index()),
            }
        })
        .collect()
}

/// The reply message of landed deposits a call could not save. It is a fixed text: the reply
/// names the blocks in its own fields.
const NOT_SAVED_MESSAGE: &str = "the deposits landed but could not be saved; the settle timer \
                                 sends them back to the wallet when it settles them";

/// The reply message of landed deposits a call could not save, with an error line in the
/// canister log that names the blocks and the cause. They still wait, so the settle timer
/// finds them and settles them.
fn not_saved(blocks: &[DepositBlock], cause: &impl Debug) -> String {
    error!(
        "the deposits {blocks:?} landed but could not be saved ({cause:?}); the settle timer \
         sends them back to the wallet when it settles them"
    );
    NOT_SAVED_MESSAGE.to_string()
}

/// The failure of a commit that saved nothing: `EventLogNearlyFull` when the log kept its last
/// room for exits, whatever else the save error: `InternalError`, with an error line in the
/// canister log. It is the reply's error, and the refund reason of the call's landed
/// deposits. When the settle timer took one of them over first (`NotWaiting`), the reply is
/// `DepositPending` with this error.
fn unsaved_failure<F: From<CommonError>>(error: &SaveError) -> F {
    match error {
        SaveError::Commit(CommitError::LogNearlyFull) => CommonError::EventLogNearlyFull.into(),
        other => internal_error(other),
    }
}

/// Where the landed deposits of a call that could not use them went.
#[derive(Clone, Debug, PartialEq, Eq)]
enum GivenBack {
    /// Sent back to the wallets, or kept in the payers' DEX balances, in order.
    Refunded(Vec<WireDelivery>),
    /// The settle timer took some of them over: their journal records, and where the others
    /// went.
    Pending {
        transfer_ids: Vec<u64>,
        refunds: Vec<WireDelivery>,
    },
    /// The refund could not be saved, with the message already logged. The deposits still
    /// wait, so the settle timer settles them.
    NotSaved(String),
}

/// Gives the landed deposits of a call back in one refund commit; `blocks` names them.
async fn give_back<E, L>(
    custody: &Custody<E, L>,
    purpose: Purpose,
    reason: RefundReason,
    landed: Vec<LandedDeposit>,
    blocks: &[DepositBlock],
) -> GivenBack
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    given_back(
        custody.refund_deposits(purpose, reason, landed).await,
        blocks,
    )
}

/// What `refund_deposits` answered, as a reply tells it.
fn given_back(refunds: Result<Refunds, SaveError>, blocks: &[DepositBlock]) -> GivenBack {
    match refunds {
        Ok(Refunds { deliveries, taken }) if taken.is_empty() => GivenBack::Refunded(deliveries),
        Ok(Refunds { deliveries, taken }) => GivenBack::Pending {
            transfer_ids: taken
                .iter()
                .filter_map(|taken| taken.transfer)
                .map(|id| id.0)
                .collect(),
            refunds: deliveries,
        },
        Err(error) => GivenBack::NotSaved(not_saved(blocks, &error)),
    }
}

#[cfg(test)]
mod tests;
