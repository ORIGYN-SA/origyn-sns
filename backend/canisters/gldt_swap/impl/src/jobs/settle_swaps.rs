//! The settlement job, every hour, and the calls of a settlement: see
//! [`crate::model::settlement`]. `recover_stuck_swap` runs the same [`settle_one`] on demand,
//! and a reverse swap's own refund goes through [`refund_swaps`].
//!
//! An attempt holds its NFT's guard from before its first call to its last write, released on
//! drop, also when it traps after an await. So two attempts on one swap never overlap, and an
//! SNS resolution, which refuses a guarded swap, never lands in the middle of one.

use crate::bridge::inbound::{classify_mint, IcMinter, MintResult, Minter, TransferResponse};
use crate::bridge::outbound::{classify_burn, send_burn, BurnResult, TransferFromResponse};
use crate::guards::{GuardNft, Job, JobGuard};
use crate::jobs::manage_token_supply::end_abandoned_swaps;
use crate::model::nft_batches::{nft_transfer_outcome, GroupedNftsByCanister, NftTransferOutcome};
use crate::model::settlement::{
    apply_refund_result, begin_refund, burn_call, decide, hidden_reason, job_due, mint_call, plan,
    record_failure, require_manual_check, resend_too_old_reason, take_completed, Action, Attempt,
    Plan, Resend, MAX_SETTLEMENTS_PER_RUN, SETTLE_INTERVAL_MS,
};
use crate::model::swap_system::SwapSystem;
use crate::model::swap_transaction::SwapTransaction;
use crate::state::{icrc3_add_transaction, mutate_state, read_state, RuntimeState};
use async_trait::async_trait;
use bity_ic_canister_time::run_interval;
use candid::Principal;
use futures::future::join_all;
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{SwapIndex, SwapInfo, SwapStatus};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::TransferFromArgs;
use origyn_nft_canister_c2c_client::icrc7_owner_of;
use std::time::Duration;
use tracing::{error, info, warn};
use utils::env::Environment;

/// The calls a settlement makes.
#[async_trait(?Send)]
pub trait SettleIo {
    /// The owner of `nft`; `Err` when the NFT canister names none.
    async fn owner_of(&self, nft: &Nft) -> Result<Account, String>;
    /// Moves `nft` from gldt_swap to `to`.
    async fn return_nft(&self, nft: &Nft, to: Principal) -> Result<(), String>;
    /// A refund or a forward swap's mint on `ledger`, from the minting account; `None` when
    /// the call got no reply.
    async fn mint(&self, ledger: Principal, args: TransferArg) -> Option<TransferResponse>;
    /// A reverse swap's burn on `ledger`, to the minting account; `None` when the call got no
    /// reply.
    async fn burn(&self, ledger: Principal, args: TransferFromArgs)
        -> Option<TransferFromResponse>;
    /// Adds a swap the settlement found `Complete` to the swap log, as a swap call does.
    fn log_completed(&self, swap: SwapInfo);
}

/// The NFT canisters and the ledgers.
pub struct IcSettleIo;

#[async_trait(?Send)]
impl SettleIo for IcSettleIo {
    async fn owner_of(&self, nft: &Nft) -> Result<Account, String> {
        let owners = icrc7_owner_of(nft.canister_id, vec![nft.id.clone()])
            .await
            .map_err(|e| format!("icrc7_owner_of failed: {e:?}"))?;
        owners
            .into_iter()
            .next()
            .flatten()
            .ok_or_else(|| format!("NFT {} of {} has no owner", nft.id, nft.canister_id))
    }

    async fn return_nft(&self, nft: &Nft, to: Principal) -> Result<(), String> {
        let results = GroupedNftsByCanister::from_nfts([nft.clone()])
            .batch_transfer_all(to)
            .await;
        match nft_transfer_outcome(&results, nft) {
            NftTransferOutcome::Moved => Ok(()),
            NftTransferOutcome::Failed(e) => Err(format!("the NFT transfer failed: {e:?}")),
            NftTransferOutcome::NoEntry => Err("the NFT transfer gave no result".to_string()),
        }
    }

    async fn mint(&self, ledger: Principal, args: TransferArg) -> Option<TransferResponse> {
        IcMinter { ledger }.transfer(args).await
    }

    async fn burn(
        &self,
        ledger: Principal,
        args: TransferFromArgs,
    ) -> Option<TransferFromResponse> {
        send_burn(ledger, args).await
    }

    fn log_completed(&self, swap: SwapInfo) {
        let index = swap.index.clone();
        if let Err(e) = icrc3_add_transaction(SwapTransaction::new(swap)) {
            error!(%index, error = ?e, "settled swap not added to the swap log");
        }
    }
}

/// Why an attempt did not settle a swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettleError {
    /// No failed swap has this index.
    NoSwap,
    /// The swap is settled.
    NotStuck,
    /// Only an SNS resolution settles it, for this reason.
    Manual(String),
    /// Another attempt holds the swap's NFT.
    InProgress,
    /// The attempt failed, for this reason; it is retried.
    AttemptFailed(String),
}

pub fn start_job() {
    run_interval(
        Duration::from_millis(SETTLE_INTERVAL_MS),
        spawn_settle_due_swaps,
    );
}

fn spawn_settle_due_swaps() {
    ic_cdk::futures::spawn(settle_due_swaps());
}

/// One run of the job: the due swaps, oldest first, one after the other.
async fn settle_due_swaps() {
    let _span = tracing::info_span!("SETTLE_SWAPS").entered();
    let now = read_state(|s| s.env.now_nanos());
    // released on drop: every return below, and a trap after an await
    let Some(_guard) = JobGuard::new(Job::Settle, now) else {
        info!("Settlement job already running, exiting");
        return;
    };
    // the swaps trapped calls left active become failed swaps the job can see
    end_abandoned_swaps();
    let due = read_state(|s| due_swaps(s, now));
    if due.is_empty() {
        return;
    }
    info!(count = due.len(), "settling failed swaps");
    for index in due {
        match settle_one(&IcSettleIo, &index, Attempt::Job).await {
            Ok(swap) => info!(%index, status = ?swap.status, "failed swap attempt done"),
            Err(e) => warn!(%index, error = ?e, "failed swap not settled"),
        }
    }
}

/// The failed swaps the job tries in a run at `now`, oldest first. A swap whose NFT is guarded,
/// by an attempt still waiting for an answer, is left for a later run, so it never takes the
/// place of another.
fn due_swaps(state: &RuntimeState, now: u64) -> Vec<SwapIndex> {
    let system = &state.data.swap_system;
    let mut due: Vec<SwapIndex> = system
        .failed_swaps
        .iter()
        .filter(|(_, swap)| !state.data.nft_guards.contains(&swap.nft))
        .filter(|(index, swap)| job_due(swap, system.settlements.get(*index), now))
        .map(|(index, _)| index.clone())
        .collect();
    due.sort();
    due.truncate(MAX_SETTLEMENTS_PER_RUN);
    due
}

/// One attempt to settle the failed swap `index`. Returns the swap after it.
pub async fn settle_one<I: SettleIo>(
    io: &I,
    index: &SwapIndex,
    attempt: Attempt,
) -> Result<SwapInfo, SettleError> {
    // what to do, then the NFT's guard, with no await between them
    let (swap, resend) = mutate_state(|s| next_step(s, index))?;
    if read_state(|s| s.data.nft_guards.contains(&swap.nft)) {
        return Err(SettleError::InProgress);
    }
    // the NFT is free, so this fails only when too many calls hold guards
    let _guard = GuardNft::new(swap.nft.clone()).map_err(|e| {
        SettleError::AttemptFailed(format!("gldt_swap is busy, nothing was tried: {e}"))
    })?;
    mutate_state(|s| {
        let now = s.env.now_nanos();
        s.data
            .swap_system
            .settlements
            .entry(index.clone())
            .or_default()
            .last_attempt_at = Some(now);
    });

    if let Some(resend) = resend {
        if let Some(settled) = resend_transfer(io, index, resend, attempt).await? {
            return Ok(settled);
        }
    }

    let owner = match io.owner_of(&swap.nft).await {
        Ok(owner) => owner,
        Err(e) => {
            return Err(fail(
                index,
                format!("the NFT's owner is not known: {e}"),
                attempt,
            ))
        }
    };

    // the guard kept every other writer away during the call; read the swap again all the same
    let (swap, action) = mutate_state(|s| -> Result<_, SettleError> {
        let swap = check_owner_next(s, index)?;
        let action = decide(
            &swap,
            s.data.swap_system.settlements.get(index),
            &owner,
            s.env.canister_id(),
        );
        Ok((swap, action))
    })?;

    match action {
        Action::Close(status) => close(io, index, status),
        Action::Manual(reason) => {
            mutate_state(|s| raise_manual_check(s, index, reason.clone()));
            Err(SettleError::Manual(reason))
        }
        Action::ReturnNft => match io.return_nft(&swap.nft, swap.user_account.owner).await {
            Ok(()) => close(io, index, SwapStatus::Reimbursed),
            Err(e) => {
                mutate_state(|s| {
                    if let Some(swap) = s.data.swap_system.failed_swaps.get_mut(index) {
                        if let Err(err) = swap.settle_status(SwapStatus::ReimburseFailed(e.clone()))
                        {
                            error!(%index, err, "failed swap status not updated");
                        }
                    }
                });
                Err(fail(index, e, attempt))
            }
        },
        Action::Refund => refund_failed_swap(io, index, attempt).await,
    }
}

/// Moves the active swap `index` to `status`. Returns whether it moved.
fn set_active_status(system: &mut SwapSystem, index: &SwapIndex, status: SwapStatus) -> bool {
    let Some(swap) = system.swaps.get_mut(index) else {
        return false;
    };
    match swap.settle_status(status) {
        Ok(()) => true,
        Err(err) => {
            error!(%index, err, "swap status not updated");
            false
        }
    }
}

/// The failed swap `index` when its settlement can go on, with the transfer to send again
/// first, if any, then the owner check; otherwise why not, raising a manual check the first
/// time.
fn next_step(
    s: &mut RuntimeState,
    index: &SwapIndex,
) -> Result<(SwapInfo, Option<Resend>), SettleError> {
    let system = &s.data.swap_system;
    let swap = system
        .failed_swaps
        .get(index)
        .cloned()
        .ok_or(SettleError::NoSwap)?;
    match plan(&swap, system.settlements.get(index)) {
        Plan::Nothing => Err(SettleError::NotStuck),
        Plan::Manual(reason) => Err(SettleError::Manual(reason)),
        Plan::Hidden(hidden) => {
            let reason = hidden_reason(system, &swap, hidden);
            raise_manual_check(s, index, reason.clone());
            Err(SettleError::Manual(reason))
        }
        Plan::Resend(resend) => Ok((swap, Some(resend))),
        Plan::CheckOwner => Ok((swap, None)),
    }
}

/// The failed swap `index` when the next step of its settlement is the owner check; otherwise
/// why not, raising a manual check the first time.
fn check_owner_next(s: &mut RuntimeState, index: &SwapIndex) -> Result<SwapInfo, SettleError> {
    match next_step(s, index)? {
        (swap, None) => Ok(swap),
        (_, Some(resend)) => Err(SettleError::AttemptFailed(format!(
            "the {resend:?} the swap call sent is not settled yet"
        ))),
    }
}

/// Sends again the mint or burn whose answer the swap call of `index` did not get, with the
/// arguments it stored, and applies the answer (audit finding A2). Returns the swap when that
/// settled it, `None` when the owner check comes next: a reverse swap found `Burned`, whose GLDT
/// is refunded as its NFT was not sent.
async fn resend_transfer<I: SettleIo>(
    io: &I,
    index: &SwapIndex,
    resend: Resend,
    attempt: Attempt,
) -> Result<Option<SwapInfo>, SettleError> {
    match resend {
        Resend::Mint => {
            let (ledger, args) = mutate_state(|s| {
                let now = s.env.now_nanos();
                mint_call(&mut s.data.swap_system, index, now)
            })
            .map_err(SettleError::AttemptFailed)?;
            let result = classify_mint(io.mint(ledger, args).await, true);
            info!(%index, ?result, "swap mint sent again");
            match result {
                MintResult::Ok(_) | MintResult::Duplicate(_) => {
                    close(io, index, SwapStatus::Complete).map(Some)
                }
                MintResult::TooOld => Err(resend_too_old(index, resend)),
                // a retry is never `Refused`: an earlier call may have minted
                MintResult::NoAnswer | MintResult::Refused(_) => Err(fail(
                    index,
                    format!("the mint sent again did not settle: {result:?}"),
                    attempt,
                )),
            }
        }
        Resend::Burn => {
            let (ledger, args) = mutate_state(|s| {
                let now = s.env.now_nanos();
                let here = s.env.canister_id();
                burn_call(&mut s.data.swap_system, index, now, here)
            })
            .map_err(SettleError::AttemptFailed)?;
            let result = classify_burn(io.burn(ledger, args).await, true);
            info!(%index, ?result, "swap burn sent again");
            match result {
                BurnResult::Ok(_) | BurnResult::Duplicate(_) => {
                    mutate_state(|s| {
                        let swap = s
                            .data
                            .swap_system
                            .failed_swaps
                            .get_mut(index)
                            .ok_or(SettleError::NoSwap)?;
                        swap.settle_status(SwapStatus::Burned)
                            .map_err(SettleError::AttemptFailed)
                    })?;
                    Ok(None)
                }
                BurnResult::Definite(e) => close(
                    io,
                    index,
                    SwapStatus::BurnFailed(format!(
                        "the burn was refused when the settlement sent it again: {e:?}"
                    )),
                )
                .map(Some),
                BurnResult::TooOld => Err(resend_too_old(index, resend)),
                BurnResult::NoAnswer => Err(fail(
                    index,
                    "the burn sent again got no answer that settles it".to_string(),
                    attempt,
                )),
            }
        }
    }
}

/// Raises the manual check of `index`, whose mint or burn was sent again after the ledger's
/// deduplication window passed with its outcome still not known.
fn resend_too_old(index: &SwapIndex, resend: Resend) -> SettleError {
    let reason = mutate_state(|s| {
        let system = &s.data.swap_system;
        let reason = match system.failed_swaps.get(index) {
            Some(swap) => resend_too_old_reason(system, swap, resend),
            None => format!("the {resend:?}'s outcome is not known"),
        };
        raise_manual_check(s, index, reason.clone());
        reason
    });
    SettleError::Manual(reason)
}

fn raise_manual_check(s: &mut RuntimeState, index: &SwapIndex, reason: String) {
    if let Some((severity, msg)) = require_manual_check(&mut s.data.swap_system, index, reason) {
        let now = s.env.now_nanos();
        s.data.bridge.push_alert(now, severity, msg);
    }
}

/// Settles the failed swap `index` in `status`, with nothing to send. A swap settled
/// `Complete` leaves the failed swaps for the swap log.
fn close<I: SettleIo>(
    io: &I,
    index: &SwapIndex,
    status: SwapStatus,
) -> Result<SwapInfo, SettleError> {
    let (swap, completed) = mutate_state(|s| {
        let system = &mut s.data.swap_system;
        let swap = system
            .failed_swaps
            .get_mut(index)
            .ok_or(SettleError::NoSwap)?;
        swap.settle_status(status)
            .map_err(SettleError::AttemptFailed)?;
        let swap = swap.clone();
        system.settlements.remove(index);
        Ok::<_, SettleError>((swap, take_completed(system, index)))
    })?;
    info!(%index, status = ?swap.status, user = %swap.user_account, "failed swap settled");
    if let Some(completed) = completed {
        io.log_completed(completed);
    }
    Ok(swap)
}

/// Records an attempt that did not settle `index`, alerting when the job stops retrying it.
fn fail(index: &SwapIndex, error: String, attempt: Attempt) -> SettleError {
    mutate_state(|s| {
        if let Some((severity, msg)) =
            record_failure(&mut s.data.swap_system, index, error.clone(), attempt)
        {
            let now = s.env.now_nanos();
            s.data.bridge.push_alert(now, severity, msg);
        }
    });
    SettleError::AttemptFailed(error)
}

/// The refund of the failed reverse swap `index`, whose NFT gldt_swap holds.
async fn refund_failed_swap<I: SettleIo>(
    io: &I,
    index: &SwapIndex,
    attempt: Attempt,
) -> Result<SwapInfo, SettleError> {
    let (ledger, args, retry) = mutate_state(|s| {
        let now = s.env.now_nanos();
        let system = &mut s.data.swap_system;
        if let Some(swap) = system.failed_swaps.get_mut(index) {
            if swap.status == SwapStatus::Burned {
                swap.settle_status(SwapStatus::NftTransferFailed(
                    "settled: the NFT was not sent; the GLDT is refunded".to_string(),
                ))
                .map_err(SettleError::AttemptFailed)?;
            }
        }
        begin_refund(system, index, now).map_err(SettleError::AttemptFailed)
    })?;
    let reply = io.mint(ledger, args).await;
    let result = classify_mint(reply, retry);
    let swap = mutate_state(|s| {
        if let Some((severity, msg)) =
            apply_refund_result(&mut s.data.swap_system, index, result.clone())
        {
            let now = s.env.now_nanos();
            s.data.bridge.push_alert(now, severity, msg);
        }
        s.data.swap_system.failed_swaps.get(index).cloned()
    })
    .ok_or(SettleError::NoSwap)?;
    match swap.status {
        SwapStatus::Reimbursed => Ok(swap),
        _ => {
            let manual = read_state(|s| {
                s.data
                    .swap_system
                    .settlements
                    .get(index)
                    .and_then(|settlement| settlement.manual_check.clone())
            });
            match manual {
                Some(reason) => Err(SettleError::Manual(reason)),
                None => Err(fail(
                    index,
                    format!("the refund did not settle: {result:?}"),
                    attempt,
                )),
            }
        }
    }
}

/// Settles the reverse swaps `indexes` of a swap call, active, in `NftTransferFailed`: the
/// call reported their NFT transfer failed. Like the settlement, it first asks who owns each
/// NFT, so an NFT that moved in spite of the error is never refunded too, and decides as the
/// settlement does ([`decide`]):
///
/// - gldt_swap holds it: the GLDT is refunded, each swap with its own fixed memo and timestamp,
///   all stored before the calls go out;
/// - the user does: the NFT reached them, and the swap is `Complete`;
/// - anyone else does: `ReimburseFailed`, waiting for a person;
/// - the owner is not known: `ReimburseFailed`, and the settlement job takes it from there.
///
/// Returns the swaps found `Complete`.
pub async fn refund_swaps<I: SettleIo>(io: &I, indexes: &[SwapIndex]) -> Vec<SwapIndex> {
    let nfts: Vec<(SwapIndex, Nft)> = read_state(|s| {
        indexes
            .iter()
            .filter_map(|index| {
                let swap = s.data.swap_system.swaps.get(index)?;
                Some((index.clone(), swap.nft.clone()))
            })
            .collect()
    });
    let owners = join_all(nfts.iter().map(|(_, nft)| io.owner_of(nft))).await;

    let mut complete = Vec::new();
    let calls: Vec<(SwapIndex, Principal, TransferArg, bool)> = mutate_state(|s| {
        let now = s.env.now_nanos();
        let here = s.env.canister_id();
        let system = &mut s.data.swap_system;
        let mut calls = Vec::new();
        let mut alerts = Vec::new();
        for ((index, _), owner) in nfts.iter().zip(owners) {
            let Some(swap) = system.swaps.get(index).cloned() else {
                continue;
            };
            let action = match owner {
                Ok(owner) => decide(&swap, system.settlements.get(index), &owner, here),
                Err(e) => {
                    let reason =
                        format!("the NFT's owner is not known: {e}; the settlement job retries");
                    set_active_status(system, index, SwapStatus::ReimburseFailed(reason));
                    continue;
                }
            };
            match action {
                Action::Refund => match begin_refund(system, index, now) {
                    Ok((ledger, args, retry)) => calls.push((index.clone(), ledger, args, retry)),
                    Err(e) => error!(%index, error = %e, "refund not sent"),
                },
                Action::Close(status) => {
                    let done = status == SwapStatus::Complete;
                    if set_active_status(system, index, status) && done {
                        // no refund went out with the timestamp fixed for it
                        system.settlements.remove(index);
                        complete.push(index.clone());
                    }
                }
                Action::Manual(reason) => {
                    set_active_status(
                        system,
                        index,
                        SwapStatus::ReimburseFailed(format!("waits for a person: {reason}")),
                    );
                    alerts.extend(require_manual_check(system, index, reason));
                }
                // a reverse swap's NFT is never given back
                Action::ReturnNft => error!(%index, "a reverse swap cannot give an NFT back"),
            }
        }
        for (severity, msg) in alerts {
            s.data.bridge.push_alert(now, severity, msg);
        }
        calls
    });
    let replies = join_all(
        calls
            .iter()
            .map(|(_, ledger, args, _)| io.mint(*ledger, args.clone())),
    )
    .await;
    mutate_state(|s| {
        let now = s.env.now_nanos();
        for ((index, _, _, retry), reply) in calls.iter().zip(replies) {
            let result = classify_mint(reply, *retry);
            if let Some((severity, msg)) =
                apply_refund_result(&mut s.data.swap_system, index, result)
            {
                s.data.bridge.push_alert(now, severity, msg);
            }
        }
    });
    complete
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::test_state::install;
    use crate::model::settlement::{
        apply_resolutions, check_resolutions, refund_memo, Settlement, MAX_JOB_ATTEMPTS,
    };
    use candid::Nat;
    use futures::executor::block_on;
    use gldt_swap_common::bridge::Severity;
    use gldt_swap_common::swap::{ResolveSwap, SwapType};
    use gldt_swap_common::swap_canister_config::GeneralFractionalizationConfig;
    use icrc_ledger_types::icrc1::transfer::TransferError;
    use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    const VALUE: u64 = 10_000_000_000;

    fn user() -> Principal {
        Principal::from_slice(&[3; 29])
    }

    /// gldt_swap in unit tests.
    fn here() -> Account {
        Account::from(Principal::anonymous())
    }

    fn nft(id: u64) -> Nft {
        Nft {
            id: Nat::from(id),
            canister_id: Principal::from_slice(&[1; 10]),
        }
    }

    fn swap(index: u64, swap_type: SwapType, status: SwapStatus) -> SwapInfo {
        SwapInfo {
            index: Nat::from(index),
            status,
            created_at: 1_000,
            swap_type,
            user_account: user().into(),
            nft: nft(index),
            tokens_amount: GeneralFractionalizationConfig {
                division: VALUE,
                swap_fee: Nat::from(90_000_000u64),
                ledger_id: Principal::from_slice(&[2; 10]),
            },
        }
    }

    fn e() -> String {
        "e".to_string()
    }

    /// Installs a state whose failed swaps are `swaps`.
    fn setup(swaps: Vec<SwapInfo>) {
        let mut state = RuntimeState::default();
        for swap in swaps {
            state
                .data
                .swap_system
                .failed_swaps
                .insert(swap.index.clone(), swap);
        }
        install(state);
    }

    fn failed(index: u64) -> SwapInfo {
        read_state(|s| s.data.swap_system.failed_swaps[&Nat::from(index)].clone())
    }

    fn settlement(index: u64) -> Option<Settlement> {
        read_state(|s| {
            s.data
                .swap_system
                .settlements
                .get(&Nat::from(index))
                .cloned()
        })
    }

    fn alerts() -> Vec<(Severity, String)> {
        read_state(|s| {
            s.data
                .bridge
                .alerts
                .iter()
                .map(|a| (a.severity, a.message.clone()))
                .collect()
        })
    }

    fn critical_alerts() -> usize {
        alerts()
            .iter()
            .filter(|(severity, _)| *severity == Severity::Critical)
            .count()
    }

    /// An NFT canister and a ledger that deduplicates like the ICRC ledger: the same memo and
    /// `created_at_time` mint once, and a repeat answers `Duplicate`.
    struct FakeIo {
        owner: RefCell<Result<Account, String>>,
        return_result: RefCell<Result<(), String>>,
        returned: RefCell<Vec<(Nft, Principal)>>,
        /// (memo, created_at_time) to block index
        ledger: RefCell<BTreeMap<(Vec<u8>, u64), u64>>,
        minted: RefCell<Vec<TransferArg>>,
        /// every refund call, a repeat included
        sent: RefCell<Vec<TransferArg>>,
        /// the swaps added to the swap log
        logged: RefCell<Vec<SwapInfo>>,
        /// the next mint happens but its answer is lost
        lose_next_reply: RefCell<bool>,
        /// the next mint is refused, before deduplication
        refuse_next: RefCell<Option<TransferError>>,
        burned: RefCell<Vec<TransferFromArgs>>,
        /// every burn call, a repeat included
        burns_sent: RefCell<Vec<TransferFromArgs>>,
        /// the next burn happens but its answer is lost
        lose_next_burn_reply: RefCell<bool>,
        /// the next burn is refused, after deduplication, as a balance or allowance check
        refuse_next_burn: RefCell<Option<TransferFromError>>,
    }

    impl FakeIo {
        fn new(owner: Account) -> Self {
            FakeIo {
                owner: RefCell::new(Ok(owner)),
                return_result: RefCell::new(Ok(())),
                returned: RefCell::new(Vec::new()),
                ledger: RefCell::new(BTreeMap::new()),
                minted: RefCell::new(Vec::new()),
                sent: RefCell::new(Vec::new()),
                logged: RefCell::new(Vec::new()),
                lose_next_reply: RefCell::new(false),
                refuse_next: RefCell::new(None),
                burned: RefCell::new(Vec::new()),
                burns_sent: RefCell::new(Vec::new()),
                lose_next_burn_reply: RefCell::new(false),
                refuse_next_burn: RefCell::new(None),
            }
        }
    }

    #[async_trait(?Send)]
    impl SettleIo for FakeIo {
        async fn owner_of(&self, _nft: &Nft) -> Result<Account, String> {
            self.owner.borrow().clone()
        }

        async fn return_nft(&self, nft: &Nft, to: Principal) -> Result<(), String> {
            let result = self.return_result.borrow().clone();
            if result.is_ok() {
                self.returned.borrow_mut().push((nft.clone(), to));
                *self.owner.borrow_mut() = Ok(Account::from(to));
            }
            result
        }

        async fn mint(&self, _ledger: Principal, args: TransferArg) -> Option<TransferResponse> {
            self.sent.borrow_mut().push(args.clone());
            if let Some(e) = self.refuse_next.borrow_mut().take() {
                return Some(Err(e));
            }
            let key = (
                args.memo.clone().unwrap().0.to_vec(),
                args.created_at_time.unwrap(),
            );
            let mut ledger = self.ledger.borrow_mut();
            let reply = match ledger.get(&key) {
                Some(block) => Err(TransferError::Duplicate {
                    duplicate_of: Nat::from(*block),
                }),
                None => {
                    let block = ledger.len() as u64;
                    ledger.insert(key, block);
                    self.minted.borrow_mut().push(args);
                    Ok(Nat::from(block))
                }
            };
            if std::mem::take(&mut *self.lose_next_reply.borrow_mut()) {
                return None;
            }
            Some(reply)
        }

        async fn burn(
            &self,
            _ledger: Principal,
            args: TransferFromArgs,
        ) -> Option<TransferFromResponse> {
            self.burns_sent.borrow_mut().push(args.clone());
            let key = (
                args.memo.clone().unwrap().0.to_vec(),
                args.created_at_time.unwrap(),
            );
            let mut ledger = self.ledger.borrow_mut();
            let reply = match (ledger.get(&key), self.refuse_next_burn.borrow_mut().take()) {
                (Some(block), _) => TransferFromResponse::Err(TransferFromError::Duplicate {
                    duplicate_of: Nat::from(*block),
                }),
                (None, Some(e)) => TransferFromResponse::Err(e),
                (None, None) => {
                    let block = ledger.len() as u64;
                    ledger.insert(key, block);
                    self.burned.borrow_mut().push(args);
                    TransferFromResponse::Ok(Nat::from(block))
                }
            };
            if std::mem::take(&mut *self.lose_next_burn_reply.borrow_mut()) {
                return None;
            }
            Some(reply)
        }

        fn log_completed(&self, swap: SwapInfo) {
            self.logged.borrow_mut().push(swap);
        }
    }

    /// A refund timestamp other than the frozen test clock's 0, so a call that took a new one
    /// instead of the stored one would show.
    const STORED_AT: u64 = 4_242;

    /// Stores `STORED_AT` as the refund timestamp of `index`, as the swap call does when it
    /// sets the swap `NftTransferFailed`.
    fn store_refund_timestamp(index: u64) {
        mutate_state(|s| {
            crate::model::settlement::fix_refund_timestamp(
                &mut s.data.swap_system,
                &Nat::from(index),
                STORED_AT,
            )
        });
    }

    /// The `created_at_time` of every refund call `io` got.
    fn sent_timestamps(io: &FakeIo) -> Vec<u64> {
        io.sent
            .borrow()
            .iter()
            .map(|args| args.created_at_time.unwrap())
            .collect()
    }

    /// Stores `STORED_AT` as the mint timestamp of the forward swap `index`, as its swap call
    /// does in the step that sends the mint, and returns that mint.
    fn store_mint(index: u64) -> (Principal, TransferArg) {
        mutate_state(|s| mint_call(&mut s.data.swap_system, &Nat::from(index), STORED_AT)).unwrap()
    }

    /// Stores `STORED_AT` as the burn timestamp of the reverse swap `index`, as its swap call
    /// does in the step that sends the burn, and returns that burn.
    fn store_burn(index: u64) -> (Principal, TransferFromArgs) {
        mutate_state(|s| {
            let here = s.env.canister_id();
            burn_call(&mut s.data.swap_system, &Nat::from(index), STORED_AT, here)
        })
        .unwrap()
    }

    fn is_failed(index: u64) -> bool {
        read_state(|s| {
            s.data
                .swap_system
                .failed_swaps
                .contains_key(&Nat::from(index))
        })
    }

    /// The swap call's mint went through and its answer was lost: the settlement sends the same
    /// mint, the ledger answers `Duplicate`, and the swap is complete with one mint.
    #[test]
    fn a_mint_whose_answer_was_lost_completes_with_one_mint() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::NftTransferredFrom,
        )]);
        let (ledger, first) = store_mint(1);
        let io = FakeIo::new(here());
        // the swap call's mint, whose answer it did not get
        block_on(io.mint(ledger, first.clone()));

        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Complete);
        assert_eq!(*io.minted.borrow(), vec![first.clone()]);
        assert_eq!(*io.sent.borrow(), vec![first.clone(), first]);
        // no owner check, no NFT moved
        assert!(io.returned.borrow().is_empty());
        assert_eq!(io.logged.borrow().len(), 1);
        assert!(!is_failed(1));
        assert_eq!(settlement(1), None);
        assert!(
            read_state(|s| s.data.nft_guards.is_empty()),
            "guard released"
        );
    }

    /// The swap call trapped before the mint reached the ledger: the settlement mints it.
    #[test]
    fn a_mint_that_never_arrived_is_minted_by_the_settlement() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::NftTransferredFrom,
        )]);
        let (_, args) = store_mint(1);
        let io = FakeIo::new(here());
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Complete);
        assert_eq!(*io.minted.borrow(), vec![args]);
    }

    #[test]
    fn a_resent_mint_with_no_answer_is_counted_and_sent_again() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::NftTransferredFrom,
        )]);
        store_mint(1);
        let io = FakeIo::new(here());
        *io.lose_next_reply.borrow_mut() = true;
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::AttemptFailed(_))
        ));
        assert_eq!(failed(1).status, SwapStatus::NftTransferredFrom);
        assert_eq!(settlement(1).unwrap().failures, 1);

        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Recover)).unwrap();
        assert_eq!(swap.status, SwapStatus::Complete);
        assert_eq!(io.minted.borrow().len(), 1);
        assert_eq!(sent_timestamps(&io), vec![STORED_AT, STORED_AT]);
    }

    /// The swap call's burn went through and its answer was lost, so its NFT was not sent: the
    /// settlement sends the same burn, the ledger answers `Duplicate`, and the GLDT is refunded
    /// once.
    #[test]
    fn a_burn_whose_answer_was_lost_is_refunded_once() {
        setup(vec![swap(1, SwapType::Reverse, SwapStatus::Init)]);
        let (ledger, first) = store_burn(1);
        let io = FakeIo::new(here());
        block_on(io.burn(ledger, first.clone()));

        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(*io.burned.borrow(), vec![first.clone()]);
        assert_eq!(*io.burns_sent.borrow(), vec![first.clone(), first]);
        let refunds = io.minted.borrow();
        assert_eq!(refunds.len(), 1);
        assert_eq!(refunds[0].amount, Nat::from(VALUE));
        assert_eq!(refunds[0].to, Account::from(user()));
        assert_eq!(refunds[0].memo, refund_memo(&Nat::from(1u8)));
        assert_eq!(settlement(1), None);
        assert!(read_state(|s| s
            .data
            .swap_system
            .reserved_nfts()
            .is_empty()));
    }

    /// A burn found burned whose owner check fails waits `Burned`, and the next attempt
    /// refunds it with no burn sent.
    #[test]
    fn a_burned_swap_whose_owner_is_not_known_is_refunded_next_time() {
        setup(vec![swap(1, SwapType::Reverse, SwapStatus::Init)]);
        store_burn(1);
        let io = FakeIo::new(here());
        *io.owner.borrow_mut() = Err("no reply".to_string());
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::AttemptFailed(_))
        ));
        assert_eq!(failed(1).status, SwapStatus::Burned);

        *io.owner.borrow_mut() = Ok(here());
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(io.burns_sent.borrow().len(), 1);
        assert_eq!(io.burned.borrow().len(), 1);
        assert_eq!(io.minted.borrow().len(), 1);
    }

    /// The ledger refuses the burn for a reason that also stops a first call, and has no burn
    /// with its memo: nothing was burned, and the swap is settled with nothing to refund.
    #[test]
    fn a_refused_burn_settles_the_swap_with_nothing_burned() {
        setup(vec![swap(1, SwapType::Reverse, SwapStatus::Init)]);
        store_burn(1);
        let io = FakeIo::new(here());
        *io.refuse_next_burn.borrow_mut() = Some(TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        });
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert!(matches!(swap.status, SwapStatus::BurnFailed(_)));
        assert!(io.burned.borrow().is_empty());
        assert!(io.sent.borrow().is_empty(), "no refund");
        assert_eq!(settlement(1), None);
        assert!(read_state(|s| s
            .data
            .swap_system
            .reserved_nfts()
            .is_empty()));
    }

    #[test]
    fn a_mint_or_burn_past_the_deduplication_window_waits_for_a_person() {
        setup(vec![
            swap(1, SwapType::Forward, SwapStatus::NftTransferredFrom),
            swap(2, SwapType::Reverse, SwapStatus::Init),
        ]);
        store_mint(1);
        store_burn(2);
        let io = FakeIo::new(here());
        *io.refuse_next.borrow_mut() = Some(TransferError::TooOld);
        *io.refuse_next_burn.borrow_mut() = Some(TransferFromError::TooOld);
        for (index, memo) in [(1u8, "474c44542d4d54"), (2, "474c44542d424e")] {
            let Err(SettleError::Manual(reason)) =
                block_on(settle_one(&io, &Nat::from(index), Attempt::Job))
            else {
                panic!("swap {index} does not wait for a person");
            };
            assert!(reason.contains(memo), "{reason}");
            assert!(reason.contains(&format!("{STORED_AT}")), "{reason}");
            let swap = failed(u64::from(index));
            assert!(!job_due(
                &swap,
                settlement(u64::from(index)).as_ref(),
                u64::MAX
            ));
        }
        assert_eq!(failed(1).status, SwapStatus::NftTransferredFrom);
        assert_eq!(failed(2).status, SwapStatus::Init);
        assert_eq!(critical_alerts(), 2);
        assert!(io.minted.borrow().is_empty());
        assert!(io.burned.borrow().is_empty());
    }

    #[test]
    fn a_forward_swap_whose_nft_is_here_gets_it_back() {
        for (index, status) in [
            (1, SwapStatus::Init),
            (2, SwapStatus::MintFailed(e())),
            (3, SwapStatus::ReimburseFailed(e())),
        ] {
            setup(vec![swap(index, SwapType::Forward, status)]);
            let io = FakeIo::new(here());
            let swap = block_on(settle_one(&io, &Nat::from(index), Attempt::Job)).unwrap();
            assert_eq!(swap.status, SwapStatus::Reimbursed);
            assert_eq!(*io.returned.borrow(), vec![(nft(index), user())]);
            assert_eq!(settlement(index), None);
            assert!(read_state(|s| s
                .data
                .swap_system
                .reserved_nfts()
                .is_empty()));
            assert!(
                read_state(|s| s.data.nft_guards.is_empty()),
                "guard released"
            );
        }
    }

    #[test]
    fn a_forward_swap_whose_nft_is_with_the_user_is_closed_without_a_transfer() {
        setup(vec![
            swap(1, SwapType::Forward, SwapStatus::Init),
            swap(2, SwapType::Forward, SwapStatus::MintFailed(e())),
        ]);
        let io = FakeIo::new(Account::from(user()));
        let first = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert!(matches!(first.status, SwapStatus::NftTransferFromFailed(_)));
        let second = block_on(settle_one(&io, &Nat::from(2u8), Attempt::Job)).unwrap();
        assert_eq!(second.status, SwapStatus::Reimbursed);
        assert!(io.returned.borrow().is_empty());
        assert!(io.minted.borrow().is_empty());
    }

    #[test]
    fn a_failed_return_is_counted_and_retried() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::MintFailed(e()),
        )]);
        let io = FakeIo::new(here());
        *io.return_result.borrow_mut() = Err("canister stopped".to_string());
        let err = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap_err();
        assert_eq!(
            err,
            SettleError::AttemptFailed("canister stopped".to_string())
        );
        assert_eq!(
            failed(1).status,
            SwapStatus::ReimburseFailed("canister stopped".to_string())
        );
        let entry = settlement(1).unwrap();
        assert_eq!(entry.failures, 1);
        assert!(entry.last_attempt_at.is_some());
        // still reserved, and it works once the canister is back
        *io.return_result.borrow_mut() = Ok(());
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
    }

    #[test]
    fn an_unknown_owner_changes_nothing_but_the_count() {
        setup(vec![swap(1, SwapType::Reverse, SwapStatus::Burned)]);
        let io = FakeIo::new(here());
        *io.owner.borrow_mut() = Err("no reply".to_string());
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::AttemptFailed(_))
        ));
        assert_eq!(failed(1).status, SwapStatus::Burned);
        assert_eq!(settlement(1).unwrap().failures, 1);
        assert!(io.minted.borrow().is_empty());
    }

    #[test]
    fn a_reverse_swap_whose_nft_is_here_is_refunded_once() {
        setup(vec![swap(5, SwapType::Reverse, SwapStatus::Burned)]);
        let io = FakeIo::new(here());
        let swap = block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        let minted = io.minted.borrow();
        assert_eq!(minted.len(), 1);
        assert_eq!(minted[0].to, Account::from(user()));
        assert_eq!(minted[0].amount, Nat::from(VALUE));
        assert_eq!(minted[0].memo, refund_memo(&Nat::from(5u8)));
        assert_eq!(settlement(5), None);
        // settled: another attempt does nothing
        drop(minted);
        assert_eq!(
            block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)),
            Err(SettleError::NotStuck)
        );
        assert_eq!(io.minted.borrow().len(), 1);
    }

    #[test]
    fn a_refund_whose_answer_was_lost_is_not_minted_twice() {
        setup(vec![swap(
            5,
            SwapType::Reverse,
            SwapStatus::ReimburseFailed(e()),
        )]);
        store_refund_timestamp(5);
        let io = FakeIo::new(here());
        *io.lose_next_reply.borrow_mut() = true;
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)),
            Err(SettleError::AttemptFailed(_))
        ));
        assert!(matches!(failed(5).status, SwapStatus::ReimburseFailed(_)));
        assert_eq!(settlement(5).unwrap().refund_created_at, Some(STORED_AT));

        // the next attempt sends the same arguments: the ledger answers Duplicate
        let swap = block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(sent_timestamps(&io), vec![STORED_AT, STORED_AT]);
        assert_eq!(io.minted.borrow().len(), 1, "minted once");
    }

    #[test]
    fn an_unavailable_ledger_is_retried_with_the_same_timestamp() {
        setup(vec![swap(
            5,
            SwapType::Reverse,
            SwapStatus::ReimburseFailed(e()),
        )]);
        store_refund_timestamp(5);
        let io = FakeIo::new(here());
        *io.refuse_next.borrow_mut() = Some(TransferError::TemporarilyUnavailable);
        assert!(block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).is_err());
        assert_eq!(settlement(5).unwrap().refund_created_at, Some(STORED_AT));
        let swap = block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(sent_timestamps(&io), vec![STORED_AT, STORED_AT]);
        assert_eq!(io.minted.borrow().len(), 1);
    }

    #[test]
    fn a_refused_first_refund_takes_a_new_timestamp_and_succeeds_later() {
        setup(vec![swap(
            5,
            SwapType::Reverse,
            SwapStatus::ReimburseFailed(e()),
        )]);
        let io = FakeIo::new(here());
        *io.refuse_next.borrow_mut() = Some(TransferError::GenericError {
            error_code: Nat::from(1u8),
            message: "no".to_string(),
        });
        assert!(block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).is_err());
        // a first call refused: nothing was minted, the timestamp goes
        assert_eq!(settlement(5).unwrap().refund_created_at, None);
        let swap = block_on(settle_one(&io, &Nat::from(5u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(io.minted.borrow().len(), 1);
    }

    #[test]
    fn a_reverse_swap_whose_nft_reached_the_user_is_complete() {
        setup(vec![
            swap(1, SwapType::Reverse, SwapStatus::Burned),
            swap(2, SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        ]);
        let io = FakeIo::new(Account::from(user()));
        for index in [1u8, 2] {
            let swap = block_on(settle_one(&io, &Nat::from(index), Attempt::Job)).unwrap();
            assert_eq!(swap.status, SwapStatus::Complete);
        }
        assert!(io.minted.borrow().is_empty());
        // complete: out of the failed swaps and into the swap log, as a swap call does
        let logged: Vec<SwapIndex> = io.logged.borrow().iter().map(|s| s.index.clone()).collect();
        assert_eq!(logged, vec![Nat::from(1u8), Nat::from(2u8)]);
        assert!(read_state(|s| s.data.swap_system.failed_swaps.is_empty()));
    }

    #[test]
    fn an_nft_with_the_user_after_a_possible_refund_waits_for_a_person() {
        setup(vec![swap(
            1,
            SwapType::Reverse,
            SwapStatus::ReimburseFailed(e()),
        )]);
        mutate_state(|s| {
            s.data.swap_system.settlements.insert(
                Nat::from(1u8),
                Settlement {
                    refund_created_at: Some(7),
                    refund_sent: true,
                    ..Settlement::default()
                },
            );
        });
        let io = FakeIo::new(Account::from(user()));
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::Manual(_))
        ));
        assert_eq!(critical_alerts(), 1);
        assert!(io.minted.borrow().is_empty());
        // later attempts stop before any call, with no new alert
        *io.owner.borrow_mut() = Err("must not be asked".to_string());
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::Manual(_))
        ));
        assert_eq!(critical_alerts(), 1);
    }

    #[test]
    fn a_swap_whose_outcome_a_trap_hid_waits_for_a_person_with_one_alert() {
        setup(vec![
            swap(1, SwapType::Forward, SwapStatus::NftTransferredFrom),
            swap(2, SwapType::Reverse, SwapStatus::Init),
        ]);
        let io = FakeIo::new(here());
        for index in [1u8, 2, 1, 2] {
            assert!(matches!(
                block_on(settle_one(&io, &Nat::from(index), Attempt::Job)),
                Err(SettleError::Manual(_))
            ));
        }
        assert_eq!(critical_alerts(), 2);
        assert!(io.returned.borrow().is_empty() && io.minted.borrow().is_empty());
        // the job no longer picks them
        assert!(read_state(|s| due_swaps(s, s.env.now_nanos())).is_empty());
    }

    #[test]
    fn a_settled_or_unknown_swap_is_refused_and_a_busy_one_waits() {
        setup(vec![
            swap(1, SwapType::Reverse, SwapStatus::BurnFailed(e())),
            swap(2, SwapType::Forward, SwapStatus::MintFailed(e())),
        ]);
        let io = FakeIo::new(here());
        assert_eq!(
            block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
            Err(SettleError::NotStuck)
        );
        assert_eq!(
            block_on(settle_one(&io, &Nat::from(9u8), Attempt::Job)),
            Err(SettleError::NoSwap)
        );
        let held = GuardNft::new(nft(2)).unwrap();
        assert_eq!(
            block_on(settle_one(&io, &Nat::from(2u8), Attempt::Job)),
            Err(SettleError::InProgress)
        );
        // the job leaves a guarded swap for a later run
        assert!(read_state(|s| due_swaps(s, s.env.now_nanos())).is_empty());
        drop(held);
        assert_eq!(
            read_state(|s| due_swaps(s, s.env.now_nanos())),
            vec![Nat::from(2u8)]
        );
        assert!(block_on(settle_one(&io, &Nat::from(2u8), Attempt::Job)).is_ok());
    }

    #[test]
    fn a_busy_canister_is_not_an_attempt() {
        setup(vec![swap(
            2,
            SwapType::Forward,
            SwapStatus::MintFailed(e()),
        )]);
        let io = FakeIo::new(here());
        let others: Vec<GuardNft> = (100..100 + crate::guards::MAX_CONCURRENT as u64)
            .map(|id| GuardNft::new(nft(id)).unwrap())
            .collect();
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(2u8), Attempt::Job)),
            Err(SettleError::AttemptFailed(msg)) if msg.contains("busy")
        ));
        assert_eq!(settlement(2).map(|s| s.failures).unwrap_or(0), 0);
        assert!(io.returned.borrow().is_empty());
        drop(others);
        assert!(block_on(settle_one(&io, &Nat::from(2u8), Attempt::Job)).is_ok());
    }

    #[test]
    fn the_job_picks_due_swaps_oldest_first_and_stops_after_its_attempts() {
        let mut swaps: Vec<SwapInfo> = (0..25)
            .map(|i| swap(i, SwapType::Forward, SwapStatus::MintFailed(e())))
            .collect();
        swaps.push(swap(30, SwapType::Reverse, SwapStatus::Complete));
        setup(swaps);
        let now = read_state(|s| s.env.now_nanos());
        let due = read_state(|s| due_swaps(s, now));
        assert_eq!(due.len(), MAX_SETTLEMENTS_PER_RUN);
        assert_eq!(due[0], Nat::from(0u8));
        assert!(due.windows(2).all(|w| w[0] < w[1]));

        let io = FakeIo::new(here());
        *io.return_result.borrow_mut() = Err("down".to_string());
        for _ in 0..MAX_JOB_ATTEMPTS {
            let _ = block_on(settle_one(&io, &Nat::from(0u8), Attempt::Job));
        }
        assert_eq!(settlement(0).unwrap().failures, MAX_JOB_ATTEMPTS);
        assert_eq!(critical_alerts(), 1);
        let due = read_state(|s| due_swaps(s, u64::MAX));
        assert!(!due.contains(&Nat::from(0u8)));
        // an attempt on demand still runs
        *io.return_result.borrow_mut() = Ok(());
        assert!(block_on(settle_one(&io, &Nat::from(0u8), Attempt::Recover)).is_ok());
    }

    #[test]
    fn attempts_on_demand_leave_the_job_its_retries() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::MintFailed(e()),
        )]);
        let io = FakeIo::new(here());
        *io.return_result.borrow_mut() = Err("down".to_string());
        for _ in 0..2 * MAX_JOB_ATTEMPTS {
            let _ = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Recover));
        }
        let settlement = settlement(1).unwrap();
        assert_eq!(settlement.failures, 0);
        assert_eq!(settlement.last_error.as_deref(), Some("down"));
        assert_eq!(critical_alerts(), 0);
        assert_eq!(read_state(|s| due_swaps(s, u64::MAX)), vec![Nat::from(1u8)]);
    }

    #[test]
    fn the_swap_calls_own_refund_is_deduplicated_with_the_settlement() {
        // an active reverse swap whose NFT was not sent, as its call leaves it before the refund
        let mut state = RuntimeState::default();
        let mut active = swap(8, SwapType::Reverse, SwapStatus::Burned);
        active
            .update_status(SwapStatus::NftTransferFailed(e()))
            .unwrap();
        state
            .data
            .swap_system
            .swaps
            .insert(active.index.clone(), active.clone());
        install(state);
        // the call fixes the timestamp when it sets the swap NftTransferFailed
        store_refund_timestamp(8);
        let io = FakeIo::new(here());
        *io.lose_next_reply.borrow_mut() = true;
        block_on(refund_swaps(&io, &[Nat::from(8u8)]));
        let after = read_state(|s| s.data.swap_system.swaps[&Nat::from(8u8)].clone());
        assert!(matches!(after.status, SwapStatus::ReimburseFailed(_)));
        assert_eq!(settlement(8).unwrap().refund_created_at, Some(STORED_AT));

        // the call ends; the settlement retries with the same arguments
        mutate_state(|s| {
            s.data
                .swap_system
                .finalize_call_swaps(&[Nat::from(8u8)], &BTreeSet::new())
        });
        let swap = block_on(settle_one(&io, &Nat::from(8u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(sent_timestamps(&io), vec![STORED_AT, STORED_AT]);
        assert_eq!(io.minted.borrow().len(), 1, "minted once");
    }

    #[test]
    fn the_swap_calls_own_refund_settles_at_once_when_answered() {
        let mut state = RuntimeState::default();
        let mut active = swap(8, SwapType::Reverse, SwapStatus::Burned);
        active
            .update_status(SwapStatus::NftTransferFailed(e()))
            .unwrap();
        state
            .data
            .swap_system
            .swaps
            .insert(active.index.clone(), active);
        install(state);
        let io = FakeIo::new(here());
        assert!(block_on(refund_swaps(&io, &[Nat::from(8u8)])).is_empty());
        let after = read_state(|s| s.data.swap_system.swaps[&Nat::from(8u8)].clone());
        assert_eq!(after.status, SwapStatus::Reimbursed);
        assert_eq!(settlement(8), None);
    }

    fn install_active_transfer_failed(index: u64) {
        let mut state = RuntimeState::default();
        let mut active = swap(index, SwapType::Reverse, SwapStatus::Burned);
        active
            .update_status(SwapStatus::NftTransferFailed(e()))
            .unwrap();
        state
            .data
            .swap_system
            .swaps
            .insert(active.index.clone(), active);
        install(state);
    }

    #[test]
    fn the_swap_calls_own_refund_completes_a_swap_whose_nft_moved_in_spite_of_the_error() {
        install_active_transfer_failed(8);
        store_refund_timestamp(8);
        let io = FakeIo::new(Account::from(user()));
        let complete = block_on(refund_swaps(&io, &[Nat::from(8u8)]));
        assert_eq!(complete, vec![Nat::from(8u8)]);
        let after = read_state(|s| s.data.swap_system.swaps[&Nat::from(8u8)].clone());
        assert_eq!(after.status, SwapStatus::Complete);
        assert!(io.minted.borrow().is_empty(), "no refund on top of the NFT");
        assert_eq!(settlement(8), None);
    }

    /// Another swap took the NFT before this one's transfer: it is with a third party, not the
    /// user. The swap is neither refunded nor `Complete`: a person finds out.
    #[test]
    fn an_nft_another_swap_took_is_neither_refunded_nor_complete() {
        install_active_transfer_failed(8);
        store_refund_timestamp(8);
        let third = Account::from(Principal::from_slice(&[9; 29]));
        let io = FakeIo::new(third);
        assert!(block_on(refund_swaps(&io, &[Nat::from(8u8)])).is_empty());
        let after = read_state(|s| s.data.swap_system.swaps[&Nat::from(8u8)].clone());
        assert!(matches!(after.status, SwapStatus::ReimburseFailed(_)));
        assert!(io.sent.borrow().is_empty(), "no refund call");
        assert_eq!(critical_alerts(), 1);
        assert!(settlement(8).unwrap().manual_check.is_some());

        // the call ends; the settlement does not act on it either
        mutate_state(|s| {
            s.data
                .swap_system
                .finalize_call_swaps(&[Nat::from(8u8)], &BTreeSet::new())
        });
        assert!(matches!(
            block_on(settle_one(&io, &Nat::from(8u8), Attempt::Job)),
            Err(SettleError::Manual(_))
        ));
        assert!(io.sent.borrow().is_empty());
        assert_eq!(critical_alerts(), 1, "raised once");
    }

    /// The settlement finds a failed swap's NFT with a third party: a person, never a close.
    #[test]
    fn the_settlement_never_closes_a_swap_whose_nft_a_third_party_holds() {
        let third = Account::from(Principal::from_slice(&[9; 29]));
        for (swap_type, status) in [
            (SwapType::Forward, SwapStatus::MintFailed(e())),
            (SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        ] {
            setup(vec![swap(1, swap_type, status.clone())]);
            let io = FakeIo::new(third);
            assert!(matches!(
                block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)),
                Err(SettleError::Manual(_))
            ));
            assert_eq!(failed(1).status, status);
            assert!(io.sent.borrow().is_empty() && io.returned.borrow().is_empty());
            assert!(!job_due(
                &failed(1),
                settlement(1).as_ref(),
                read_state(|s| s.env.now_nanos())
            ));
        }
    }

    #[test]
    fn the_swap_calls_own_refund_waits_when_the_owner_is_not_known() {
        install_active_transfer_failed(8);
        let io = FakeIo::new(here());
        *io.owner.borrow_mut() = Err("NFT canister unreachable".to_string());
        assert!(block_on(refund_swaps(&io, &[Nat::from(8u8)])).is_empty());
        let after = read_state(|s| s.data.swap_system.swaps[&Nat::from(8u8)].clone());
        assert!(matches!(after.status, SwapStatus::ReimburseFailed(_)));
        assert!(io.minted.borrow().is_empty());

        // the settlement asks again once the call has ended, and refunds
        *io.owner.borrow_mut() = Ok(here());
        mutate_state(|s| {
            s.data
                .swap_system
                .finalize_call_swaps(&[Nat::from(8u8)], &BTreeSet::new())
        });
        let swap = block_on(settle_one(&io, &Nat::from(8u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(io.minted.borrow().len(), 1);
    }

    fn resolve(index: u64, status: SwapStatus, to: SwapStatus) -> ResolveSwap {
        ResolveSwap {
            index: Nat::from(index),
            status,
            to,
        }
    }

    #[test]
    fn an_sns_resolution_hands_a_swap_back_to_the_settlement() {
        setup(vec![swap(
            1,
            SwapType::Forward,
            SwapStatus::NftTransferredFrom,
        )]);
        let io = FakeIo::new(here());
        // the job raised it for a person
        assert!(block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).is_err());
        let resolutions = vec![resolve(
            1,
            SwapStatus::NftTransferredFrom,
            SwapStatus::MintFailed("checked: no mint in the ledger".to_string()),
        )];
        let text = read_state(|s| {
            check_resolutions(&s.data.swap_system, &s.data.nft_guards, &resolutions)
        })
        .unwrap();
        assert!(text.contains("no GLDT was minted"), "{text}");
        assert!(text.contains("Why it waits for a person"), "{text}");

        mutate_state(|s| {
            let guards = s.data.nft_guards.clone();
            apply_resolutions(&mut s.data.swap_system, &guards, &resolutions)
        })
        .unwrap();
        assert_eq!(settlement(1), None, "the manual check is cleared");
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(*io.returned.borrow(), vec![(nft(1), user())]);
    }

    #[test]
    fn an_sns_resolution_is_checked_against_the_swap_as_it_is() {
        setup(vec![
            swap(1, SwapType::Reverse, SwapStatus::Init),
            swap(2, SwapType::Reverse, SwapStatus::Complete),
        ]);
        let check = |resolutions: Vec<ResolveSwap>| {
            read_state(|s| check_resolutions(&s.data.swap_system, &s.data.nft_guards, &resolutions))
        };
        let burned = || SwapStatus::ReimburseFailed("burned at block 9".to_string());
        assert!(check(vec![]).is_err());
        // the proposal saw another status
        assert!(check(vec![resolve(1, SwapStatus::Burned, burned())]).is_err());
        // the reason text of the status is not compared
        assert!(check(vec![resolve(1, SwapStatus::Init, burned())]).is_ok());
        // a settled swap, an unknown one, or the same one twice
        assert!(check(vec![resolve(
            2,
            SwapStatus::Complete,
            SwapStatus::Reimbursed
        )])
        .is_err());
        assert!(check(vec![resolve(9, SwapStatus::Init, burned())]).is_err());
        assert!(check(vec![
            resolve(1, SwapStatus::Init, burned()),
            resolve(1, SwapStatus::Init, burned())
        ])
        .is_err());
        // a move the table does not allow
        assert!(check(vec![resolve(1, SwapStatus::Init, SwapStatus::Reimbursed)]).is_err());
        // not while an attempt runs on it
        let held = GuardNft::new(nft(1)).unwrap();
        assert!(check(vec![resolve(1, SwapStatus::Init, burned())]).is_err());
        drop(held);

        // a list applies whole or not at all
        let mixed = vec![
            resolve(1, SwapStatus::Init, burned()),
            resolve(2, SwapStatus::Complete, SwapStatus::Reimbursed),
        ];
        assert!(mutate_state(|s| {
            let guards = s.data.nft_guards.clone();
            apply_resolutions(&mut s.data.swap_system, &guards, &mixed)
        })
        .is_err());
        assert_eq!(failed(1).status, SwapStatus::Init);

        // then the refund goes out with a new timestamp
        mutate_state(|s| {
            let guards = s.data.nft_guards.clone();
            apply_resolutions(
                &mut s.data.swap_system,
                &guards,
                &[resolve(1, SwapStatus::Init, burned())],
            )
        })
        .unwrap();
        let io = FakeIo::new(here());
        let swap = block_on(settle_one(&io, &Nat::from(1u8), Attempt::Job)).unwrap();
        assert_eq!(swap.status, SwapStatus::Reimbursed);
        assert_eq!(io.minted.borrow().len(), 1);
    }
}
