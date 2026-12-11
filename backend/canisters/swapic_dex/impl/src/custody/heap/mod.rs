//! What custody keeps on the heap: the open transfers of each token (journal records and
//! waiting deposits) and the open deposits of each payer and token, the room running calls
//! hold for transfers they open after an await, the landed deposits that wait only for their
//! call's commit, the waiting entries whose bytes do not decode, the holds of running calls on
//! records and waiting entries, the waiting deposits the settle timer took over from calls
//! that still run, and the settle timer's state. All of it starts empty after an upgrade,
//! when no call is in flight; `restore` counts the open transfers, the open deposits and the
//! damaged entries again from stable memory.

use std::cell::RefCell;
use std::collections::BTreeMap;

use candid::Principal;
use swapic_dex_core::journal::{DepositCall, TransferKind, TransferRecord, TransferState};
use swapic_dex_core::types::{TokenId, TransferId};

use super::lost_after;
use crate::ledger::CallTimeout;

#[derive(Default)]
struct Heap {
    open: BTreeMap<TokenId, u32>,
    /// The open deposits of each payer and token: deposit records that are not Stuck and
    /// waiting deposit calls.
    deposits: BTreeMap<(Principal, TokenId), u32>,
    /// Room running calls hold for transfers they open only after an await. Kept apart from
    /// the open counts, which a recount from stable memory replaces.
    reserved: BTreeMap<TokenId, u32>,
    reserved_deposits: BTreeMap<(Principal, TokenId), u32>,
    /// Landed deposits of each token that wait only for their call's commit or refund.
    landed: BTreeMap<TokenId, u32>,
    /// Waiting entries whose bytes do not decode, as `restore` counted them.
    damaged: u64,
    holds: BTreeMap<Held, Hold>,
    /// The number the next hold gets.
    next_hold: u64,
    taken: BTreeMap<u64, Taken>,
    timer_at: Option<u64>,
    cursor: Option<TransferId>,
}

thread_local! {
    static HEAP: RefCell<Heap> = RefCell::default();
}

/// What a running call works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Held {
    Transfer(TransferId),
    /// A waiting deposit, by attempt number.
    Waiting(u64),
}

/// One running call's hold: its number, when its last ledger call went out, and the bounded
/// wait of every ledger call made under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hold {
    number: u64,
    since: u64,
    timeout: CallTimeout,
}

impl Hold {
    /// Whether the hold still counts at `now`: the bounded wait of its last call and 60 seconds
    /// more have not passed.
    fn counts_at(&self, now: u64) -> bool {
        now.saturating_sub(self.since) <= lost_after(self.timeout)
    }
}

/// A running call's hold on a journal record or a waiting entry, so no second call for it
/// starts. Each hold is one attempt: it has a number of its own, and the bounded wait its
/// ledger calls use is fixed when it is taken, so a later change of the timeout never cuts a
/// call's wait short. Dropping the guard ends the hold, also when a callback traps and ic-cdk
/// drops the call's future. A hold whose last call's wait and 60 seconds more have passed no
/// longer counts: another call may take the key over, and this one is no longer current.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct HoldGuard {
    key: Held,
    number: u64,
    timeout: CallTimeout,
}

/// Takes the hold on `key` at `now`, for ledger calls with the bounded wait `timeout`, unless a
/// hold that still counts is in place.
pub fn hold(key: Held, now: u64, timeout: CallTimeout) -> Option<HoldGuard> {
    HEAP.with_borrow_mut(|heap| {
        if held_at(heap, key, now) {
            return None;
        }
        let number = heap.next_hold;
        // One hold a call: 2^64 of them never happen.
        heap.next_hold = number.saturating_add(1);
        let held = Hold {
            number,
            since: now,
            timeout,
        };
        heap.holds.insert(key, held);
        Some(HoldGuard {
            key,
            number,
            timeout,
        })
    })
}

/// Whether a call holds `key` at `now`, judged by the bounded wait of that call.
pub fn is_held(key: Held, now: u64) -> bool {
    HEAP.with_borrow(|heap| held_at(heap, key, now))
}

fn held_at(heap: &Heap, key: Held, now: u64) -> bool {
    heap.holds.get(&key).is_some_and(|hold| hold.counts_at(now))
}

impl HoldGuard {
    /// The bounded wait of every ledger call made under this hold.
    pub fn timeout(&self) -> CallTimeout {
        self.timeout
    }

    /// Whether this hold is still the one on its key: no other call took the key over since it
    /// was taken. An answer to a call made under a hold that is no longer current may have
    /// been overtaken by the identical call of the newer hold.
    pub fn is_current(&self) -> bool {
        HEAP.with_borrow(|heap| self.owns(heap))
    }

    /// A new call under this hold starts at `now`: the hold counts from it, with the same
    /// wait. A hold that another call took over stays with that call.
    pub fn renew(&self, now: u64) {
        HEAP.with_borrow_mut(|heap| {
            let hold = heap
                .holds
                .get_mut(&self.key)
                .filter(|hold| hold.number == self.number);
            if let Some(hold) = hold {
                hold.since = now;
            }
        });
    }

    fn owns(&self, heap: &Heap) -> bool {
        heap.holds
            .get(&self.key)
            .is_some_and(|hold| hold.number == self.number)
    }
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        HEAP.with_borrow_mut(|heap| {
            if self.owns(heap) {
                heap.holds.remove(&self.key);
            }
            // Only the call that sent a deposit holds its attempt, and it is done with it.
            if let Held::Waiting(attempt) = self.key {
                heap.taken.remove(&attempt);
            }
        });
    }
}

/// A waiting deposit the settle timer saved as a journal record while the call that sent it
/// still held it, its answer not saved yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    /// The record the timer saved the call as.
    pub transfer: TransferId,
    /// That record as the timer saved it, until the timer sends its call again.
    pub unsent: Option<TransferRecord>,
}

/// The settle timer saved the waiting deposit `attempt` as `record`. Kept only while a call
/// holds `attempt`, and until that hold ends: the call's answer then names the record, also
/// once it is closed.
pub fn note_taken(attempt: u64, record: TransferRecord) {
    HEAP.with_borrow_mut(|heap| {
        if heap.holds.contains_key(&Held::Waiting(attempt)) {
            let taken = Taken {
                transfer: record.id,
                unsent: Some(record),
            };
            heap.taken.insert(attempt, taken);
        }
    });
}

/// The settle timer sends the call of the record `transfer` again now.
pub fn note_resend(transfer: TransferId) {
    HEAP.with_borrow_mut(|heap| {
        for taken in heap.taken.values_mut() {
            if taken.transfer == transfer {
                taken.unsent = None;
            }
        }
    });
}

/// The record the settle timer saved the waiting deposit `attempt` as, while a call holds it.
pub fn taken(attempt: u64) -> Option<Taken> {
    HEAP.with_borrow(|heap| heap.taken.get(&attempt).cloned())
}

/// What one open transfer counts against: the room of its token and, for a deposit that is
/// not Stuck, the open deposits of its payer in that token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counted {
    pub token: TokenId,
    /// The principal whose wallet pays, for a deposit that is not Stuck.
    pub payer: Option<Principal>,
}

impl Counted {
    pub fn deposit(token: TokenId, payer: Principal) -> Self {
        Self {
            token,
            payer: Some(payer),
        }
    }

    pub fn withdrawal(token: TokenId) -> Self {
        Self { token, payer: None }
    }

    /// A journal record: a deposit counts against its payer too, until it is Stuck. By the
    /// owner's decision (2026-12-11) no payer is blocked by its own Stuck deposits; they
    /// still count in their token's room.
    pub fn record(record: &TransferRecord) -> Self {
        let payer = match (&record.kind, &record.state) {
            (_, TransferState::Stuck { .. }) | (TransferKind::Withdrawal { .. }, _) => None,
            (TransferKind::Deposit { from }, _) => Some(from.owner),
        };
        Self {
            token: record.token,
            payer,
        }
    }

    /// A waiting deposit call.
    pub fn call(call: &DepositCall) -> Self {
        Self::deposit(call.token, call.from.owner)
    }
}

/// Every count `restore` rebuilds from stable memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub open: BTreeMap<TokenId, u32>,
    pub deposits: BTreeMap<(Principal, TokenId), u32>,
    pub damaged: u64,
}

impl Counts {
    /// Counts one more open transfer.
    pub fn add(&mut self, counted: Counted) {
        count_up(&mut self.open, counted.token);
        if let Some(payer) = counted.payer {
            count_up(&mut self.deposits, (payer, counted.token));
        }
    }
}

fn count_up<K: Ord>(counts: &mut BTreeMap<K, u32>, key: K) {
    let count = counts.entry(key).or_insert(0);
    *count = count.saturating_add(1);
}

/// One fewer of `key`. A count that reaches zero leaves the map, so the maps stay as small as
/// what is open.
fn count_down<K: Ord>(counts: &mut BTreeMap<K, u32>, key: K) {
    match counts.get_mut(&key) {
        Some(count) if *count > 1 => *count -= 1,
        Some(_) => {
            counts.remove(&key);
        }
        None => {}
    }
}

fn count_of<K: Ord>(counts: &BTreeMap<K, u32>, key: &K) -> u32 {
    counts.get(key).copied().unwrap_or(0)
}

/// The open transfers of `token`.
#[cfg(test)]
pub fn open_count(token: TokenId) -> u32 {
    HEAP.with_borrow(|heap| count_of(&heap.open, &token))
}

/// What the room of `token` holds for a call that deposits it: its open transfers and the room
/// running calls hold for it. A landed deposit still counts here: its call ends by crediting
/// it, or by sending it back as a refund or a leftover, which opens without admission. Were
/// entries to take its place, those exits would take the token past its room. One map read
/// each, whatever is open.
pub fn used_room(token: TokenId) -> u32 {
    HEAP.with_borrow(|heap| {
        count_of(&heap.open, &token).saturating_add(count_of(&heap.reserved, &token))
    })
}

/// What the room of `token` holds for a call that only withdraws it: `used_room` less the
/// landed deposits that wait only for another leg of their call. A ledger that holds that leg
/// cannot make the token busy for exits: its landed deposits fill at most the entry part of
/// the room, as entries count them.
pub fn used_room_for_exits(token: TokenId) -> u32 {
    let landed = HEAP.with_borrow(|heap| count_of(&heap.landed, &token));
    used_room(token).saturating_sub(landed)
}

/// The open deposits `payer` has in `token`, with the ones running calls hold room for. One map
/// read each, however many deposits wait.
pub fn open_deposits(payer: Principal, token: TokenId) -> u32 {
    HEAP.with_borrow(|heap| {
        let key = (payer, token);
        count_of(&heap.deposits, &key).saturating_add(count_of(&heap.reserved_deposits, &key))
    })
}

/// One more open transfer.
pub fn opened(counted: Counted) {
    HEAP.with_borrow_mut(|heap| {
        count_up(&mut heap.open, counted.token);
        if let Some(payer) = counted.payer {
            count_up(&mut heap.deposits, (payer, counted.token));
        }
    });
}

/// One open transfer fewer.
pub fn closed(counted: Counted) {
    HEAP.with_borrow_mut(|heap| {
        count_down(&mut heap.open, counted.token);
        if let Some(payer) = counted.payer {
            count_down(&mut heap.deposits, (payer, counted.token));
        }
    });
}

/// Replaces every count `restore` rebuilds, after an upgrade.
pub fn set_counts(counts: Counts) {
    HEAP.with_borrow_mut(|heap| {
        heap.open = counts.open;
        heap.deposits = counts.deposits;
        heap.damaged = counts.damaged;
    });
}

/// Every token with open transfers and its count.
pub fn open_counts() -> BTreeMap<TokenId, u32> {
    HEAP.with_borrow(|heap| heap.open.clone())
}

/// The waiting entries whose bytes do not decode, as `restore` counted them.
pub fn damaged() -> u64 {
    HEAP.with_borrow(|heap| heap.damaged)
}

/// Room a running call holds for one transfer it opens only after an await: a wallet swap's
/// output, or a deposit while its allowance is read. It counts with the open transfers of its
/// token, and a deposit's with its payer's open deposits, so calls admitted meanwhile see it.
/// Drop it in the step that opens the transfer, whose count then takes its place; a call that
/// ends without opening it gives the room back as it drops, also when a callback traps and
/// ic-cdk drops the call's future.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Reservation(Counted);

/// Holds room for one transfer until the reservation drops.
pub fn reserve(counted: Counted) -> Reservation {
    HEAP.with_borrow_mut(|heap| {
        count_up(&mut heap.reserved, counted.token);
        if let Some(payer) = counted.payer {
            count_up(&mut heap.reserved_deposits, (payer, counted.token));
        }
    });
    Reservation(counted)
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let Counted { token, payer } = self.0;
        HEAP.with_borrow_mut(|heap| {
            count_down(&mut heap.reserved, token);
            if let Some(payer) = payer {
                count_down(&mut heap.reserved_deposits, (payer, token));
            }
        });
    }
}

/// A landed deposit that waits only for its call's commit or refund. Its own ledger call
/// answered, so exits of its token do not count it (`used_room_for_exits`): another ledger's
/// delay on the call's other leg must not keep a withdrawal of this token from starting.
/// Entries still count it, as it may come back as a refund or a leftover. Dropping it, at the
/// call's commit or refund or when a trap drops the call's future, counts it for exits again
/// while its waiting entry stays.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct LandedGuard(TokenId);

/// Keeps one landed deposit of `token` out of the room exits see until the guard drops.
pub fn landed(token: TokenId) -> LandedGuard {
    HEAP.with_borrow_mut(|heap| count_up(&mut heap.landed, token));
    LandedGuard(token)
}

impl Drop for LandedGuard {
    fn drop(&mut self) {
        HEAP.with_borrow_mut(|heap| count_down(&mut heap.landed, self.0));
    }
}

/// When the settle timer runs next, if it is scheduled.
pub fn timer_at() -> Option<u64> {
    HEAP.with_borrow(|heap| heap.timer_at)
}

pub fn set_timer_at(at: Option<u64>) {
    HEAP.with_borrow_mut(|heap| heap.timer_at = at);
}

/// The last record the settle timer looked at.
pub fn cursor() -> Option<TransferId> {
    HEAP.with_borrow(|heap| heap.cursor)
}

pub fn set_cursor(cursor: Option<TransferId>) {
    HEAP.with_borrow_mut(|heap| heap.cursor = cursor);
}

/// Forgets everything, as an upgrade does.
#[cfg(test)]
pub fn reset() {
    HEAP.with_borrow_mut(|heap| *heap = Heap::default());
}

#[cfg(test)]
mod tests;
