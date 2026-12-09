//! What custody keeps on the heap: the open transfers of each token (journal records and
//! waiting deposits), the holds of running calls on records and waiting entries, and the
//! settle timer's state. All of it starts empty after an upgrade, when no call is in flight;
//! `restore` counts the open transfers again from stable memory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use swapic_dex_core::types::{TokenId, TransferId};

#[derive(Default)]
struct Heap {
    open: BTreeMap<TokenId, u32>,
    holds: BTreeMap<Held, u64>,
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

/// A running call's hold on a journal record or a waiting entry, so no second call for it
/// starts. Dropping the guard ends the hold, also when a callback traps and ic-cdk drops the
/// call's future. A hold older than the backstop no longer counts.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct HoldGuard {
    key: Held,
    since: Cell<u64>,
}

/// Takes the hold on `key` at `now`, unless a hold taken at most `backstop` nanoseconds ago is
/// in place.
pub fn hold(key: Held, now: u64, backstop: u64) -> Option<HoldGuard> {
    HEAP.with_borrow_mut(|heap| {
        if held_at(heap, key, now, backstop) {
            return None;
        }
        heap.holds.insert(key, now);
        Some(HoldGuard {
            key,
            since: Cell::new(now),
        })
    })
}

/// Whether a call holds `key` at `now`.
pub fn is_held(key: Held, now: u64, backstop: u64) -> bool {
    HEAP.with_borrow(|heap| held_at(heap, key, now, backstop))
}

fn held_at(heap: &Heap, key: Held, now: u64, backstop: u64) -> bool {
    heap.holds
        .get(&key)
        .is_some_and(|since| now.saturating_sub(*since) <= backstop)
}

impl HoldGuard {
    /// A new call for the same key starts at `now`: the backstop counts from it. A hold that
    /// another call took over stays with that call.
    pub fn renew(&self, now: u64) {
        HEAP.with_borrow_mut(|heap| {
            if heap.holds.get(&self.key) == Some(&self.since.get()) {
                heap.holds.insert(self.key, now);
                self.since.set(now);
            }
        });
    }
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        HEAP.with_borrow_mut(|heap| {
            if heap.holds.get(&self.key) == Some(&self.since.get()) {
                heap.holds.remove(&self.key);
            }
        });
    }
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
