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
use crate::guards::{entry_room, InFlightGuard};
use crate::ledger::{CallTimeout, LedgerClient, LedgerOutcome};
use crate::memory;
use crate::state::{self, read_state, CommitError};
use heap::{Counted, RecordCount};

pub use answer::{answer, Answer, IcrcError};
pub use deposits::credit_view;
pub use deposits::{check_deposit, CheckedDeposit};
pub use deposits::{
    DepositOutcome, LandedDeposit, Refunds, TakenDeposit, Unsaved, LOST_NOT_SAVED_MESSAGE,
};
pub use heap::Reservation;
pub use resolve::{check_resolutions, resolve_transfers, ResolveError, Resolved, MAX_RESOLUTIONS};
pub use waiting::{DepositRequest, WaitingDeposit, WaitingList};
pub use withdrawals::{
    add_withdrawal, check_withdraw, withdrawal_view, CheckedWithdraw, NewWithdrawal, SaveError,
};

/// The largest amount a call may name for a deposit, a swap or a liquidity add: `i128::MAX`,
/// as Uniswap's signed amounts. So an amount plus a ledger fee of up to 2^127 always fits 128
/// bits, and a ledger that refuses such a deposit for its allowance has no reason to name an
/// allowance beyond 128 bits.
pub const MAX_AMOUNT: u128 = i128::MAX.unsigned_abs();

/// The Stuck records of one token at which a user is admitted no new transfer of the token
/// until an SNS upgrade settles some (`TooManyStuckTransfers`); other users are not held
/// back. It is an admission threshold, not a hard cap: a call admitted before the user
/// reached it may still end Stuck, so the user's count can pass it by the calls they had in
/// flight (`max_in_flight_per_caller`). Stuck records hold no place in their token's room, so
/// this threshold is what bounds them: a stopped ledger makes every call to it Stuck on
/// ledgers of another kind, and anyone could otherwise pile them up.
pub const MAX_STUCK_PER_USER: u32 = 32;

/// The most Stuck records of one token in all, every user's and the protocol's. Principals
/// cost nothing, so `MAX_STUCK_PER_USER` alone does not bound them. At this cap no new
/// deposit of the token starts until an SNS upgrade settles some (`TooManyStuckTransfers`
/// with this `max`): it refuses only calls that open a deposit (entries), never a call that
/// only withdraws, so holders can always take their tokens out; the executors of SNS
/// governance are not held back either. Deposits need nothing at stake, so this cap is what
/// bounds the Stuck records free calls can leave. A Stuck withdrawal needs an outage of the
/// ledger and locks `amount + fee` of its owner's balance until it is settled, and the cap of
/// each user still applies to it.
pub const MAX_STUCK_PER_TOKEN: u32 = 10_000;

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

/// One transfer a call opens, for the caps, with the ledger of its token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// A deposit into the DEX: an entry, which may use only the entry part of a room.
    Deposit { token: TokenId, ledger: Principal },
    /// A transfer out of the DEX to a wallet: an exit, which may use a whole room.
    Withdrawal { token: TokenId, ledger: Principal },
}

impl Opening {
    pub fn token(&self) -> TokenId {
        match *self {
            Self::Deposit { token, .. } | Self::Withdrawal { token, .. } => token,
        }
    }

    pub fn ledger(&self) -> Principal {
        match *self {
            Self::Deposit { ledger, .. } | Self::Withdrawal { ledger, .. } => ledger,
        }
    }

    pub fn is_deposit(&self) -> bool {
        matches!(self, Self::Deposit { .. })
    }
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
    /// anything moves, in order: the ledger of each token is up (`LedgerDown`), `caller` has
    /// fewer than `MAX_STUCK_PER_USER` Stuck records of each token and, for a call that opens
    /// a deposit, each token has fewer than `MAX_STUCK_PER_TOKEN` in all
    /// (`TooManyStuckTransfers`), the room of each token
    /// (`TokenBusy`), the open deposits of `caller` in each token it deposits, and the calls
    /// in flight of `caller` and in total (`TooManyInFlight`). `openings` names each transfer
    /// the call opens. A call that opens a deposit is an entry for all its tokens: it may use
    /// only the entry part of each room (`entry_room`), so the exit share stays free for calls
    /// that only withdraw. The guard counts the call until it drops.
    pub fn admit(
        &self,
        caller: Principal,
        openings: &[Opening],
    ) -> Result<InFlightGuard, CommonError> {
        let limits = self.limits();
        check_ledgers_up(openings)?;
        check_stuck(caller, openings)?;
        check_room(openings, &limits)?;
        check_open_deposits(caller, openings, &limits)?;
        if openings.iter().any(Opening::is_deposit) {
            InFlightGuard::entry(caller, &limits)
        } else {
            InFlightGuard::new(caller, &limits)
        }
    }

    /// `admit` for the executors of SNS governance, whose `tokens` each open one withdrawal:
    /// only a down ledger and the rooms of the tokens refuse them. SNS never retries a failed proposal, so the
    /// caps on calls in flight never refuse an executor; the guard still counts it, so other
    /// callers' caps see it.
    pub fn admit_sns(
        &self,
        caller: Principal,
        tokens: &[(TokenId, Principal)],
    ) -> Result<InFlightGuard, CommonError> {
        let openings: Vec<Opening> = tokens
            .iter()
            .map(|&(token, ledger)| Opening::Withdrawal { token, ledger })
            .collect();
        check_ledgers_up(&openings)?;
        check_room(&openings, &self.limits())?;
        Ok(InFlightGuard::counted(caller))
    }

    /// Holds room in `token`'s count for a withdrawal an admitted call opens only after an
    /// await, so calls admitted meanwhile count it. Take it in the message that admitted the
    /// call, and drop it in the step that opens the withdrawal.
    pub fn reserve_withdrawal(&self, token: TokenId) -> Reservation {
        heap::reserve(Counted::withdrawal(token))
    }

    /// The id the next commit's event gets. A record written by that commit names it.
    pub fn next_event(&self) -> EventId {
        read_state(|state| EventId(state.log.len()))
    }

    /// Commits one call's changes and event. Every custody commit goes through here, so the
    /// open transfer counts follow the journal, and a commit that writes a new record makes
    /// sure the settle timer runs.
    pub fn commit(&self, kind: EventKind, changes: Changes) -> Result<EventId, CommitError> {
        let moves = read_state(|state| record_moves(&state.store, &changes));
        let id = fail_point().map_or_else(|| state::commit(&self.env, kind, changes), Err)?;
        moves.opened.iter().copied().for_each(heap::record_opened);
        moves.closed.iter().copied().for_each(heap::record_closed);
        if moves.new_record {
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

    /// After a call to `ledger`, the ledger of `token`, answered `outcome`. Any lost answer
    /// closes the token's switch: a CanisterError or a CanisterReject (the ledger may be
    /// stopped), and a wait that ran out or a lost reply (the ledger may not answer). A ledger
    /// that does not answer is down: every new transfer of the token is refused at once
    /// (`LedgerDown`) until it answers again. The settle timer asks it for its fee in each run
    /// meanwhile (`ping`), so it makes sure a run is scheduled. A reply that does not decode is
    /// an answer: the ledger runs.
    fn note_outcome<T, X>(&self, token: TokenId, ledger: Principal, outcome: &LedgerOutcome<T, X>) {
        if matches!(
            outcome,
            LedgerOutcome::CalleeFailed { .. } | LedgerOutcome::Unknown { .. }
        ) {
            heap::close_switch(token, ledger);
            self.ensure_timer();
        }
    }
}

/// Refuses `LedgerDown` for the first token of `openings` whose ledger is down. Nothing is
/// admitted or written before it.
pub fn check_ledgers_up(openings: &[Opening]) -> Result<(), CommonError> {
    match openings
        .iter()
        .find(|opening| heap::is_down(opening.token()))
    {
        Some(opening) => Err(CommonError::LedgerDown {
            token: opening.ledger(),
        }),
        None => Ok(()),
    }
}

/// Refuses `TooManyStuckTransfers` for the first token of `openings` of which `caller` has
/// `MAX_STUCK_PER_USER` Stuck records (the payer of a Stuck deposit, the owner of a Stuck
/// withdrawal), or, when the call opens any deposit, that has `MAX_STUCK_PER_TOKEN` Stuck
/// records in all. As `check_room` judges it, a call that opens a deposit is an entry for all
/// its tokens; a call that only withdraws is never refused by the token's cap. The user's cap
/// is checked first, so a user at both learns its own. Two counts per token, never the
/// journal.
fn check_stuck(caller: Principal, openings: &[Opening]) -> Result<(), CommonError> {
    let entry = openings.iter().any(Opening::is_deposit);
    let capped = |opening: &Opening| {
        let token = opening.token();
        if heap::stuck(caller, token) >= MAX_STUCK_PER_USER {
            Some(MAX_STUCK_PER_USER)
        } else if entry && heap::stuck_in_token(token) >= MAX_STUCK_PER_TOKEN {
            Some(MAX_STUCK_PER_TOKEN)
        } else {
            None
        }
    };
    match openings
        .iter()
        .find_map(|opening| Some((opening, capped(opening)?)))
    {
        Some((opening, max)) => Err(CommonError::TooManyStuckTransfers {
            token: opening.ledger(),
            max,
        }),
        None => Ok(()),
    }
}

/// Refuses `TokenBusy` for the first token of `openings` without room: what its room holds
/// plus every transfer `openings` opens of it would pass the room. A call that opens any
/// deposit is an entry for all its tokens, as `InFlightGuard::entry` judges it: each may use
/// only the entry part of `max_open_transfers_per_token`, and counts the landed deposits that
/// wait for another leg (`heap::used_room`). So the places a wallet swap holds for its output
/// cannot take the exit share of the output token. A call that only withdraws may use all of
/// each room, and does not count them (`heap::used_room_for_exits`).
fn check_room(openings: &[Opening], limits: &Limits) -> Result<(), CommonError> {
    let entry = openings.iter().any(Opening::is_deposit);
    let busy = openings.iter().find(|opening| {
        let token = opening.token();
        let count = openings
            .iter()
            .filter(|other| other.token() == token)
            .count();
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let (room, used) = if entry {
            (
                entry_room(limits.max_open_transfers_per_token),
                heap::used_room(token),
            )
        } else {
            (
                limits.max_open_transfers_per_token,
                heap::used_room_for_exits(token),
            )
        };
        used.saturating_add(count) > room
    });
    match busy {
        Some(opening) => Err(CommonError::TokenBusy {
            token: opening.ledger(),
        }),
        None => Ok(()),
    }
}

/// The most open deposits one payer may have in one token: waiting calls, reservations and
/// deposit records that are not Stuck. An honest payer opens one deposit for each call it has
/// in flight, so `max_in_flight_per_caller` of them cover every call it may make at once; only
/// a deposit whose answer was lost stays open after its call, until the settle timer settles
/// it or marks it Stuck.
fn open_deposits_cap(limits: &Limits) -> u32 {
    limits.max_in_flight_per_caller
}

/// Refuses `TooManyInFlight` when `payer`, the caller whose wallet pays the deposits of
/// `openings`, would have more open deposits of a token than `open_deposits_cap`. Reads one
/// count per token, never the waiting list. Stuck records are left out by the owner's
/// decision (2026-12-11); they count among the payer's Stuck records (`check_stuck`).
fn check_open_deposits(
    payer: Principal,
    openings: &[Opening],
    limits: &Limits,
) -> Result<(), CommonError> {
    let cap = open_deposits_cap(limits);
    let over = openings
        .iter()
        .filter(|opening| opening.is_deposit())
        .any(|opening| {
            let token = opening.token();
            let count = openings
                .iter()
                .filter(|other| other.is_deposit() && other.token() == token)
                .count();
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            heap::open_deposits(payer, token).saturating_add(count) > cap
        });
    if over {
        Err(CommonError::TooManyInFlight)
    } else {
        Ok(())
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
/// upgrade with code that reads them settles them. Bytes this code wrote always decode, so
/// such entries come only from before an upgrade: `restore` counts them, and this reads that
/// count without reading the waiting list.
pub fn damaged_waiting_deposits() -> u64 {
    heap::damaged()
}

/// Removes the waiting call `attempt` and closes its open count. `false` when it no longer
/// waited. An entry whose bytes do not decode names no token and no payer, so every count is
/// counted again: only a call that sent the entry removes it, which no code path reaches with
/// bytes this code wrote.
fn remove_waiting(attempt: u64) -> bool {
    let (waited, entry) =
        with_waiting(|waiting| (waiting.contains(attempt), waiting.remove(attempt)));
    match entry {
        Some(entry) => heap::closed(Counted::call(&entry.call)),
        None if waited => heap::set_counts(timer::counts()),
        None => {}
    }
    waited
}

/// What custody keeps outside the books, for the integration tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// When the settle timer runs next, if it is scheduled.
    pub timer_at: Option<u64>,
    /// The open transfers of each token: journal records that are not Stuck, and waiting
    /// deposit calls.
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

/// What `token`'s room holds for a call that deposits it: its open transfers and reserved
/// room, its landed deposits included.
#[cfg(test)]
pub fn used_room(token: TokenId) -> u32 {
    heap::used_room(token)
}

/// What `token`'s room holds for a call that only withdraws it: as for a deposit, less its
/// landed deposits that wait for another leg.
#[cfg(test)]
pub fn used_room_for_exits(token: TokenId) -> u32 {
    heap::used_room_for_exits(token)
}

/// How one commit's records move the open counts.
#[derive(Debug, Default)]
struct RecordMoves {
    /// What the records it writes count against, where that changes.
    opened: Vec<RecordCount>,
    /// What the records it deletes or changes counted against before, where that changes.
    closed: Vec<RecordCount>,
    /// Whether it writes a record that was not there.
    new_record: bool,
}

/// How the records `changes` writes move the open counts. A record holds a place in its
/// token's room until it is Stuck, and a deposit record counts against its payer too; a Stuck
/// record counts only against its user (`RecordCount::of`). So one that goes Stuck closes its
/// old count and opens its new one.
fn record_moves(store: &impl Store, changes: &Changes) -> RecordMoves {
    let mut moves = RecordMoves::default();
    for (id, row) in &changes.transfers {
        let before = store.transfer(*id).map(|record| RecordCount::of(&record));
        let after = row.as_ref().map(RecordCount::of);
        moves.new_record |= before.is_none() && after.is_some();
        if before != after {
            moves.closed.extend(before);
            moves.opened.extend(after);
        }
    }
    moves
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
