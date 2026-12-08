//! The event log: every event's stored bytes, in order, in a stable log. `State::commit` is
//! the only writer; the tip hash lives in the counters and is certified after every append.

use ic_stable_structures::memory_manager::{MemoryManager, VirtualMemory};
use ic_stable_structures::{Memory, StableLog};
use swapic_dex_core::types::EventId;

use crate::memory;

/// The most bytes of events one page returns (stored bytes for `get_event_bytes`, candid
/// bytes for `get_events`), well under the IC's 2 MiB reply limit.
pub const PAGE_BYTE_CAP: usize = 1_500_000;

/// The event log's memories hold all the memory manager can address: nothing was appended.
/// (When stable memory itself cannot grow, the memory manager traps instead.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogFull;

/// Every event's stored bytes.
pub struct EventLog<M: Memory> {
    log: StableLog<Vec<u8>, VirtualMemory<M>, VirtualMemory<M>>,
}

impl<M: Memory> EventLog<M> {
    /// Opens the log in `manager`'s memories: empty on a fresh install, the stored events
    /// after an upgrade.
    pub fn init(manager: &MemoryManager<M>) -> Self {
        Self {
            log: StableLog::init(
                manager.get(memory::EVENTS_INDEX),
                manager.get(memory::EVENTS_DATA),
            ),
        }
    }

    /// The number of events, which is also the id the next event gets.
    pub fn len(&self) -> u64 {
        self.log.len()
    }

    pub fn is_empty(&self) -> bool {
        self.log.is_empty()
    }

    /// The stored bytes of event `id`.
    pub fn get(&self, id: EventId) -> Option<Vec<u8>> {
        self.log.get(id.0)
    }

    /// Stores `bytes` as the next event. Only `State::commit` calls it.
    pub(crate) fn append(&mut self, bytes: &Vec<u8>) -> Result<EventId, LogFull> {
        self.log.append(bytes).map(EventId).map_err(|_| LogFull)
    }

    /// Up to `length` events from `start`, at most `byte_cap` stored bytes in all. The first
    /// event comes whatever its size, so a page from an existing event is never empty and a
    /// reader always moves forward.
    pub fn page(&self, start: u64, length: usize, byte_cap: usize) -> Vec<(EventId, Vec<u8>)> {
        let mut page = Vec::new();
        let mut bytes = 0usize;
        let mut id = start;
        while page.len() < length {
            let Some(event) = self.log.get(id) else {
                break;
            };
            bytes = bytes.saturating_add(event.len());
            if bytes > byte_cap && !page.is_empty() {
                break;
            }
            page.push((EventId(id), event));
            id = id.saturating_add(1);
        }
        page
    }
}

#[cfg(test)]
mod tests;
