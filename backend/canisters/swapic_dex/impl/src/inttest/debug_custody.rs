use candid::{CandidType, Nat, Principal};
use ic_cdk::query;
use serde::Deserialize;
use swapic_dex_api_canister::Account as WireAccount;
use swapic_dex_core::store::Store;

use crate::custody;
use crate::state::read_state;
use crate::wire::{account_to_wire, nat_from_u128};

/// A deposit call whose answer is not saved yet.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct DebugWaitingDeposit {
    pub attempt: u64,
    pub token: Principal,
    pub from: WireAccount,
    pub amount: Nat,
    pub sent_at: u64,
}

/// What custody keeps outside the books.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct DebugCustody {
    /// When the settle timer runs next, if it is scheduled.
    pub timer_at: Option<u64>,
    /// The open transfers of each token: journal records that are not Stuck, and waiting
    /// deposits. A Stuck record holds no room, so it is not counted.
    pub open: Vec<(Principal, u32)>,
    pub waiting: Vec<DebugWaitingDeposit>,
}

/// The settle timer, the open transfer counts and the waiting deposit calls, for the
/// integration tests: the solvency check counts waiting deposits as open.
#[query(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_custody() -> DebugCustody {
    let snapshot = custody::snapshot();
    read_state(|state| {
        let ledger = |token| state.store.token(token).map(|info| info.ledger);
        DebugCustody {
            timer_at: snapshot.timer_at,
            open: snapshot
                .open
                .iter()
                .filter_map(|(token, count)| Some((ledger(*token)?, *count)))
                .collect(),
            waiting: snapshot
                .waiting
                .iter()
                .filter_map(|(attempt, entry)| {
                    Some(DebugWaitingDeposit {
                        attempt: *attempt,
                        token: ledger(entry.call.token)?,
                        from: account_to_wire(&entry.call.from),
                        amount: nat_from_u128(entry.call.amount),
                        sent_at: entry.sent_at,
                    })
                })
                .collect(),
        }
    })
}
