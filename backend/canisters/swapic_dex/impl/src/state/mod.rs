//! The canister state: every row in stable maps (`StableStore`) and the event log, changed
//! only through `commit`, which applies one call's changes and appends its event in one
//! synchronous step.

pub mod config;
mod recorder;
pub mod stable_store;
pub mod storable;

use std::cell::RefCell;

use ic_stable_structures::memory_manager::MemoryManager;
use ic_stable_structures::{DefaultMemoryImpl, Memory};
use swapic_dex_core::events::{self, Event, EventKind};
use swapic_dex_core::store::{ApplyError, Changes};
use swapic_dex_core::types::{EventId, PoolId};

use crate::env::Env;
use crate::event_log::EventLog;
use crate::memory;

pub use recorder::{Recorder, Write};
pub use stable_store::StableStore;

/// Why `commit` wrote nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// `apply` refused the changes: rows no operation can produce.
    Refused(ApplyError),
    /// A pool's price does not fit its 160-bit stored field.
    PriceTooLarge(PoolId),
    /// The event could not be encoded.
    Encode,
    /// The event log holds all the memory manager can address, but for the room it keeps for
    /// upgrades.
    LogFull,
}

/// All stored state.
pub struct State<M: Memory> {
    pub store: StableStore<M>,
    pub log: EventLog<M>,
    /// Whether an upgrade runs (`upgrading`): its events may use the room the log keeps for
    /// upgrades. Never stored.
    in_upgrade: bool,
}

impl<M: Memory> State<M> {
    /// Opens every stable structure in `manager`'s memories.
    pub fn init(manager: &MemoryManager<M>) -> Self {
        Self {
            store: StableStore::init(manager),
            log: EventLog::init(manager),
            in_upgrade: false,
        }
    }

    /// Runs `upgrade` as one upgrade: every event it commits may use the room the log keeps
    /// for upgrades, so an upgrade lands on a full log with all it settles.
    pub fn upgrading<R>(&mut self, upgrade: impl FnOnce(&mut Self) -> R) -> R {
        self.in_upgrade = true;
        let result = upgrade(self);
        self.in_upgrade = false;
        result
    }

    /// The one write path. Checks `changes` exactly as `apply` will write them, encodes the
    /// event (time and caller from `env`, chained to the current tip), appends it, writes the
    /// rows, then records and certifies the new tip. Outside `upgrading`, every event must
    /// leave the log the room it keeps for upgrades. On any error nothing is written.
    pub fn commit(
        &mut self,
        env: &impl Env,
        kind: EventKind,
        changes: Changes,
    ) -> Result<EventId, CommitError> {
        let writes = Recorder::record(&self.store, &changes).map_err(CommitError::Refused)?;
        if let Some(pool) = recorder::pool_price_too_large(&writes) {
            return Err(CommitError::PriceTooLarge(pool));
        }
        let event = Event {
            time: env.now(),
            caller: env.caller(),
            kind,
            changes,
            parent_hash: self.store.tip(),
        };
        let bytes = events::encode(&event).map_err(|_| CommitError::Encode)?;
        let appended = if self.in_upgrade {
            self.log.append_upgraded(&bytes)
        } else {
            self.log.append(&bytes)
        };
        let id = appended.map_err(|_| CommitError::LogFull)?;
        recorder::write_all(&mut self.store, writes);
        let tip = events::hash(&bytes);
        self.store.set_tip(tip);
        env.set_certified_data(&tip);
        Ok(id)
    }
}

thread_local! {
    static STATE: RefCell<State<DefaultMemoryImpl>> =
        RefCell::new(memory::with_manager(State::init));
}

/// Runs `f` with the canister state.
pub fn read_state<R>(f: impl FnOnce(&State<DefaultMemoryImpl>) -> R) -> R {
    STATE.with_borrow(f)
}

/// Runs `f` with the canister state, for `commit`.
pub fn mutate_state<R>(f: impl FnOnce(&mut State<DefaultMemoryImpl>) -> R) -> R {
    STATE.with_borrow_mut(f)
}

/// Commits one call's changes and event to the canister state. See `State::commit`.
pub fn commit(env: &impl Env, kind: EventKind, changes: Changes) -> Result<EventId, CommitError> {
    mutate_state(|state| state.commit(env, kind, changes))
}

#[cfg(test)]
mod tests;
