//! The event log: every event's stored bytes, in order, in a stable log. `State::commit` is
//! the only writer; the tip hash lives in the counters and is certified after every append.
//!
//! Every event outside an upgrade leaves `UPGRADE_ROOM_BYTES` free in both of the log's
//! memories, grown ahead while the memory manager has buckets left. Once it has none, those
//! events are refused, but an upgrade still lands: its events (`Upgraded`, and those of the
//! Stuck transfers it settles) use that room. So a log filled with cheap events never blocks
//! the upgrade that fixes the DEX.
//!
//! Before that, the memory manager keeps an exit share: once fewer than `EXIT_ROOM_BYTES` of
//! its buckets are free (`has_entry_room`), `State::commit` refuses every event that starts
//! something new, so a flood of cheap swaps stops trading, never withdrawals. The buckets are
//! shared by the log and every stable map, so the share keeps room for both.

use ic_stable_structures::memory_manager::{MemoryId, MemoryManager, VirtualMemory};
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

/// The free bytes of stable memory the memory manager keeps for exits: 4 GiB of its 256 GiB,
/// under 2%. Below it, events that start something new are refused (`has_entry_room`):
/// swaps, liquidity adds and new positions, pool creations, partial removes. An exit writes
/// under 1 KiB to the log (measured: a withdrawal with its settle 439 bytes, a fee collection
/// to a wallet 346, a remove of a whole position to a wallet with its two settles 815; the
/// test `fix_log_room_an_exit_writes_under_a_kib` pins the bound), so the share holds over
/// four million exits even of the largest kind, or about ten million withdrawals.
pub const EXIT_ROOM_BYTES: u64 = 4 * 1024 * 1024 * 1024;

const WASM_PAGE_BYTES: u64 = 65_536;

/// The wasm pages of one bucket of the memory manager: `memory::with_manager` makes it with
/// `MemoryManager::init`, whose buckets have 128 pages, 8 MiB.
const BUCKET_PAGES: u64 = 128;

/// The buckets the memory manager can hand out: 32,768, so 256 GiB in all.
const MAX_BUCKETS: u64 = 32_768;

/// The memories the memory manager holds: ids 0 to 254.
const MANAGED_MEMORIES: u8 = 255;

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
    /// Every memory of the memory manager, to count the buckets it handed out. Their sizes
    /// live on the heap, so counting reads no stable memory.
    memories: Vec<VirtualMemory<M>>,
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
            memories: (0..MANAGED_MEMORIES)
                .map(|id| manager.get(MemoryId::new(id)))
                .collect(),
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

    /// The bytes the memory manager can still hand out, to the log or to any stable map: its
    /// free buckets. 255 sizes read from the heap.
    pub fn free_bytes(&self) -> u64 {
        let used: u64 = self
            .memories
            .iter()
            .map(|memory| memory.size().div_ceil(BUCKET_PAGES))
            .sum();
        MAX_BUCKETS
            .saturating_sub(used)
            .saturating_mul(BUCKET_PAGES * WASM_PAGE_BYTES)
    }

    /// Whether an event that starts something new may still be stored: at least
    /// `EXIT_ROOM_BYTES` are free (`free_bytes`). Below it only exits, the transfers already
    /// started, governance and upgrades are stored.
    pub fn has_entry_room(&self) -> bool {
        self.free_bytes() >= exit_room()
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

/// The exit share in force: `EXIT_ROOM_BYTES`, or in unit tests the share a test set, since
/// the canister's own memory in a unit test is a vector that cannot reach 256 GiB.
#[cfg(not(test))]
fn exit_room() -> u64 {
    EXIT_ROOM_BYTES
}

#[cfg(test)]
thread_local! {
    static EXIT_ROOM: std::cell::Cell<u64> = const { std::cell::Cell::new(EXIT_ROOM_BYTES) };
}

#[cfg(test)]
fn exit_room() -> u64 {
    EXIT_ROOM.with(std::cell::Cell::get)
}

/// In unit tests, from now on this thread keeps `bytes` for exits instead of
/// `EXIT_ROOM_BYTES`. A test brings the canister's log just under the share by setting it a
/// byte above `free_bytes`.
#[cfg(test)]
pub fn set_exit_room(bytes: u64) {
    EXIT_ROOM.with(|room| room.set(bytes));
}

#[cfg(test)]
mod tests;
