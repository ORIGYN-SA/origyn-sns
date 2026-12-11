//! The swap log's archive job, every 10 minutes, and its cleanup job, every hour.
//!
//! The ICRC-3 macros' own archive job held the log's lock (`ICRC3_INSTANCE`) across each call
//! to the archive canister. On wasm32 a second lock attempt traps, so while it waited, every
//! swap that logged, the settlement's log of a closed swap, the cleanup job and the log
//! queries trapped. A trap after a swap's mint or burn left the swap to the settlement and to
//! a person (audit finding A1).
//!
//! This job archives one block at a time, and holds the lock only in the steps that read or
//! change the log, never across a call. The archive manager stays in the log; the calls go
//! through a working copy of it, made once per run ([work_copy]):
//!
//! 1. [next_block]: the oldest block, once it is older than the log's time to live. It stays
//!    first in the log, so reads of the log stay right during the call.
//! 2. The working copy puts the block in an archive canister, making a new one when they are
//!    full, as the macros' job did.
//! 3. [record]: what the copy changed (the archive canisters and their block ranges) goes into
//!    the log's manager, and the archived block leaves the log.
//!
//! A run that traps after an await still hands what its copy changed to the log's manager (see
//! [Work]), as the macros' job, which worked on the manager itself, kept it: an archive canister
//! it made is not lost. The block stays in the log, and the next run sends it again. An upgrade
//! through an SNS proposal stops the canister first, which waits for the run's call.
//!
//! One run at a time: a run that finds another one in progress does nothing.

use crate::state::{start_cleanup_job, ICRC3_INSTANCE};
use bity_ic_canister_time::{run_interval, HOUR_IN_MS, MINUTE_IN_MS};
use bity_ic_icrc3::blockchain::archive_canister_manager::ArchiveCanisterManager;
use bity_ic_icrc3::blockchain::blockchain::Blockchain;
use bity_ic_icrc3_archive_api::types::encoded_blocks::EncodedBlock;
use bity_ic_subcanister_manager::{add_canisters_to_fund_manager, SubCanisterManager};
use candid::Principal;
use std::cell::Cell;
use std::time::Duration;
use tracing::{error, info};

const ARCHIVE_INTERVAL_MS: u64 = 10 * MINUTE_IN_MS;
const CLEANUP_INTERVAL_MS: u64 = HOUR_IN_MS;

thread_local! {
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

/// Starts the archive job and the cleanup job of the macros, which holds the lock only while
/// it runs, with no call.
pub fn start_jobs() {
    run_interval(Duration::from_millis(ARCHIVE_INTERVAL_MS), || {
        ic_cdk::futures::spawn(archive_blocks())
    });
    start_cleanup_job(CLEANUP_INTERVAL_MS);
}

/// Marks a run in progress. Released on drop, also when the run traps after an await.
struct Run;

impl Run {
    fn new() -> Option<Run> {
        if RUNNING.with(|running| running.replace(true)) {
            // no `Run` is made here: one dropped would clear the mark of the run in progress
            None
        } else {
            Some(Run)
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        RUNNING.with(|running| running.set(false));
    }
}

async fn archive_blocks() {
    let Some(_run) = Run::new() else {
        info!("an archive run is in progress, skipping");
        return;
    };
    let now = ic_cdk::api::time() as u128;
    let Some(mut work) = with_blockchain(|chain| {
        next_block(chain, now)?;
        let manager = chain.archive_canister_manager.read().ok()?;
        Some(Work(work_copy(&manager)))
    })
    .flatten() else {
        return;
    };
    let mut archived = 0u64;
    while let Some((block_id, block)) = with_blockchain(|chain| next_block(chain, now)).flatten() {
        let result = work.0.insert_block(block_id, block.clone()).await;
        if let Err(e) = &result {
            error!(block = block_id, "the block was not archived: {e}");
        }
        let left =
            with_blockchain(|chain| record(chain, &work.0, block_id, &block, result.is_ok()))
                .unwrap_or(false);
        if !left {
            break;
        }
        archived += 1;
    }
    if archived > 0 {
        info!(archived, "swap log blocks archived");
    }
}

/// The working copy of a run. When it drops, at the end of the run or when the run traps
/// after an await, what it changed goes into the log's manager.
struct Work(ArchiveCanisterManager);

impl Drop for Work {
    fn drop(&mut self) {
        // Memory writes only. After a trap this runs in the cleanup step, which must not trap
        // itself: that would also undo the end of the run's mark. So an archive canister kept
        // here does not join the fund manager, as none does again after an upgrade (the fund
        // manager is not kept across one).
        with_blockchain(|chain| merge_into(chain, &self.0, false));
    }
}

/// Runs `f` on the log's blockchain, under its lock, with no await. `None` before the log is
/// set up.
fn with_blockchain<R>(f: impl FnOnce(&mut Blockchain) -> R) -> Option<R> {
    // no one holds the lock across an await, so it is free here
    let mut lock = ICRC3_INSTANCE.write().ok()?;
    lock.as_mut().map(|icrc3| f(&mut icrc3.blockchain))
}

/// Whether a block logged at `timestamp` is due to be archived at `now`.
fn due(timestamp: u128, ttl_nanos: u128, now: u128) -> bool {
    timestamp.saturating_add(ttl_nanos) < now
}

/// Step 1: the oldest block and its id, if it is due. It stays in the log.
fn next_block(chain: &Blockchain, now: u128) -> Option<(u64, EncodedBlock)> {
    let (timestamp, block) = chain.local_transactions.front()?;
    due(
        *timestamp,
        chain.ttl_for_non_archived_transactions.as_nanos(),
        now,
    )
    .then(|| (chain.chain_length, block.clone()))
}

/// Step 3: what `work` changed goes into the log's manager. A new archive canister joins the
/// manager's fund manager, as the manager's own `create_canister` does. An archived block
/// leaves the log; it is still the first one, since only this job takes blocks off the front.
/// Returns whether it left.
fn record(
    chain: &mut Blockchain,
    work: &ArchiveCanisterManager,
    block_id: u64,
    block: &EncodedBlock,
    archived: bool,
) -> bool {
    merge_into(chain, work, true);
    if !archived {
        return false;
    }
    let first = chain.local_transactions.front().map(|(_, b)| b);
    if chain.chain_length != block_id || first != Some(block) {
        error!(
            block = block_id,
            chain_length = chain.chain_length,
            "the archived block is no longer first in the log"
        );
        return false;
    }
    chain.local_transactions.pop_front();
    chain.chain_length += 1;
    true
}

/// Copies what `work` changed into the log's manager.
fn merge_into(chain: &Blockchain, work: &ArchiveCanisterManager, fund: bool) {
    match chain.archive_canister_manager.write() {
        Ok(mut manager) => merge(&mut manager, work, fund),
        Err(e) => error!("the archive manager could not be updated: {e}"),
    }
}

/// Copies the archive canisters and their block ranges of `work` into `manager`. With `fund`, a
/// new archive canister joins the manager's fund manager, which sets a timer.
fn merge(manager: &mut ArchiveCanisterManager, work: &ArchiveCanisterManager, fund: bool) {
    let subs = &mut manager.sub_canister_manager;
    let new: Vec<Principal> = work
        .sub_canister_manager
        .sub_canisters
        .keys()
        .filter(|id| !subs.sub_canisters.contains_key(id))
        .copied()
        .collect();
    subs.sub_canisters = work.sub_canister_manager.sub_canisters.clone();
    manager.canisters_by_block_id = work.canisters_by_block_id.clone();
    if fund && !new.is_empty() {
        let options = subs.funding_config.clone();
        add_canisters_to_fund_manager(&mut subs.fund_manager, options, new);
    }
}

/// The working copy of a run: the manager's data, as an upgrade restores it, with a fund
/// manager that is not running. It holds the archive wasm, for a new archive canister.
fn work_copy(manager: &ArchiveCanisterManager) -> ArchiveCanisterManager {
    let subs = &manager.sub_canister_manager;
    ArchiveCanisterManager {
        sub_canister_manager: SubCanisterManager {
            master_canister_id: subs.master_canister_id,
            sub_canisters: subs.sub_canisters.clone(),
            controllers: subs.controllers.clone(),
            authorized_principal: subs.authorized_principal.clone(),
            initial_cycles: subs.initial_cycles,
            reserved_cycles: subs.reserved_cycles,
            test_mode: subs.test_mode,
            commit_hash: subs.commit_hash.clone(),
            wasm: subs.wasm.clone(),
            fund_manager: Default::default(),
            funding_config: subs.funding_config.clone(),
        },
        init_args: manager.init_args.clone(),
        upgrade_args: manager.upgrade_args.clone(),
        canisters_by_block_id: manager.canisters_by_block_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_due_once_older_than_the_time_to_live() {
        assert!(!due(100, 50, 150));
        assert!(due(100, 50, 151));
        assert!(!due(u128::MAX, 50, u128::MAX));
    }

    /// A manager with archive canisters `ids` and block ranges `ranges`, and a fund manager
    /// that is not running.
    fn manager(ids: &[u8], ranges: &[(u64, u8)]) -> ArchiveCanisterManager {
        use bity_ic_icrc3::blockchain::archive_canister::ArchiveCanister;
        use bity_ic_icrc3_archive_api::{init::InitArgs, lifecycle::BlockType, Args};
        use bity_ic_subcanister_manager::{Canister, CanisterState};
        let id = |n: u8| Principal::from_slice(&[n]);
        let init = InitArgs::default();
        ArchiveCanisterManager {
            sub_canister_manager: SubCanisterManager {
                master_canister_id: Principal::anonymous(),
                sub_canisters: ids
                    .iter()
                    .map(|&n| {
                        let canister = ArchiveCanister::new(
                            id(n),
                            CanisterState::Installed,
                            Args::Init(init.clone()),
                        );
                        (id(n), Box::new(canister))
                    })
                    .collect(),
                controllers: vec![],
                authorized_principal: vec![],
                initial_cycles: 0,
                reserved_cycles: 0,
                test_mode: true,
                commit_hash: String::new(),
                wasm: vec![],
                fund_manager: Default::default(),
                funding_config: Default::default(),
            },
            init_args: init,
            upgrade_args: bity_ic_icrc3_archive_api::post_upgrade::UpgradeArgs {
                version: Default::default(),
                commit_hash: String::new(),
                block_type: BlockType::Default,
            },
            canisters_by_block_id: ranges.iter().map(|&(block, n)| (block, id(n))).collect(),
        }
    }

    #[test]
    fn the_write_back_after_a_trap_keeps_a_new_archive_and_sets_no_timer() {
        let mut log_manager = manager(&[1], &[(0, 1)]);
        // the run made archive canister 2 from block 5
        let work = manager(&[1, 2], &[(0, 1), (5, 2)]);
        merge(&mut log_manager, &work, false);
        let mut ids: Vec<_> = log_manager
            .sub_canister_manager
            .sub_canisters
            .keys()
            .copied()
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![Principal::from_slice(&[1]), Principal::from_slice(&[2])]
        );
        assert_eq!(
            log_manager.canisters_by_block_id,
            work.canisters_by_block_id
        );
        // a timer would trap in the cleanup step
        assert!(!log_manager.sub_canister_manager.fund_manager.is_running());
    }

    #[test]
    fn one_run_at_a_time() {
        let run = Run::new().expect("no run yet");
        assert!(Run::new().is_none());
        // a refused run leaves the mark: the next one is refused too
        assert!(Run::new().is_none());
        drop(run);
        assert!(Run::new().is_some());
    }
}
