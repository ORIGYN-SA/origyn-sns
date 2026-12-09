//! Invariants checked after every operation in tests and by the check tool.
//!
//! These need no pool math: the tick bitmap matches the tick rows, every derived index
//! matches its primary rows, every stored id and every token id a row names was allocated,
//! no zero amount is stored, and every scan returns its rows in strictly increasing key
//! order.
//! The pool invariants (`check_pools`: tick and active liquidity, collateral) need the
//! engine's math and hold only for states the engine built, so `check` leaves them out.

use std::collections::{BTreeMap, BTreeSet};

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::Owner;
use crate::store::{tick_bit, StoreScan};
use crate::types::{
    Account, IdKind, PoolId, PoolKey, PositionId, TickSpacing, TokenId, TransferId,
};

mod pools;

pub use pools::{check_pools, holdings};

/// One of the store's scans, named after its `StoreScan` method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scan {
    Tokens,
    TokenIndex,
    Pools,
    PoolIndex,
    Ticks,
    Words,
    Positions,
    PositionIndex,
    Balances,
    ProtocolFees,
    Transfers,
    TransferIndex,
}

impl Scan {
    /// Every scan, in the order of `StoreScan`'s methods.
    pub const ALL: [Scan; 12] = [
        Scan::Tokens,
        Scan::TokenIndex,
        Scan::Pools,
        Scan::PoolIndex,
        Scan::Ticks,
        Scan::Words,
        Scan::Positions,
        Scan::PositionIndex,
        Scan::Balances,
        Scan::ProtocolFees,
        Scan::Transfers,
        Scan::TransferIndex,
    ];
}

/// One broken invariant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// A tick row of a pool that does not exist.
    TickWithoutPool { pool: PoolId, tick: i32 },
    /// A tick that is not a multiple of its pool's spacing, or whose word does not fit.
    TickNotAligned { pool: PoolId, tick: i32 },
    /// A tick row whose bitmap bit is clear.
    TickWithoutBit { pool: PoolId, tick: i32 },
    /// A set bitmap bit with no tick row.
    BitWithoutTick { pool: PoolId, word: i16, bit: usize },
    /// A stored word that is zero or belongs to no pool.
    StrayWord { pool: PoolId, word: i16 },
    /// The ledger index and the token rows disagree about this ledger.
    TokenIndex { ledger: Principal },
    /// The pool key index and the pool rows disagree about this key.
    PoolIndex { key: PoolKey },
    /// The position owner index and the position rows disagree about this entry.
    PositionIndex {
        owner: Account,
        position: PositionId,
    },
    /// The transfer owner index and the transfer rows disagree about this entry.
    TransferIndex {
        owner: Account,
        transfer: TransferId,
    },
    /// A stored id, or a token id a row names, that its counter has not reached.
    IdNotAllocated { kind: IdKind, id: u64 },
    /// A transfer record stored under another id.
    TransferIdMismatch { key: TransferId, record: TransferId },
    /// A position of a pool that does not exist.
    PositionWithoutPool { position: PositionId, pool: PoolId },
    /// A stored balance row of zero.
    ZeroBalance { account: Account, token: TokenId },
    /// A stored protocol fee row of zero.
    ZeroProtocolFees { token: TokenId },
    /// A scan whose rows are not in strictly increasing key order: a row out of place, or a
    /// key that comes twice. The other checks read the scans as sets and cannot see this.
    ScanOrder { scan: Scan },
    /// A stored position without liquidity; a position at zero is deleted.
    PositionWithoutLiquidity { position: PositionId },
    /// A position whose range is not a valid range of its pool.
    PositionRange { position: PositionId },
    /// A tick whose `liquidity_gross` or `liquidity_net` is not the sum over the positions
    /// using it, or a tick a position uses without a row.
    TickLiquidity { pool: PoolId, tick: i32 },
    /// A pool's active liquidity is not the sum over the positions whose range holds the
    /// current tick.
    ActiveLiquidity {
        pool: PoolId,
        stored: u128,
        expected: u128,
    },
    /// A pool's reserve of `token` is less than its positions would get if fully removed now.
    PoolCollateral {
        pool: PoolId,
        token: TokenId,
        reserve: u128,
        owed: U256,
    },
    /// The math cannot value a position.
    PositionValue { position: PositionId },
    /// The books of a token pass `u128`.
    HoldingsOverflow { token: TokenId },
}

/// Every broken invariant of the state, empty when it is sound.
pub fn check<S: StoreScan>(store: &S) -> Vec<Violation> {
    let mut found = check_bitmap(store);
    found.extend(check_indexes(store));
    found.extend(check_ids(store));
    found.extend(check_rows(store));
    found.extend(check_scan_order(store));
    found
}

/// Each tick row has its bit set, and each set bit has its tick row.
pub fn check_bitmap<S: StoreScan>(store: &S) -> Vec<Violation> {
    let spacings: BTreeMap<PoolId, TickSpacing> = store
        .scan_pools()
        .into_iter()
        .map(|(id, pool)| (id, pool.tick_spacing))
        .collect();
    let words: BTreeMap<(PoolId, i16), U256> = store
        .scan_words()
        .into_iter()
        .map(|(pool, word, value)| ((pool, word), value))
        .collect();
    let mut found = Vec::new();
    let mut expected: BTreeMap<(PoolId, i16), U256> = BTreeMap::new();
    for (pool, tick, _) in store.scan_ticks() {
        let Some(spacing) = spacings.get(&pool) else {
            found.push(Violation::TickWithoutPool { pool, tick });
            continue;
        };
        let Some((word, bit)) = tick_bit(tick, *spacing) else {
            found.push(Violation::TickNotAligned { pool, tick });
            continue;
        };
        expected.entry((pool, word)).or_default().set_bit(bit, true);
        if !words.get(&(pool, word)).is_some_and(|value| value.bit(bit)) {
            found.push(Violation::TickWithoutBit { pool, tick });
        }
    }
    for ((pool, word), value) in words {
        if value.is_zero() || !spacings.contains_key(&pool) {
            found.push(Violation::StrayWord { pool, word });
        }
        let wanted = expected.get(&(pool, word)).copied().unwrap_or_default();
        found.extend(
            (0..256)
                .filter(|bit| value.bit(*bit) && !wanted.bit(*bit))
                .map(|bit| Violation::BitWithoutTick { pool, word, bit }),
        );
    }
    found
}

/// Each derived index holds exactly the entries its primary rows imply.
pub fn check_indexes<S: StoreScan>(store: &S) -> Vec<Violation> {
    let tokens = mismatch(
        store
            .scan_tokens()
            .into_iter()
            .map(|(id, token)| (token.ledger, id)),
        store.scan_token_index(),
    )
    .map(|(ledger, _)| Violation::TokenIndex { ledger });
    let pools = mismatch(
        store
            .scan_pools()
            .into_iter()
            .map(|(id, pool)| (pool.key(), id)),
        store.scan_pool_index(),
    )
    .map(|(key, _)| Violation::PoolIndex { key });
    let positions = mismatch(
        store
            .scan_positions()
            .into_iter()
            .map(|(id, position)| (position.owner, id)),
        store.scan_position_index(),
    )
    .map(|(owner, position)| Violation::PositionIndex { owner, position });
    let transfers = mismatch(
        store
            .scan_transfers()
            .into_iter()
            .filter_map(|(id, record)| match record.owner {
                Owner::Account(owner) => Some((owner, id)),
                Owner::Protocol => None,
            }),
        store.scan_transfer_index(),
    )
    .map(|(owner, transfer)| Violation::TransferIndex { owner, transfer });
    tokens
        .chain(pools)
        .chain(positions)
        .chain(transfers)
        .collect()
}

/// Every stored id, and every token id a row names, is below its counter, so no id can be
/// handed out twice and no row points at a token id that was never handed out. Each id is
/// reported once.
pub fn check_ids<S: StoreScan>(store: &S) -> Vec<Violation> {
    let counters = store.counters();
    let token = |id: TokenId| {
        (
            IdKind::Token,
            u64::from(id.0),
            u64::from(counters.next_token_id.0),
        )
    };
    let tokens = store.scan_tokens().into_iter().map(|(id, _)| token(id));
    let named = named_tokens(store).into_iter().map(token);
    let pools = store.scan_pools().into_iter().map(|(id, _)| {
        (
            IdKind::Pool,
            u64::from(id.0),
            u64::from(counters.next_pool_id.0),
        )
    });
    let positions = store
        .scan_positions()
        .into_iter()
        .map(|(id, _)| (IdKind::Position, id.0, counters.next_position_id.0));
    let transfers = store
        .scan_transfers()
        .into_iter()
        .map(|(id, _)| (IdKind::Transfer, id.0, counters.next_transfer_id.0));
    let unallocated: BTreeSet<(IdKind, u64)> = tokens
        .chain(named)
        .chain(pools)
        .chain(positions)
        .chain(transfers)
        .filter(|(_, id, next)| id >= next)
        .map(|(kind, id, _)| (kind, id))
        .collect();
    unallocated
        .into_iter()
        .map(|(kind, id)| Violation::IdNotAllocated { kind, id })
        .collect()
}

/// The token ids that pool, balance, protocol fee and transfer rows name.
fn named_tokens<S: StoreScan>(store: &S) -> Vec<TokenId> {
    let pools = store
        .scan_pools()
        .into_iter()
        .flat_map(|(_, pool)| [pool.token0, pool.token1]);
    let balances = store.scan_balances().into_iter().map(|(_, token, _)| token);
    let fees = store
        .scan_protocol_fees()
        .into_iter()
        .map(|(token, _)| token);
    let transfers = store
        .scan_transfers()
        .into_iter()
        .map(|(_, record)| record.token);
    pools.chain(balances).chain(fees).chain(transfers).collect()
}

/// Rows point where they should, and zero amounts are deleted rather than stored.
pub fn check_rows<S: StoreScan>(store: &S) -> Vec<Violation> {
    let pools: BTreeSet<PoolId> = store.scan_pools().into_iter().map(|(id, _)| id).collect();
    let transfers = store
        .scan_transfers()
        .into_iter()
        .filter(|(key, record)| record.id != *key)
        .map(|(key, record)| Violation::TransferIdMismatch {
            key,
            record: record.id,
        });
    let positions = store
        .scan_positions()
        .into_iter()
        .filter(|(_, position)| !pools.contains(&position.pool))
        .map(|(id, position)| Violation::PositionWithoutPool {
            position: id,
            pool: position.pool,
        });
    let balances = store
        .scan_balances()
        .into_iter()
        .filter(|(_, _, amount)| *amount == 0)
        .map(|(account, token, _)| Violation::ZeroBalance { account, token });
    let fees = store
        .scan_protocol_fees()
        .into_iter()
        .filter(|(_, amount)| *amount == 0)
        .map(|(token, _)| Violation::ZeroProtocolFees { token });
    transfers
        .chain(positions)
        .chain(balances)
        .chain(fees)
        .collect()
}

/// Every scan returns its rows in strictly increasing key order, so no key comes twice.
pub fn check_scan_order<S: StoreScan>(store: &S) -> Vec<Violation> {
    unordered_scans(store)
        .into_iter()
        .map(|scan| Violation::ScanOrder { scan })
        .collect()
}

/// The scans of `store` that do not return their rows in strictly increasing key order.
pub(crate) fn unordered_scans<S: StoreScan>(store: &S) -> Vec<Scan> {
    Scan::ALL
        .into_iter()
        .filter(|scan| !in_key_order(store, *scan))
        .collect()
}

fn in_key_order<S: StoreScan>(store: &S, scan: Scan) -> bool {
    match scan {
        Scan::Tokens => increasing(store.scan_tokens().into_iter().map(|(id, _)| id)),
        Scan::TokenIndex => increasing(
            store
                .scan_token_index()
                .into_iter()
                .map(|(ledger, _)| ledger),
        ),
        Scan::Pools => increasing(store.scan_pools().into_iter().map(|(id, _)| id)),
        Scan::PoolIndex => increasing(store.scan_pool_index().into_iter().map(|(key, _)| key)),
        Scan::Ticks => increasing(
            store
                .scan_ticks()
                .into_iter()
                .map(|(pool, tick, _)| (pool, tick)),
        ),
        Scan::Words => increasing(
            store
                .scan_words()
                .into_iter()
                .map(|(pool, word, _)| (pool, word)),
        ),
        Scan::Positions => increasing(store.scan_positions().into_iter().map(|(id, _)| id)),
        Scan::PositionIndex => increasing(store.scan_position_index().into_iter()),
        Scan::Balances => increasing(
            store
                .scan_balances()
                .into_iter()
                .map(|(account, token, _)| (account, token)),
        ),
        Scan::ProtocolFees => increasing(
            store
                .scan_protocol_fees()
                .into_iter()
                .map(|(token, _)| token),
        ),
        Scan::Transfers => increasing(store.scan_transfers().into_iter().map(|(id, _)| id)),
        Scan::TransferIndex => increasing(store.scan_transfer_index().into_iter()),
    }
}

/// Each key is above the one before it: none is out of place and none comes twice.
fn increasing<K: Ord>(keys: impl Iterator<Item = K>) -> bool {
    keys.is_sorted_by(|a, b| a < b)
}

/// The entries in exactly one of the two lists: first those missing from `actual`, then
/// those `actual` should not hold.
fn mismatch<T: Ord>(
    expected: impl IntoIterator<Item = T>,
    actual: Vec<T>,
) -> impl Iterator<Item = T> {
    let mut missing: BTreeSet<T> = expected.into_iter().collect();
    let mut extra = Vec::new();
    for entry in actual {
        if !missing.remove(&entry) {
            extra.push(entry);
        }
    }
    missing.into_iter().chain(extra)
}

#[cfg(test)]
mod tests;
