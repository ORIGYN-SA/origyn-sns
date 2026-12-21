//! Stuck records settled by an SNS upgrade. The proposal names each record and whether the
//! ledger executed it, as voters checked on the ledger by the record's memo. Only Stuck
//! records can be named; any other name refuses the whole upgrade, so the old code keeps
//! running. A record settles as it would had the ledger answered the settle timer: one rule
//! for each outcome, whoever learns it.

use std::collections::BTreeSet;

use ic_stable_structures::Memory;
use swapic_dex_api_canister::TransferResolution;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::{TransferRecord, TransferState};
use swapic_dex_core::ops::{Commit, DepositFailure};
use swapic_dex_core::store::{Changes, Store};
use swapic_dex_core::types::{BuildVersion, EventId, TransferId};

use super::books::{closing_changes, settle_changes, NotClosed, SettledChanges};
use crate::env::Env;
use crate::state::{CommitError, State};
use crate::wire::u128_from_nat;

/// Resolutions one upgrade may carry: as many of the largest kind (an executed swap deposit
/// sent back to its wallet) as fit the room the event log keeps for upgrades, after the
/// largest `Upgraded` event. So an upgrade lands on a full log with every resolution it
/// carries (test `the_largest_upgrade_fits_the_room_the_log_keeps_for_upgrades`).
pub const MAX_RESOLUTIONS: usize = 97;

/// Why an upgrade's resolutions were refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    TooMany {
        count: usize,
    },
    NotFound {
        transfer_id: u64,
    },
    /// Only a Stuck record can be resolved; the DEX settles the others itself.
    NotStuck {
        transfer_id: u64,
    },
    Repeated {
        transfer_id: u64,
    },
    /// An executed transfer names the ledger block that holds it.
    BlockIndexRequired {
        transfer_id: u64,
    },
    BlockIndexWithoutExecution {
        transfer_id: u64,
    },
    BlockIndexTooLarge {
        transfer_id: u64,
    },
    /// The credit the resolution gives does not fit 128 bits.
    CreditOverflow {
        transfer_id: u64,
    },
    /// The core rule refused to settle the executed deposit.
    Deposit {
        transfer_id: u64,
        failure: DepositFailure,
    },
    Commit(CommitError),
}

/// One checked resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    record: TransferRecord,
    executed: bool,
    block_index: Option<u128>,
}

/// Checks every resolution before anything is written: at most `MAX_RESOLUTIONS`, each
/// naming a different Stuck record, with a block index exactly when it executed.
pub fn check_resolutions(
    store: &impl Store,
    resolutions: &[TransferResolution],
) -> Result<Vec<Resolved>, ResolveError> {
    if resolutions.len() > MAX_RESOLUTIONS {
        return Err(ResolveError::TooMany {
            count: resolutions.len(),
        });
    }
    let mut seen = BTreeSet::new();
    resolutions
        .iter()
        .map(|resolution| {
            let transfer_id = resolution.transfer_id;
            let record = store
                .transfer(TransferId(transfer_id))
                .ok_or(ResolveError::NotFound { transfer_id })?;
            if !matches!(record.state, TransferState::Stuck { .. }) {
                return Err(ResolveError::NotStuck { transfer_id });
            }
            if !seen.insert(transfer_id) {
                return Err(ResolveError::Repeated { transfer_id });
            }
            let block_index = match (resolution.executed, &resolution.block_index) {
                (true, None) => return Err(ResolveError::BlockIndexRequired { transfer_id }),
                (false, Some(_)) => {
                    return Err(ResolveError::BlockIndexWithoutExecution { transfer_id })
                }
                (true, Some(block)) => Some(
                    u128_from_nat(block).ok_or(ResolveError::BlockIndexTooLarge { transfer_id })?,
                ),
                (false, None) => None,
            };
            Ok(Resolved {
                record,
                executed: resolution.executed,
                block_index,
            })
        })
        .collect()
}

/// Settles each checked record. A withdrawal, or a deposit that did not execute, settles in
/// one commit (event TransferResolved): a withdrawal that did not execute gives `amount +
/// fee` back to its owner, and the others just close. An executed deposit settles as the
/// settle timer settles one, by the core rule (`ops::settle_deposit`): its resolution is
/// logged first (TransferResolved, which changes nothing), then its own commit credits a
/// `deposit` call's tokens to the payer (TransferSettled) or sends the deposit of a swap or a
/// liquidity call, long ended, back to its wallet (DepositRefunded with LateSettle). Returns
/// those refund withdrawals, committed and not sent yet: an upgrade cannot call a ledger, so
/// they go out once it has finished (`restore`). An error leaves earlier commits written: the
/// upgrade then traps and the IC undoes them.
pub fn resolve_transfers<M: Memory>(
    state: &mut State<M>,
    env: &impl Env,
    resolved: Vec<Resolved>,
    version: BuildVersion,
) -> Result<Vec<TransferId>, ResolveError> {
    let mut refunds = Vec::new();
    for Resolved {
        record,
        executed,
        block_index,
    } in resolved
    {
        let transfer_id = record.id.0;
        let kind = EventKind::TransferResolved {
            transfer: record.id,
            executed,
            block_index,
            version,
        };
        let executed_deposit = block_index.filter(|_| !record.is_withdrawal());
        let Some(block_index) = executed_deposit else {
            let changes = closing_changes(&state.store, &record, executed)
                .map_err(|failure| not_closed(failure, transfer_id))?;
            state
                .commit(env, kind, changes)
                .map_err(ResolveError::Commit)?;
            continue;
        };
        let settled = settle_resolved(state, env, &record, block_index)?;
        state
            .commit(env, kind, Changes::default())
            .map_err(ResolveError::Commit)?;
        state
            .commit(env, settled.kind, settled.changes)
            .map_err(ResolveError::Commit)?;
        refunds.extend(settled.refund.map(|refund| refund.id));
    }
    Ok(refunds)
}

/// The refusal of a resolution whose record did not close.
fn not_closed(failure: NotClosed, transfer_id: u64) -> ResolveError {
    match failure {
        NotClosed::Changed => ResolveError::NotFound { transfer_id },
        NotClosed::CreditOverflow => ResolveError::CreditOverflow { transfer_id },
    }
}

/// The settlement of the executed deposit `record` by the core rule, for the commit that
/// follows its TransferResolved event.
fn settle_resolved<M: Memory>(
    state: &State<M>,
    env: &impl Env,
    record: &TransferRecord,
    block_index: u128,
) -> Result<SettledChanges, ResolveError> {
    let transfer_id = record.id.0;
    let commit = Commit {
        now: env.now(),
        event: EventId(state.log.len().saturating_add(1)),
    };
    settle_changes(&state.store, record, block_index, false, commit)
        .ok_or(ResolveError::NotFound { transfer_id })?
        .map_err(|failure| match failure {
            DepositFailure::AmountTooLarge => ResolveError::CreditOverflow { transfer_id },
            failure => ResolveError::Deposit {
                transfer_id,
                failure,
            },
        })
}

#[cfg(test)]
mod tests;
