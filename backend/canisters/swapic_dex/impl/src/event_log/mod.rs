//! The event log: every event's stored bytes, in order, in a stable log. `State::commit` is
//! the only writer; the tip hash lives in the counters and is certified after every append.
//!
//! Every event outside an upgrade leaves `UPGRADE_ROOM_BYTES` free in both of the log's
//! memories, grown ahead while the memory manager has buckets left. Once it has none, those
//! events are refused, but an upgrade still lands: its events (`Upgraded`, and those of the
//! Stuck transfers it settles) use that room. So a log filled with cheap events never blocks
//! the upgrade that fixes the DEX.

use ic_stable_structures::memory_manager::{MemoryManager, VirtualMemory};
use ic_stable_structures::{Memory, StableLog};
use swapic_dex_core::types::EventId;

use crate::memory;

/// The most bytes of events one page returns (stored bytes for `get_event_bytes`, candid
/// bytes for `get_events`), well under the IC's 2 MiB reply limit.
pub const PAGE_BYTE_CAP: usize = 1_500_000;

/// The bytes every event outside an upgrade leaves free in each of the log's memories: one
/// wasm page, room for the largest upgrade, which settles `MAX_RESOLUTIONS` Stuck transfers
/// (`custody::resolve`).
pub const UPGRADE_ROOM_BYTES: u64 = 65_536;

const WASM_PAGE_BYTES: u64 = 65_536;

/// The bytes of one entry of the log's index.
const INDEX_ENTRY_BYTES: u64 = 8;

/// The event log's memories hold all the memory manager can address, but for the room kept
/// for upgrades: nothing was appended. (When stable memory itself cannot grow, the memory
/// manager traps instead.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogFull;

/// Every event's stored bytes.
pub struct EventLog<M: Memory> {
    log: StableLog<Vec<u8>, VirtualMemory<M>, VirtualMemory<M>>,
    /// The log's two memories once more, to see how much they hold and to grow them ahead.
    index: VirtualMemory<M>,
    data: VirtualMemory<M>,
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
            index: manager.get(memory::EVENTS_INDEX),
            data: manager.get(memory::EVENTS_DATA),
        }
    }

    /// The number of events, which is also the id the next event gets.
    pub fn len(&self) -> u64 {
        self.log.len()
    }

    pub fn is_empty(&self) -> bool {
        self.log.is_empty()
    }

    /// The bytes the log uses: its index and its stored events, headers included.
    pub fn bytes(&self) -> u64 {
        self.log
            .index_size_bytes()
            .saturating_add(self.log.data_size_bytes())
    }

    /// The stored bytes of event `id`.
    pub fn get(&self, id: EventId) -> Option<Vec<u8>> {
        self.log.get(id.0)
    }

    /// Stores `bytes` as the next event, one committed outside an upgrade, and leaves
    /// `UPGRADE_ROOM_BYTES` free in both memories after it. Only `State::commit` calls it.
    pub(crate) fn append(&mut self, bytes: &Vec<u8>) -> Result<EventId, LogFull> {
        let length = u64::try_from(bytes.len()).map_err(|_| LogFull)?;
        let data = self.log.data_size_bytes().saturating_add(length);
        let index = self
            .log
            .index_size_bytes()
            .saturating_add(INDEX_ENTRY_BYTES);
        hold(&self.data, data.saturating_add(UPGRADE_ROOM_BYTES))?;
        hold(&self.index, index.saturating_add(UPGRADE_ROOM_BYTES))?;
        self.append_upgraded(bytes)
    }

    /// Stores `bytes`, an event an upgrade commits, as the next event: it may use the room
    /// the other events leave. Only `State::commit` calls it.
    pub(crate) fn append_upgraded(&mut self, bytes: &Vec<u8>) -> Result<EventId, LogFull> {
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

/// Grows `memory` until it holds `bytes`. `LogFull` when the memory manager has no bucket
/// left for it; what it grew stays the memory's, unused.
fn hold<M: Memory>(memory: &VirtualMemory<M>, bytes: u64) -> Result<(), LogFull> {
    let pages = bytes.div_ceil(WASM_PAGE_BYTES);
    let size = memory.size();
    if pages > size && memory.grow(pages.saturating_sub(size)) < 0 {
        return Err(LogFull);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
