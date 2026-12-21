use std::collections::{BTreeMap, BTreeSet};

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::{Owner, TransferRecord};
use crate::types::{
    Account, Config, IdCounters, PoolId, PoolKey, PoolState, PositionId, PositionState, TickInfo,
    TokenId, TokenInfo, TransferId,
};

use super::{Store, StoreMut, StoreScan, TickRows};

/// The state in ordinary maps, for tests, replay and the check tool. Its row writes keep the
/// same derived indexes as the canister's stable store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemStore {
    config: Config,
    counters: IdCounters,
    tokens: BTreeMap<TokenId, TokenInfo>,
    token_index: BTreeMap<Principal, TokenId>,
    pools: BTreeMap<PoolId, PoolState>,
    pool_index: BTreeMap<PoolKey, PoolId>,
    ticks: BTreeMap<(PoolId, i32), TickInfo>,
    words: BTreeMap<(PoolId, i16), U256>,
    positions: BTreeMap<PositionId, PositionState>,
    position_index: BTreeSet<(Account, PositionId)>,
    balances: BTreeMap<(Account, TokenId), u128>,
    protocol_fees: BTreeMap<TokenId, u128>,
    transfers: BTreeMap<TransferId, TransferRecord>,
    transfer_index: BTreeSet<(Account, TransferId)>,
}

impl Store for MemStore {
    fn config(&self) -> Config {
        self.config.clone()
    }

    fn counters(&self) -> IdCounters {
        self.counters
    }

    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.tokens.get(&id).cloned()
    }

    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        self.token_index.get(ledger).copied()
    }

    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.pools.get(&id).copied()
    }

    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.pool_index.get(key).copied()
    }

    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.ticks.get(&(pool, tick)).copied()
    }

    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.words.get(&(pool, word)).copied().unwrap_or_default()
    }

    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.positions.get(&id).copied()
    }

    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.balances
            .get(&(*account, token))
            .copied()
            .unwrap_or_default()
    }

    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.protocol_fees.get(&token).copied().unwrap_or_default()
    }

    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.transfers.get(&id).cloned()
    }

    fn tick_rows(&self, pool: PoolId, from: i32, to: i32) -> Option<TickRows<'_>> {
        let rows = self
            .ticks
            .range((pool, from.min(to))..=(pool, from.max(to)))
            .map(|((_, tick), info)| (*tick, *info));
        Some(if from <= to {
            Box::new(rows)
        } else {
            Box::new(rows.rev())
        })
    }
}

impl StoreMut for MemStore {
    fn write_config(&mut self, config: Config) {
        self.config = config;
    }

    fn write_counters(&mut self, counters: IdCounters) {
        self.counters = counters;
    }

    fn write_token(&mut self, id: TokenId, token: TokenInfo) {
        let ledger = token.ledger;
        if let Some(old) = self.tokens.insert(id, token) {
            self.token_index.remove(&old.ledger);
        }
        self.token_index.insert(ledger, id);
    }

    fn write_pool(&mut self, id: PoolId, pool: PoolState) {
        if let Some(old) = self.pools.insert(id, pool) {
            self.pool_index.remove(&old.key());
        }
        self.pool_index.insert(pool.key(), id);
    }

    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        match info {
            Some(info) => self.ticks.insert((pool, tick), info),
            None => self.ticks.remove(&(pool, tick)),
        };
    }

    fn write_word(&mut self, pool: PoolId, word: i16, value: U256) {
        if value.is_zero() {
            self.words.remove(&(pool, word));
        } else {
            self.words.insert((pool, word), value);
        }
    }

    fn write_position(&mut self, id: PositionId, position: Option<PositionState>) {
        if let Some(old) = self.positions.remove(&id) {
            self.position_index.remove(&(old.owner, id));
        }
        if let Some(position) = position {
            self.position_index.insert((position.owner, id));
            self.positions.insert(id, position);
        }
    }

    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128) {
        if amount == 0 {
            self.balances.remove(&(account, token));
        } else {
            self.balances.insert((account, token), amount);
        }
    }

    fn write_protocol_fees(&mut self, token: TokenId, amount: u128) {
        if amount == 0 {
            self.protocol_fees.remove(&token);
        } else {
            self.protocol_fees.insert(token, amount);
        }
    }

    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        if let Some(Owner::Account(owner)) = self.transfers.remove(&id).map(|old| old.owner) {
            self.transfer_index.remove(&(owner, id));
        }
        if let Some(record) = record {
            if let Owner::Account(owner) = record.owner {
                self.transfer_index.insert((owner, id));
            }
            self.transfers.insert(id, record);
        }
    }
}

impl StoreScan for MemStore {
    fn scan_tokens(&self) -> Vec<(TokenId, TokenInfo)> {
        self.tokens
            .iter()
            .map(|(id, token)| (*id, token.clone()))
            .collect()
    }

    fn scan_token_index(&self) -> Vec<(Principal, TokenId)> {
        self.token_index
            .iter()
            .map(|(ledger, id)| (*ledger, *id))
            .collect()
    }

    fn scan_pools(&self) -> Vec<(PoolId, PoolState)> {
        self.pools.iter().map(|(id, pool)| (*id, *pool)).collect()
    }

    fn scan_pool_index(&self) -> Vec<(PoolKey, PoolId)> {
        self.pool_index
            .iter()
            .map(|(key, id)| (*key, *id))
            .collect()
    }

    fn scan_ticks(&self) -> Vec<(PoolId, i32, TickInfo)> {
        self.ticks
            .iter()
            .map(|((pool, tick), info)| (*pool, *tick, *info))
            .collect()
    }

    fn scan_words(&self) -> Vec<(PoolId, i16, U256)> {
        self.words
            .iter()
            .map(|((pool, word), value)| (*pool, *word, *value))
            .collect()
    }

    fn scan_positions(&self) -> Vec<(PositionId, PositionState)> {
        self.positions
            .iter()
            .map(|(id, position)| (*id, *position))
            .collect()
    }

    fn scan_position_index(&self) -> Vec<(Account, PositionId)> {
        self.position_index.iter().copied().collect()
    }

    fn scan_balances(&self) -> Vec<(Account, TokenId, u128)> {
        self.balances
            .iter()
            .map(|((account, token), amount)| (*account, *token, *amount))
            .collect()
    }

    fn scan_protocol_fees(&self) -> Vec<(TokenId, u128)> {
        self.protocol_fees
            .iter()
            .map(|(token, amount)| (*token, *amount))
            .collect()
    }

    fn scan_transfers(&self) -> Vec<(TransferId, TransferRecord)> {
        self.transfers
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect()
    }

    fn scan_transfer_index(&self) -> Vec<(Account, TransferId)> {
        self.transfer_index.iter().copied().collect()
    }
}
