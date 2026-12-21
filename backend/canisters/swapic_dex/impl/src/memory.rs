//! Memory ids of every stable structure. An id is never reused; a retired id stays listed here
//! forever.

use ic_stable_structures::memory_manager::{MemoryId, MemoryManager};
use ic_stable_structures::DefaultMemoryImpl;

/// `Config`, CBOR, in a cell.
pub const CONFIG: MemoryId = MemoryId::new(0);
/// The next ids and the event log's tip hash, fixed 57 bytes with the version, in a cell.
pub const COUNTERS: MemoryId = MemoryId::new(1);
/// `TokenId` to `TokenInfo` (CBOR).
pub const TOKENS: MemoryId = MemoryId::new(2);
/// Ledger `PrincipalKey` to `TokenId`. Derived.
pub const TOKEN_BY_LEDGER: MemoryId = MemoryId::new(3);
/// `PoolId` to `PoolState` (fixed).
pub const POOLS: MemoryId = MemoryId::new(4);
/// `PoolKeyBytes` to `PoolId`. Derived.
pub const POOL_BY_KEY: MemoryId = MemoryId::new(5);
/// `TickKey` to `TickInfo` (fixed).
pub const TICKS: MemoryId = MemoryId::new(6);
/// `WordKey` to a 32-byte bitmap word. Derived.
pub const BITMAP: MemoryId = MemoryId::new(7);
/// `PositionId` to `PositionState` (fixed).
pub const POSITIONS: MemoryId = MemoryId::new(8);
/// `BalanceKey` to a u128 amount.
pub const BALANCES: MemoryId = MemoryId::new(9);
/// `TokenId` to a u128 amount.
pub const PROTOCOL_FEES: MemoryId = MemoryId::new(10);
/// `TransferId` to `TransferRecord` (CBOR).
pub const TRANSFERS: MemoryId = MemoryId::new(11);
/// `TransferOwnerKey` to nothing. Derived.
pub const TRANSFERS_BY_OWNER: MemoryId = MemoryId::new(12);
/// The event log's index.
pub const EVENTS_INDEX: MemoryId = MemoryId::new(13);
/// The event log's stored bytes.
pub const EVENTS_DATA: MemoryId = MemoryId::new(14);
/// `PositionOwnerKey` to nothing. Derived.
pub const POSITIONS_BY_OWNER: MemoryId = MemoryId::new(15);
/// Deposit calls whose answer is not saved yet: attempt number to `WaitingDeposit` (CBOR).
/// Outside the books and the event log.
pub const WAITING_DEPOSITS: MemoryId = MemoryId::new(16);
/// The next deposit attempt number, in a cell. Never reused and never logged.
pub const DEPOSIT_ATTEMPTS: MemoryId = MemoryId::new(17);

thread_local! {
    static MANAGER: MemoryManager<DefaultMemoryImpl> = MemoryManager::init(DefaultMemoryImpl::default());
}

/// Runs `f` with the canister's memory manager.
pub fn with_manager<R>(f: impl FnOnce(&MemoryManager<DefaultMemoryImpl>) -> R) -> R {
    MANAGER.with(f)
}
