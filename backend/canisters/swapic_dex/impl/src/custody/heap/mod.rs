//! What custody keeps on the heap: the open transfers of each token (journal records and
//! waiting deposits), the holds of running calls on records and waiting entries, the waiting
//! deposits the settle timer took over from calls that still run, and the settle timer's
//! state. All of it starts empty after an upgrade, when no call is in flight; `restore`
//! counts the open transfers again from stable memory.

use std::cell::RefCell;
use std::collections::BTreeMap;

use swapic_dex_core::journal::TransferRecord;
use swapic_dex_core::types::{TokenId, TransferId};

use super::lost_after;
use crate::ledger::CallTimeout;

#[derive(Default)]
struct Heap {
    open: BTreeMap<TokenId, u32>,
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

/// The open transfers of `token`.
pub fn open_count(token: TokenId) -> u32 {
    HEAP.with_borrow(|heap| heap.open.get(&token).copied().unwrap_or(0))
}

/// One more open transfer of `token`.
pub fn opened(token: TokenId) {
    HEAP.with_borrow_mut(|heap| {
        let count = heap.open.entry(token).or_insert(0);
        *count = count.saturating_add(1);
    });
}

/// One open transfer of `token` fewer.
pub fn closed(token: TokenId) {
    HEAP.with_borrow_mut(|heap| {
        let count = heap
            .open
            .get(&token)
            .copied()
            .unwrap_or(0)
            .saturating_sub(1);
        if count == 0 {
            heap.open.remove(&token);
        } else {
            heap.open.insert(token, count);
        }
    });
}

/// Replaces every count, after an upgrade.
pub fn set_open_counts(counts: BTreeMap<TokenId, u32>) {
    HEAP.with_borrow_mut(|heap| heap.open = counts);
}

/// Every token with open transfers and its count.
pub fn open_counts() -> BTreeMap<TokenId, u32> {
    HEAP.with_borrow(|heap| heap.open.clone())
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
