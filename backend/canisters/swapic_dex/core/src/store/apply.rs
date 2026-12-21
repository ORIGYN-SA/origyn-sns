use std::collections::{BTreeMap, BTreeSet};

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::{Owner, TransferRecord};
use crate::types::{
    IdCounters, IdKind, PoolId, PoolKey, PoolState, PositionId, PositionState, TickInfo,
    TickSpacing, TokenId, TokenInfo, TransferId,
};

use super::{aligned, tick_bit, Changes, Store, StoreMut, TickWalk};

/// Rows that no operation can produce. `apply` checks every row before it writes any, so a
/// refused `Changes` leaves the store untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// A counter would go back, which would let an id be used twice.
    CounterDecreased(IdKind),
    /// A row's id, or a token id a row names, is not below its counter, so it was never
    /// allocated.
    IdNotAllocated { kind: IdKind, id: u64 },
    /// A position or transfer row for an id below the counter that has no row: the id was
    /// handed out by an earlier change and its row is gone. A closed position or a settled
    /// transfer never comes back under its number.
    IdReused { kind: IdKind, id: u64 },
    /// A token row would change the ledger of an existing token.
    TokenLedgerChanged(TokenId),
    /// A new token's ledger already belongs to a token.
    LedgerTaken(Principal),
    /// A pool row would change the tokens or fee of an existing pool.
    PoolKeyChanged(PoolId),
    /// A new pool's key already belongs to a pool.
    PoolKeyTaken(PoolKey),
    /// A tick of a pool that does not exist.
    TickWithoutPool { pool: PoolId, tick: i32 },
    /// A tick that is not a multiple of its pool's spacing.
    TickNotAligned { pool: PoolId, tick: i32 },
    /// A tick whose bitmap word does not fit an i16.
    TickOutOfRange { pool: PoolId, tick: i32 },
    /// The store's bitmap bit for a tick disagrees with the tick row: the store is corrupt.
    BitmapMismatch { pool: PoolId, tick: i32 },
    /// A position row would change the owner, pool or range of an existing position.
    PositionChanged(PositionId),
    /// A transfer record stored under another id.
    TransferIdMismatch { key: TransferId, record: TransferId },
    /// A transfer row would change the owner of an existing record.
    TransferOwnerChanged(TransferId),
}

/// Writes `changes` to `store`: the only function that writes state. It derives the bitmap
/// bits from tick rows that appear or disappear, and the store's own writes keep the lookup
/// indexes. Rows that no operation can produce are refused before anything is written.
pub fn apply<M: StoreMut>(store: &mut M, changes: &Changes) -> Result<(), ApplyError> {
    let words = check(store, changes)?;
    write(store, changes, words);
    Ok(())
}

/// Checks every row and returns the bitmap words to write.
fn check<S: Store>(store: &S, changes: &Changes) -> Result<Vec<(PoolId, i16, U256)>, ApplyError> {
    let before = store.counters();
    let after = check_counters(before, changes.counters)?;
    check_tokens(store, &changes.tokens, &after)?;
    check_named_tokens(changes, &after)?;
    let new_spacings = check_pools(store, &changes.pools, &after)?;
    let words = bitmap_words(store, &changes.ticks, &new_spacings)?;
    check_positions(store, &changes.positions, &before, &after)?;
    check_transfers(store, &changes.transfers, &before, &after)?;
    Ok(words)
}

fn write<M: StoreMut>(store: &mut M, changes: &Changes, words: Vec<(PoolId, i16, U256)>) {
    if let Some(config) = &changes.config {
        store.write_config(config.clone());
    }
    if let Some(counters) = changes.counters {
        store.write_counters(counters);
    }
    for (id, token) in &changes.tokens {
        store.write_token(*id, token.clone());
    }
    for (id, pool) in &changes.pools {
        store.write_pool(*id, *pool);
    }
    for (pool, tick, info) in &changes.ticks {
        store.write_tick(*pool, *tick, *info);
    }
    for (pool, word, value) in words {
        store.write_word(pool, word, value);
    }
    for (id, position) in &changes.positions {
        store.write_position(*id, *position);
    }
    for (account, token, amount) in &changes.balances {
        store.write_balance(*account, *token, *amount);
    }
    for (token, amount) in &changes.protocol_fees {
        store.write_protocol_fees(*token, *amount);
    }
    for (id, record) in &changes.transfers {
        store.write_transfer(*id, record.clone());
    }
}

/// The counters after the change, which may only grow.
fn check_counters(old: IdCounters, new: Option<IdCounters>) -> Result<IdCounters, ApplyError> {
    let Some(new) = new else {
        return Ok(old);
    };
    let decreased = [
        (IdKind::Token, new.next_token_id < old.next_token_id),
        (IdKind::Pool, new.next_pool_id < old.next_pool_id),
        (
            IdKind::Position,
            new.next_position_id < old.next_position_id,
        ),
        (
            IdKind::Transfer,
            new.next_transfer_id < old.next_transfer_id,
        ),
    ];
    match decreased.into_iter().find(|(_, decreased)| *decreased) {
        Some((kind, _)) => Err(ApplyError::CounterDecreased(kind)),
        None => Ok(new),
    }
}

fn allocated(kind: IdKind, id: u64, next: u64) -> Result<(), ApplyError> {
    if id < next {
        Ok(())
    } else {
        Err(ApplyError::IdNotAllocated { kind, id })
    }
}

/// A row for an id that holds no row yet must be one this change allocates: `next_before`
/// is the counter before the change.
fn allocated_here(kind: IdKind, id: u64, next_before: u64) -> Result<(), ApplyError> {
    if id < next_before {
        Err(ApplyError::IdReused { kind, id })
    } else {
        Ok(())
    }
}

/// Every token id that a pool, balance, protocol fee or transfer row names was allocated,
/// by an earlier change or by this one.
fn check_named_tokens(changes: &Changes, counters: &IdCounters) -> Result<(), ApplyError> {
    let pools = changes
        .pools
        .iter()
        .flat_map(|(_, pool)| [pool.token0, pool.token1]);
    let balances = changes.balances.iter().map(|(_, token, _)| *token);
    let fees = changes.protocol_fees.iter().map(|(token, _)| *token);
    let transfers = changes
        .transfers
        .iter()
        .filter_map(|(_, record)| record.as_ref().map(|record| record.token));
    let next = u64::from(counters.next_token_id.0);
    pools
        .chain(balances)
        .chain(fees)
        .chain(transfers)
        .try_for_each(|token| allocated(IdKind::Token, u64::from(token.0), next))
}

fn check_tokens<S: Store>(
    store: &S,
    rows: &[(TokenId, TokenInfo)],
    counters: &IdCounters,
) -> Result<(), ApplyError> {
    let mut ledgers: BTreeMap<TokenId, Principal> = BTreeMap::new();
    let mut claimed: BTreeSet<Principal> = BTreeSet::new();
    for (id, token) in rows {
        allocated(
            IdKind::Token,
            u64::from(id.0),
            u64::from(counters.next_token_id.0),
        )?;
        let current = ledgers
            .get(id)
            .copied()
            .or_else(|| store.token(*id).map(|t| t.ledger));
        match current {
            Some(ledger) if ledger != token.ledger => {
                return Err(ApplyError::TokenLedgerChanged(*id))
            }
            Some(_) => {}
            None if store.token_by_ledger(&token.ledger).is_some()
                || !claimed.insert(token.ledger) =>
            {
                return Err(ApplyError::LedgerTaken(token.ledger));
            }
            None => {}
        }
        ledgers.insert(*id, token.ledger);
    }
    Ok(())
}

/// Checks the pool rows and returns the tick spacing of each pool they write.
fn check_pools<S: Store>(
    store: &S,
    rows: &[(PoolId, PoolState)],
    counters: &IdCounters,
) -> Result<BTreeMap<PoolId, TickSpacing>, ApplyError> {
    let mut identities: BTreeMap<PoolId, (PoolKey, TickSpacing)> = BTreeMap::new();
    let mut claimed: BTreeSet<PoolKey> = BTreeSet::new();
    for (id, pool) in rows {
        allocated(
            IdKind::Pool,
            u64::from(id.0),
            u64::from(counters.next_pool_id.0),
        )?;
        let identity = (pool.key(), pool.tick_spacing);
        let current = identities
            .get(id)
            .copied()
            .or_else(|| store.pool(*id).map(|p| (p.key(), p.tick_spacing)));
        match current {
            Some(old) if old != identity => return Err(ApplyError::PoolKeyChanged(*id)),
            Some(_) => {}
            None if store.pool_by_key(&identity.0).is_some() || !claimed.insert(identity.0) => {
                return Err(ApplyError::PoolKeyTaken(identity.0));
            }
            None => {}
        }
        identities.insert(*id, identity);
    }
    Ok(identities
        .into_iter()
        .map(|(id, (_, spacing))| (id, spacing))
        .collect())
}

/// The bitmap words that change: each tick row that appears flips its bit on, each one that
/// disappears flips it off. The rows before the change are read upward, through one range per
/// pool: a swap writes every initialized tick between its start and its end.
fn bitmap_words<S: Store>(
    store: &S,
    rows: &[(PoolId, i32, Option<TickInfo>)],
    new_spacings: &BTreeMap<PoolId, TickSpacing>,
) -> Result<Vec<(PoolId, i16, U256)>, ApplyError> {
    // Where each written tick lives in the bitmap, and whether it exists after the change.
    let mut after: BTreeMap<(PoolId, i32), ((i16, usize), bool)> = BTreeMap::new();
    for (pool, tick, info) in rows {
        let spacing = new_spacings
            .get(pool)
            .copied()
            .or_else(|| store.pool(*pool).map(|p| p.tick_spacing))
            .ok_or(ApplyError::TickWithoutPool {
                pool: *pool,
                tick: *tick,
            })?;
        if !aligned(*tick, spacing) {
            return Err(ApplyError::TickNotAligned {
                pool: *pool,
                tick: *tick,
            });
        }
        let bit = tick_bit(*tick, spacing).ok_or(ApplyError::TickOutOfRange {
            pool: *pool,
            tick: *tick,
        })?;
        after.insert((*pool, *tick), (bit, info.is_some()));
    }
    let mut words: BTreeMap<(PoolId, i16), U256> = BTreeMap::new();
    let mut walk: Option<TickWalk<'_, S>> = None;
    for ((pool, tick), ((word, bit), exists)) in after {
        let walk = match &mut walk {
            Some(walk) if walk.pool() == pool => walk,
            _ => walk.insert(TickWalk::new(store, pool, true)),
        };
        let existed = walk.read(tick).is_some();
        if existed == exists {
            continue;
        }
        let value = words
            .entry((pool, word))
            .or_insert_with(|| store.bitmap_word(pool, word));
        if value.bit(bit) != existed {
            return Err(ApplyError::BitmapMismatch { pool, tick });
        }
        value.set_bit(bit, exists);
    }
    Ok(words
        .into_iter()
        .map(|((pool, word), value)| (pool, word, value))
        .collect())
}

fn check_positions<S: Store>(
    store: &S,
    rows: &[(PositionId, Option<PositionState>)],
    before: &IdCounters,
    after: &IdCounters,
) -> Result<(), ApplyError> {
    let mut identities: BTreeMap<PositionId, PositionState> = BTreeMap::new();
    for (id, position) in rows {
        let Some(position) = position else {
            continue;
        };
        allocated(IdKind::Position, id.0, after.next_position_id.0)?;
        match identities.get(id).copied().or_else(|| store.position(*id)) {
            Some(current) if !same_position(&current, position) => {
                return Err(ApplyError::PositionChanged(*id));
            }
            Some(_) => {}
            None => allocated_here(IdKind::Position, id.0, before.next_position_id.0)?,
        }
        identities.insert(*id, *position);
    }
    Ok(())
}

/// Owner, pool and range never change after a position opens.
fn same_position(a: &PositionState, b: &PositionState) -> bool {
    (a.owner, a.pool, a.tick_lower, a.tick_upper) == (b.owner, b.pool, b.tick_lower, b.tick_upper)
}

fn check_transfers<S: Store>(
    store: &S,
    rows: &[(TransferId, Option<TransferRecord>)],
    before: &IdCounters,
    after: &IdCounters,
) -> Result<(), ApplyError> {
    let mut owners: BTreeMap<TransferId, Owner> = BTreeMap::new();
    for (id, record) in rows {
        let Some(record) = record else {
            continue;
        };
        if record.id != *id {
            return Err(ApplyError::TransferIdMismatch {
                key: *id,
                record: record.id,
            });
        }
        allocated(IdKind::Transfer, id.0, after.next_transfer_id.0)?;
        let current = owners
            .get(id)
            .copied()
            .or_else(|| store.transfer(*id).map(|r| r.owner));
        match current {
            Some(owner) if owner != record.owner => {
                return Err(ApplyError::TransferOwnerChanged(*id));
            }
            Some(_) => {}
            None => allocated_here(IdKind::Transfer, id.0, before.next_transfer_id.0)?,
        }
        owners.insert(*id, record.owner);
    }
    Ok(())
}
