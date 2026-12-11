//! Replay of the event log: verify the hash chain, rebuild the state and compare two states.
//!
//! The check tool and the tests use these to prove that the stored state is exactly what
//! the event log says: rebuilding from the events must give the live state, row for row.

use std::collections::{BTreeMap, BTreeSet};

use crate::events::{self, DecodeError, Event};
use crate::invariants::{self, Scan};
use crate::store::{apply, ApplyError, MemStore, StoreScan};
use crate::types::{Account, EventId, PoolId, PositionId, TokenId, TransferId};

mod rerun;

pub use rerun::{rerun, rerun_all, Divergence, RerunFailure, RerunReport};

/// Why stored event bytes are not a valid chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainError {
    /// Block `index` (counted from the first block given) does not decode.
    Undecodable { index: usize, error: DecodeError },
    /// Block `index` does not name the hash of the block before it.
    BrokenLink { index: usize },
    /// The hash of the last block is not the expected tip.
    TipMismatch { found: [u8; 32] },
}

/// Why the events do not rebuild a state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    Apply { event: EventId, error: ApplyError },
}

/// Checks that `blocks` are consecutive stored events: the first names `first_parent` as its
/// parent (zeros for the first event of the log), each next one names the hash of the one
/// before, and the last one hashes to `tip`. No blocks at all must have `first_parent` as
/// the tip.
pub fn verify_chain(
    blocks: &[Vec<u8>],
    first_parent: [u8; 32],
    tip: [u8; 32],
) -> Result<(), ChainError> {
    let mut parent = first_parent;
    for (index, bytes) in blocks.iter().enumerate() {
        let event =
            events::decode(bytes).map_err(|error| ChainError::Undecodable { index, error })?;
        if event.parent_hash != parent {
            return Err(ChainError::BrokenLink { index });
        }
        parent = events::hash(bytes);
    }
    if parent == tip {
        Ok(())
    } else {
        Err(ChainError::TipMismatch { found: parent })
    }
}

/// The state that the events build when their changes are applied in order to an empty
/// store, starting with event 0.
pub fn rebuild(events: impl IntoIterator<Item = Event>) -> Result<MemStore, ReplayError> {
    let mut store = MemStore::default();
    for (event, id) in events.into_iter().zip(0u64..) {
        apply(&mut store, &event.changes).map_err(|error| ReplayError::Apply {
            event: EventId(id),
            error,
        })?;
    }
    Ok(store)
}

/// A balance that differs between two states. A missing row counts as zero. When a side
/// holds the row more than once, each side shows its first row, and the two may be equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BalanceDiff {
    pub account: Account,
    pub token: TokenId,
    pub left: u128,
    pub right: u128,
}

/// Protocol fees of one token that differ between two states, shown like a `BalanceDiff`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeDiff {
    pub token: TokenId,
    pub left: u128,
    pub right: u128,
}

/// Everything that differs between two states, per account, token and pool. Empty when the
/// states are equal row for row and both return every scan in strictly increasing key
/// order. A key that one side holds more than once counts as differing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateDiff {
    pub config: bool,
    pub counters: bool,
    pub tokens: Vec<TokenId>,
    pub balances: Vec<BalanceDiff>,
    pub protocol_fees: Vec<FeeDiff>,
    /// Pools whose row, a tick or a bitmap word differs.
    pub pools: Vec<PoolId>,
    pub positions: Vec<PositionId>,
    pub transfers: Vec<TransferId>,
    /// A derived index differs. With equal rows this means one store keeps its indexes
    /// wrong.
    pub indexes: bool,
    /// The scans of the left state that do not return their rows in strictly increasing key
    /// order: a row out of place, or a key twice. A sound store never does this, so it is a
    /// store bug even when the rows match.
    pub left_unordered: Vec<Scan>,
    /// The same for the right state.
    pub right_unordered: Vec<Scan>,
}

impl StateDiff {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Compares two states row by row.
pub fn diff<L: StoreScan, R: StoreScan>(left: &L, right: &R) -> StateDiff {
    let pool_rows = differing(left.scan_pools(), right.scan_pools())
        .into_iter()
        .map(|(id, _, _)| id);
    let ticks = differing(by_pair(left.scan_ticks()), by_pair(right.scan_ticks()));
    let words = differing(by_pair(left.scan_words()), by_pair(right.scan_words()));
    let pools: BTreeSet<PoolId> = pool_rows
        .chain(ticks.into_iter().map(|((pool, _), _, _)| pool))
        .chain(words.into_iter().map(|((pool, _), _, _)| pool))
        .collect();
    StateDiff {
        config: left.config() != right.config(),
        counters: left.counters() != right.counters(),
        tokens: keys(differing(left.scan_tokens(), right.scan_tokens())),
        balances: differing(
            by_pair(left.scan_balances()),
            by_pair(right.scan_balances()),
        )
        .into_iter()
        .map(|((account, token), l, r)| BalanceDiff {
            account,
            token,
            left: l.unwrap_or_default(),
            right: r.unwrap_or_default(),
        })
        .collect(),
        protocol_fees: differing(left.scan_protocol_fees(), right.scan_protocol_fees())
            .into_iter()
            .map(|(token, l, r)| FeeDiff {
                token,
                left: l.unwrap_or_default(),
                right: r.unwrap_or_default(),
            })
            .collect(),
        pools: pools.into_iter().collect(),
        positions: keys(differing(left.scan_positions(), right.scan_positions())),
        transfers: keys(differing(left.scan_transfers(), right.scan_transfers())),
        indexes: left.scan_token_index() != right.scan_token_index()
            || left.scan_pool_index() != right.scan_pool_index()
            || left.scan_position_index() != right.scan_position_index()
            || left.scan_transfer_index() != right.scan_transfer_index(),
        left_unordered: invariants::unordered_scans(left),
        right_unordered: invariants::unordered_scans(right),
    }
}

/// Rows keyed by their first two fields.
fn by_pair<A, B, V>(rows: Vec<(A, B, V)>) -> Vec<((A, B), V)> {
    rows.into_iter().map(|(a, b, v)| ((a, b), v)).collect()
}

fn keys<K, V>(rows: Vec<(K, Option<V>, Option<V>)>) -> Vec<K> {
    rows.into_iter().map(|(key, _, _)| key).collect()
}

/// The keys whose rows differ, in key order, with the first row each side holds. Every row
/// of a key is compared, so a key that one side holds twice differs even when its rows are
/// equal.
fn differing<K: Ord, V: PartialEq>(
    left: Vec<(K, V)>,
    right: Vec<(K, V)>,
) -> Vec<(K, Option<V>, Option<V>)> {
    let mut rows: BTreeMap<K, (Vec<V>, Vec<V>)> = BTreeMap::new();
    for (key, value) in left {
        rows.entry(key).or_default().0.push(value);
    }
    for (key, value) in right {
        rows.entry(key).or_default().1.push(value);
    }
    rows.into_iter()
        .filter(|(_, (l, r))| l != r)
        .map(|(key, (l, r))| (key, l.into_iter().next(), r.into_iter().next()))
        .collect()
}

#[cfg(test)]
mod tests;
