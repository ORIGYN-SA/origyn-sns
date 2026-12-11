//! Who may call what: the anonymous check, the SNS governance check, the guardian check, and
//! the caps on calls in flight. The in-flight counts are the only guard state; they live on
//! the heap and start at zero after an upgrade, when no call is in flight.

mod ic;

use std::cell::RefCell;
use std::collections::BTreeMap;

use candid::Principal;
use swapic_dex_api_canister::{CommonError, GuardianError};
use swapic_dex_core::types::{Config, Limits};

use crate::state::config::EXIT_SHARE_PERCENT;

pub use ic::caller_is_sns_governance;

/// Refuses the anonymous principal.
pub fn reject_anonymous(caller: Principal) -> Result<(), CommonError> {
    if caller == Principal::anonymous() {
        Err(CommonError::AnonymousCaller)
    } else {
        Ok(())
    }
}

/// Only SNS governance calls the governance methods.
pub fn check_sns_governance(caller: Principal, config: &Config) -> Result<(), String> {
    if caller == config.sns_governance {
        Ok(())
    } else {
        Err(format!(
            "only SNS governance ({}) may call this method",
            config.sns_governance
        ))
    }
}

/// Only a guardian key may pause.
pub fn check_guardian(caller: Principal, config: &Config) -> Result<(), GuardianError> {
    if config.guardians.contains(&caller) {
        Ok(())
    } else {
        Err(GuardianError::NotGuardian)
    }
}

#[derive(Default)]
struct InFlight {
    per_caller: BTreeMap<Principal, u32>,
    total: u32,
}

thread_local! {
    static IN_FLIGHT: RefCell<InFlight> = RefCell::default();
}

/// One call in flight. Dropping it ends the call's count.
#[derive(Debug)]
#[must_use]
pub struct InFlightGuard {
    caller: Principal,
}

impl InFlight {
    /// Counts one more call of `caller`, until the guard drops.
    fn count(&mut self, caller: Principal) -> InFlightGuard {
        let mine = self.per_caller.entry(caller).or_default();
        *mine = mine.saturating_add(1);
        self.total = self.total.saturating_add(1);
        InFlightGuard { caller }
    }
}

impl InFlightGuard {
    /// Counts a call of `caller` until the guard drops, or refuses it when `caller` or the
    /// whole DEX already has as many calls in flight as `limits` allow. This is the rule of an
    /// exit, a call that opens no deposit, such as a withdrawal: it may use the whole pool.
    pub fn new(caller: Principal, limits: &Limits) -> Result<Self, CommonError> {
        Self::within(caller, limits, limits.max_in_flight_total)
    }

    /// `new` for an entry, a call that deposits: the whole DEX's calls in flight are compared
    /// with the entry part of the pool only (`entry_room`), so the exit share stays free for
    /// exits however many deposits wait on their ledgers.
    pub fn entry(caller: Principal, limits: &Limits) -> Result<Self, CommonError> {
        Self::within(caller, limits, entry_room(limits.max_in_flight_total))
    }

    fn within(caller: Principal, limits: &Limits, pool: u32) -> Result<Self, CommonError> {
        IN_FLIGHT.with_borrow_mut(|in_flight| {
            let mine = in_flight.per_caller.get(&caller).copied().unwrap_or(0);
            if mine >= limits.max_in_flight_per_caller || in_flight.total >= pool {
                return Err(CommonError::TooManyInFlight);
            }
            Ok(in_flight.count(caller))
        })
    }

    /// Counts a call of `caller` that no cap refuses, until the guard drops. Other callers'
    /// caps see it in the total.
    pub fn counted(caller: Principal) -> Self {
        IN_FLIGHT.with_borrow_mut(|in_flight| in_flight.count(caller))
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        IN_FLIGHT.with_borrow_mut(|in_flight| {
            let mine = in_flight.per_caller.remove(&self.caller).unwrap_or(0);
            if mine > 1 {
                in_flight.per_caller.insert(self.caller, mine - 1);
            }
            in_flight.total = in_flight.total.saturating_sub(1);
        });
    }
}

/// The part of an admission room that entries may use: all of it but the exit share
/// (`EXIT_SHARE_PERCENT`, rounded down), which only exits use. A room of 4,000 keeps 1,000 for
/// exits; a room below 4 keeps none, so a small room still admits deposits.
pub fn entry_room(room: u32) -> u32 {
    let kept = u64::from(room) * u64::from(EXIT_SHARE_PERCENT) / 100;
    room.saturating_sub(u32::try_from(kept).unwrap_or(room))
}

/// Calls in flight now: of `caller`, and in total.
pub fn in_flight(caller: &Principal) -> (u32, u32) {
    IN_FLIGHT.with_borrow(|in_flight| {
        (
            in_flight.per_caller.get(caller).copied().unwrap_or(0),
            in_flight.total,
        )
    })
}

#[cfg(test)]
mod tests;
