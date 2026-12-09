//! Stuck records settled by an SNS upgrade. The proposal names each record and whether the
//! ledger executed it, as voters checked on the ledger by the record's memo. Only Stuck
//! records can be named; any other name refuses the whole upgrade, so the old code keeps
//! running.

use std::collections::BTreeSet;

use ic_stable_structures::Memory;
use swapic_dex_api_canister::TransferResolution;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::{TransferRecord, TransferState};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{BuildVersion, TransferId};

use super::books::{closing_changes, NotClosed};
use crate::env::Env;
use crate::state::{CommitError, State};
use crate::wire::u128_from_nat;

/// Resolutions one upgrade may carry.
pub const MAX_RESOLUTIONS: usize = 100;

/// Why an upgrade's resolutions were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Settles each checked record in its own commit (event TransferResolved): an executed
/// deposit credits its payer and an executed withdrawal just closes; a withdrawal that did
/// not execute gives `amount + fee` back to its owner and a deposit that did not just closes.
/// An error leaves earlier commits written: the upgrade then traps and the IC undoes them.
pub fn resolve_transfers<M: Memory>(
    state: &mut State<M>,
    env: &impl Env,
    resolved: Vec<Resolved>,
    version: BuildVersion,
) -> Result<(), ResolveError> {
    for Resolved {
        record,
        executed,
        block_index,
    } in resolved
    {
        let transfer_id = record.id.0;
        let changes =
            closing_changes(&state.store, &record, executed).map_err(|failure| match failure {
                NotClosed::Changed => ResolveError::NotFound { transfer_id },
                NotClosed::CreditOverflow => ResolveError::CreditOverflow { transfer_id },
            })?;
        let kind = EventKind::TransferResolved {
            transfer: record.id,
            executed,
            block_index,
            version,
        };
        state
            .commit(env, kind, changes)
            .map_err(ResolveError::Commit)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
