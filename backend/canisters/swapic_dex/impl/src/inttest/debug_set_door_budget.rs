use std::cell::Cell;

use ic_cdk::update;

use crate::limits::door::DOOR_BUDGET;

thread_local! {
    /// The door's budget a test set in place of `DOOR_BUDGET`. On the heap: an upgrade puts
    /// the default back.
    static BUDGET: Cell<Option<u64>> = const { Cell::new(None) };
    /// The instructions the message had run when the door's meter was last asked.
    static LAST_CHECK: Cell<u64> = const { Cell::new(0) };
}

/// Sets the door's instruction budget, or with `None` puts `DOOR_BUDGET` back, and returns the
/// budget the door now has. A test lowers it to see the door refuse a swap it cannot check to
/// the end.
#[update(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_set_door_budget(budget: Option<u64>) -> u64 {
    BUDGET.set(budget);
    door_budget()
}

/// The door's instruction budget.
pub fn door_budget() -> u64 {
    BUDGET.get().unwrap_or(DOOR_BUDGET)
}

/// Keeps `ran`, the instructions the message had run when the door's meter was asked.
pub fn record_check(ran: u64) {
    LAST_CHECK.set(ran);
}

/// The instructions the message had run when the door's meter was last asked.
pub fn last_check() -> u64 {
    LAST_CHECK.get()
}
