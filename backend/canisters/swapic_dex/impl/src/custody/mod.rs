//! Deposit and withdrawal flows over the transfer journal, the settle timer and the fee
//! refresh.
//!
//! A withdrawal is written to the journal, with `amount + fee` taken from its source, by the
//! commit that starts it; then the DEX calls the ledger and settles the answer in a commit. A
//! deposit saves nothing before its answer: its call waits in the waiting list, and only a
//! landed deposit (credited in one commit) or a lost answer (a journal record) is saved. A
//! record whose answer was lost waits for the settle timer, which sends the identical call
//! again on DFINITY ledgers, or for an SNS upgrade once it is Stuck.
//!
//! Every ledger call has a bounded wait, and code after an await never traps: each outcome is
//! settled by a commit, or left in stable memory for the timer when a commit fails.

mod answer;
mod books;
mod deposits;
mod heap;
mod resolve;
#[cfg(test)]
mod testkit;
mod timer;
mod waiting;
mod withdrawals;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use candid::Principal;
use ic_stable_structures::DefaultMemoryImpl;
use swapic_dex_api_canister::CommonError;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::store::{Changes, Store};
use swapic_dex_core::types::{Account, EventId, Limits, TokenId, TokenInfo};

use crate::env::{Env, IcEnv};
use crate::guards::InFlightGuard;
use crate::ledger::{CallTimeout, LedgerClient};
use crate::memory;
use crate::state::{self, read_state, CommitError};

pub use answer::{answer, Answer, IcrcError};
pub use deposits::credit_view;
pub use deposits::{check_deposit, CheckedDeposit};
pub use deposits::{
    DepositOutcome, LandedDeposit, Refunds, TakenDeposit, Unsaved, LOST_NOT_SAVED_MESSAGE,
};
pub use resolve::{check_resolutions, resolve_transfers, ResolveError, Resolved, MAX_RESOLUTIONS};
pub use waiting::{DepositRequest, WaitingDeposit, WaitingList};
pub use withdrawals::{
    add_withdrawal, check_withdraw, withdrawal_view, CheckedWithdraw, NewWithdrawal, SaveError,
};

/// How long after a call's bounded wait surely ended the DEX treats its answer as lost: 60
/// seconds, in nanoseconds.
pub const AFTER_TIMEOUT_NANOS: u64 = 60_000_000_000;

const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// The ledger client of the canister: the IC's, with the test hooks in integration builds.
#[cfg(not(feature = "inttest"))]
pub type IcLedgerClient = crate::ledger::IcLedger;
#[cfg(feature = "inttest")]
pub type IcLedgerClient = crate::inttest::HookedLedger;

thread_local! {
    static WAITING: RefCell<WaitingList<DefaultMemoryImpl>> =
        RefCell::new(memory::with_manager(WaitingList::init));
}

/// Runs `f` with the canister's waiting list.
pub fn with_waiting<R>(f: impl FnOnce(&mut WaitingList<DefaultMemoryImpl>) -> R) -> R {
    WAITING.with_borrow_mut(f)
}

/// Custody over one IC: its clock and caller, and the ledgers. Clones share the same IC.
#[derive(Clone)]
pub struct Custody<E, L> {
    env: E,
    ledger: L,
}

/// Custody of the canister on the IC.
pub fn ic() -> Custody<IcEnv, IcLedgerClient> {
    Custody::new(IcEnv, IcLedgerClient::default())
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    pub fn new(env: E, ledger: L) -> Self {
        Self { env, ledger }
    }

    pub fn env(&self) -> &E {
        &self.env
    }

    fn limits(&self) -> Limits {
        read_state(|state| state.store.config().limits)
    }

    /// The bounded wait of a ledger call sent now. A call keeps the wait it was sent with in
    /// its hold. A deposit's waiting entry keeps only when its call went out, so the settle
    /// timer judges an entry no call holds by the wait in force now (`stale_after`). That
    /// stays safe while the smallest `lost_after` outlasts the longest wait a call can have
    /// been sent with, which a test pins.
    fn timeout(&self) -> CallTimeout {
        CallTimeout {
            seconds: self.limits().ledger_call_timeout_seconds,
        }
    }

    /// `lost_after` for a call sent now. It judges only what no running call holds: a call
    /// already sent is judged by its own timeout.
    fn stale_after(&self) -> u64 {
        lost_after(self.timeout())
    }

    /// The caps of a call that reaches a ledger, checked after every other check and before
    /// anything moves: the open transfers of each of `tokens` (`TokenBusy`), then the calls in
    /// flight of `caller` and in total (`TooManyInFlight`). `tokens` names each transfer the
    /// call opens, with its token's ledger. The guard counts the call until it drops.
    pub fn admit(
        &self,
        caller: Principal,
        tokens: &[(TokenId, Principal)],
    ) -> Result<InFlightGuard, CommonError> {
        let limits = self.limits();
        check_room(tokens, &limits)?;
        InFlightGuard::new(caller, &limits)
    }

    /// `admit` for the executors of SNS governance: only the open transfers of each token
    /// refuse them. SNS never retries a failed proposal, so the caps on calls in flight never
    /// refuse an executor; the guard still counts it, so other callers' caps see it.
    pub fn admit_sns(
        &self,
        caller: Principal,
        tokens: &[(TokenId, Principal)],
    ) -> Result<InFlightGuard, CommonError> {
        check_room(tokens, &self.limits())?;
        Ok(InFlightGuard::counted(caller))
    }

    /// The id the next commit's event gets. A record written by that commit names it.
    pub fn next_event(&self) -> EventId {
        read_state(|state| EventId(state.log.len()))
    }

    /// Commits one call's changes and event. Every custody commit goes through here, so the
    /// open transfer counts follow the journal, and a commit that writes a new record makes
    /// sure the settle timer runs.
    pub fn commit(&self, kind: EventKind, changes: Changes) -> Result<EventId, CommitError> {
        let (opened, closed) = read_state(|state| record_moves(&state.store, &changes));
        let id = fail_point().map_or_else(|| state::commit(&self.env, kind, changes), Err)?;
        opened.iter().copied().for_each(heap::opened);
        closed.iter().copied().for_each(heap::closed);
        if !opened.is_empty() {
            self.ensure_timer();
        }
        Ok(id)
    }

    /// Commits like `commit`, and in the same step removes the waiting deposits `saved`, whose
    /// answers this commit saves. Exactly one path saves each answer: a deposit named twice,
    /// or one that no longer waits (the settle timer took it over), refuses the commit. On an
    /// error nothing changes.
    pub fn commit_saving(
        &self,
        kind: EventKind,
        changes: Changes,
        saved: &[u64],
    ) -> Result<EventId, SaveError> {
        if let Some(attempt) = repeated(saved.iter().copied()) {
            return Err(SaveError::RepeatedDeposit(attempt));
        }
        let taken = with_waiting(|waiting| {
            saved
                .iter()
                .copied()
                .find(|attempt| !waiting.contains(*attempt))
        });
        if let Some(attempt) = taken {
            return Err(SaveError::NotWaiting(attempt));
        }
        let id = self.commit(kind, changes).map_err(SaveError::Commit)?;
        for attempt in saved {
            remove_waiting(*attempt);
        }
        Ok(id)
    }
}

/// Refuses `TokenBusy` for the first of `tokens` without room: its open transfers plus the
/// transfers `tokens` names for it would pass `max_open_transfers_per_token`.
fn check_room(tokens: &[(TokenId, Principal)], limits: &Limits) -> Result<(), CommonError> {
    let busy = tokens.iter().find(|(token, _)| {
        let opening = tokens.iter().filter(|(other, _)| other == token).count();
        let opening = u32::try_from(opening).unwrap_or(u32::MAX);
        heap::open_count(*token).saturating_add(opening) > limits.max_open_transfers_per_token
    });
    match busy {
        Some((_, ledger)) => Err(CommonError::TokenBusy { token: *ledger }),
        None => Ok(()),
    }
}

/// How long after a call with the bounded wait `timeout` went out its answer counts as lost,
/// in nanoseconds: the wait plus 60 seconds. A hold lasts as long after its last call.
fn lost_after(timeout: CallTimeout) -> u64 {
    u64::from(timeout.seconds)
        .saturating_mul(NANOS_PER_SECOND)
        .saturating_add(AFTER_TIMEOUT_NANOS)
}

/// The first attempt number that `attempts` names twice, if any.
fn repeated(attempts: impl IntoIterator<Item = u64>) -> Option<u64> {
    let mut seen = BTreeSet::new();
    attempts.into_iter().find(|attempt| !seen.insert(*attempt))
}

/// The waiting entries whose bytes do not decode. They count nowhere and stay until an
/// upgrade with code that reads them settles them.
pub fn damaged_waiting_deposits() -> u64 {
    with_waiting(|waiting| waiting.damaged_count())
}

/// Removes the waiting call `attempt` and closes its open count. `false` when it no longer
/// waited. An entry whose bytes do not decode names no token, so the counts are counted
/// again.
fn remove_waiting(attempt: u64) -> bool {
    let (waited, entry) =
        with_waiting(|waiting| (waiting.contains(attempt), waiting.remove(attempt)));
    match entry {
        Some(entry) => heap::closed(entry.call.token),
        None if waited => heap::set_open_counts(timer::open_counts()),
        None => {}
    }
    waited
}

/// What custody keeps outside the books, for the integration tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// When the settle timer runs next, if it is scheduled.
    pub timer_at: Option<u64>,
    /// The open transfers of each token: journal records and waiting deposit calls.
    pub open: BTreeMap<TokenId, u32>,
    /// The deposit calls whose answers are not saved yet, by attempt number.
    pub waiting: Vec<(u64, WaitingDeposit)>,
}

/// What custody keeps outside the books now.
pub fn snapshot() -> Snapshot {
    Snapshot {
        timer_at: heap::timer_at(),
        open: heap::open_counts(),
        waiting: with_waiting(|waiting| waiting.entries()),
    }
}

/// The tokens of the records `changes` writes new, and of those it deletes.
fn record_moves(store: &impl Store, changes: &Changes) -> (Vec<TokenId>, Vec<TokenId>) {
    let mut opened = Vec::new();
    let mut closed = Vec::new();
    for (id, row) in &changes.transfers {
        match (store.transfer(*id), row) {
            (None, Some(record)) => opened.extend([record.token]),
            (Some(record), None) => closed.extend([record.token]),
            _ => {}
        }
    }
    (opened, closed)
}

/// The approved token of `ledger`, refused while it is paused.
fn usable_token(
    store: &impl Store,
    ledger: &Principal,
) -> Result<(TokenId, TokenInfo), CommonError> {
    let token = store
        .token_by_ledger(ledger)
        .and_then(|id| Some((id, store.token(id)?)))
        .ok_or(CommonError::TokenNotApproved { token: *ledger })?;
    if token.1.paused {
        return Err(CommonError::TokenPaused { token: *ledger });
    }
    Ok(token)
}

/// `account` as an ICRC ledger names it.
fn icrc_account(account: &Account) -> icrc_ledger_types::icrc1::account::Account {
    icrc_ledger_types::icrc1::account::Account {
        owner: account.owner,
        subaccount: account.wire_subaccount(),
    }
}

#[cfg(test)]
thread_local! {
    static FAILING_COMMITS: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// In tests, after `skip` more custody commits the next `count` fail as if the event log
/// were full.
#[cfg(test)]
pub fn fail_commits(skip: u32, count: u32) {
    FAILING_COMMITS.with(|failing| failing.set((skip, count)));
}

#[cfg(test)]
fn fail_point() -> Option<CommitError> {
    FAILING_COMMITS.with(|failing| match failing.get() {
        (0, 0) => None,
        (0, count) => {
            failing.set((0, count - 1));
            Some(CommitError::LogFull)
        }
        (skip, count) => {
            failing.set((skip - 1, count));
            None
        }
    })
}

#[cfg(not(test))]
fn fail_point() -> Option<CommitError> {
    None
}

#[cfg(test)]
mod tests;
