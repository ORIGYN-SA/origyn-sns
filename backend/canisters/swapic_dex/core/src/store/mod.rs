//! Store traits, the overlay, `Changes`, `apply`, the in-memory store and `Snapshot`, a
//! whole state as plain rows.
//!
//! Every operation runs on an `Overlay`: it reads the real store, writes only to the overlay,
//! and ends with `into_changes`, the exact rows it changed. `apply` is the only function that
//! writes a store; the canister calls it in its commit and replay calls it for every event.
//! The tick bitmap and the lookup indexes are derived while writing; no operation writes
//! them and no event stores them.
//!
//! A store may also read one pool's tick rows as a range (`Store::tick_rows`): a stable map
//! reads the next row of a range for far less than a row by key. A swap crosses every
//! initialized tick between its start and its end, so the overlay reads a swap's crossed
//! ticks, and `apply` checks a swap's tick rows, through one range per pool (`TickWalk`).

mod apply;
mod changes;
mod mem;
mod overlay;
mod snapshot;
#[cfg(any(test, feature = "store-suite"))]
pub mod suite;
#[cfg(test)]
pub(crate) mod testing;
mod walk;

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::TransferRecord;
use crate::tick_bitmap;
use crate::types::{
    Account, Config, IdCounters, PoolId, PoolKey, PoolState, PositionId, PositionState, TickInfo,
    TickSpacing, TokenId, TokenInfo, TransferId,
};

pub use apply::{apply, ApplyError};
pub use changes::Changes;
pub use mem::MemStore;
pub use overlay::{Overlay, OverlayError};
pub use snapshot::Snapshot;
pub(crate) use walk::TickWalk;

/// One pool's tick rows, tick and row, in the order a range read gives them.
pub type TickRows<'a> = Box<dyn Iterator<Item = (i32, TickInfo)> + 'a>;

/// Reads of the state. Absent rows read as `None`, absent amounts and words as zero.
pub trait Store {
    fn config(&self) -> Config;
    /// The next ids.
    fn counters(&self) -> IdCounters;
    fn token(&self, id: TokenId) -> Option<TokenInfo>;
    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId>;
    fn pool(&self, id: PoolId) -> Option<PoolState>;
    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId>;
    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo>;
    /// Zero when absent.
    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256;
    fn position(&self, id: PositionId) -> Option<PositionState>;
    /// Zero when absent.
    fn balance(&self, account: &Account, token: TokenId) -> u128;
    /// Zero when absent.
    fn protocol_fees(&self, token: TokenId) -> u128;
    fn transfer(&self, id: TransferId) -> Option<TransferRecord>;

    /// Every tick row of `pool` from tick `from` to tick `to`, both included: upward when
    /// `from <= to`, else downward. Each row is the one `tick` reads. `None` when this store
    /// reads tick rows only by key, as the default does: callers then read by key.
    fn tick_rows(&self, _pool: PoolId, _from: i32, _to: i32) -> Option<TickRows<'_>> {
        None
    }
}

/// Row writes, for `apply` only. Implementations keep the derived indexes inside these
/// writes: the token index (ledger to token), the pool index (key to pool), the position
/// owner index and the transfer owner index (records owned by an account; protocol-owned
/// records are not indexed). A zero balance, zero protocol fees or a zero word deletes the
/// row. `apply` never changes a token's ledger, a pool's key or the owner of a position or
/// transfer once written.
pub trait StoreMut: Store {
    fn write_config(&mut self, config: Config);
    fn write_counters(&mut self, counters: IdCounters);
    fn write_token(&mut self, id: TokenId, token: TokenInfo);
    fn write_pool(&mut self, id: PoolId, pool: PoolState);
    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>);
    fn write_word(&mut self, pool: PoolId, word: i16, value: U256);
    fn write_position(&mut self, id: PositionId, position: Option<PositionState>);
    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128);
    fn write_protocol_fees(&mut self, token: TokenId, amount: u128);
    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>);
}

/// Full scans, for replay, the invariant checks and tests (never for endpoints: their cost
/// grows with the state). Every scan returns its rows in key order, which is the byte order
/// of the stable map keys. Word scans return only non-zero words.
pub trait StoreScan: Store {
    fn scan_tokens(&self) -> Vec<(TokenId, TokenInfo)>;
    fn scan_token_index(&self) -> Vec<(Principal, TokenId)>;
    fn scan_pools(&self) -> Vec<(PoolId, PoolState)>;
    fn scan_pool_index(&self) -> Vec<(PoolKey, PoolId)>;
    fn scan_ticks(&self) -> Vec<(PoolId, i32, TickInfo)>;
    fn scan_words(&self) -> Vec<(PoolId, i16, U256)>;
    fn scan_positions(&self) -> Vec<(PositionId, PositionState)>;
    fn scan_position_index(&self) -> Vec<(Account, PositionId)>;
    fn scan_balances(&self) -> Vec<(Account, TokenId, u128)>;
    fn scan_protocol_fees(&self) -> Vec<(TokenId, u128)>;
    fn scan_transfers(&self) -> Vec<(TransferId, TransferRecord)>;
    fn scan_transfer_index(&self) -> Vec<(Account, TransferId)>;
}

/// Whether `tick` is a multiple of `spacing`, as every stored tick must be.
pub(crate) fn aligned(tick: i32, spacing: TickSpacing) -> bool {
    tick.checked_rem_euclid(spacing.get()) == Some(0)
}

/// The bitmap word and bit of an aligned `tick` in a pool with `spacing`. `None` when the
/// tick is not aligned or its word does not fit an i16.
pub(crate) fn tick_bit(tick: i32, spacing: TickSpacing) -> Option<(i16, usize)> {
    if !aligned(tick, spacing) {
        return None;
    }
    let (word, bit) = tick_bitmap::compress(tick, spacing.get()).and_then(tick_bitmap::position)?;
    Some((word, usize::from(bit)))
}

/// The lowest and highest tick whose bit lives in `word` of a pool with `spacing`, cut to
/// the i32 range.
pub(crate) fn word_tick_range(word: i16, spacing: TickSpacing) -> (i32, i32) {
    // At most 2^15 * 2^8 * 2^14 in size, far inside i64.
    let width = 256i64.saturating_mul(i64::from(spacing.get()));
    let low = i64::from(word).saturating_mul(width);
    let high = low.saturating_add(width).saturating_sub(1);
    (clamp_to_i32(low), clamp_to_i32(high))
}

fn clamp_to_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

#[cfg(test)]
mod tests;
