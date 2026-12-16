//! `StableStore`: core's `Store`, `StoreMut` and `StoreScan` over the stable maps listed in
//! `memory`. The row writes keep the derived indexes (token by ledger, pool by key, transfers
//! and positions by owner) exactly as `MemStore` does; only `apply` calls them. A write that
//! keeps a row's index key leaves the index as it is: a pool's key and the owner of a
//! position or transfer never change once written, so most writes rewrite no index.

use std::ops::Bound::{Excluded, Included, Unbounded};

use alloy_primitives::U256;
use candid::Principal;
use ic_stable_structures::memory_manager::{MemoryManager, VirtualMemory};
use ic_stable_structures::{Memory, StableBTreeMap, StableCell};
use swapic_dex_core::journal::{Owner, TransferRecord};
use swapic_dex_core::store::{Store, StoreMut, StoreScan, TickRows};
use swapic_dex_core::types::keys::{
    BalanceKey, PoolKeyBytes, PositionOwnerKey, PrincipalKey, TickKey, TransferOwnerKey, WordKey,
};
use swapic_dex_core::types::{
    Account, Config, IdCounters, PoolId, PoolKey, PoolState, PositionId, PositionState, TickInfo,
    TokenId, TokenInfo, TransferId,
};

use super::storable::{
    layout_version_of, CellRow, StoredConfig, StoredCounters, StoredCountersRow, StoredPool,
    StoredPosition, StoredTick, StoredToken, StoredTransfer,
};
use crate::memory;

type Mem<M> = VirtualMemory<M>;

/// Every stored row except the event log.
pub struct StableStore<M: Memory> {
    config: StableCell<StoredConfig, Mem<M>>,
    counters: StableCell<StoredCountersRow, Mem<M>>,
    tokens: StableBTreeMap<u32, StoredToken, Mem<M>>,
    token_by_ledger: StableBTreeMap<[u8; 30], u32, Mem<M>>,
    pools: StableBTreeMap<u32, StoredPool, Mem<M>>,
    pool_by_key: StableBTreeMap<[u8; 12], u32, Mem<M>>,
    ticks: StableBTreeMap<[u8; 8], StoredTick, Mem<M>>,
    bitmap: StableBTreeMap<[u8; 6], [u8; 32], Mem<M>>,
    positions: StableBTreeMap<u64, StoredPosition, Mem<M>>,
    balances: StableBTreeMap<[u8; 66], u128, Mem<M>>,
    protocol_fees: StableBTreeMap<u32, u128, Mem<M>>,
    transfers: StableBTreeMap<u64, StoredTransfer, Mem<M>>,
    transfers_by_owner: StableBTreeMap<[u8; 70], (), Mem<M>>,
    positions_by_owner: StableBTreeMap<[u8; 70], (), Mem<M>>,
}

impl<M: Memory> StableStore<M> {
    /// Opens the maps in `manager`'s memories: empty on a fresh install, the stored rows
    /// after an upgrade.
    pub fn init(manager: &MemoryManager<M>) -> Self {
        Self {
            config: StableCell::init(manager.get(memory::CONFIG), StoredConfig::default()),
            counters: StableCell::init(manager.get(memory::COUNTERS), StoredCountersRow::default()),
            tokens: StableBTreeMap::init(manager.get(memory::TOKENS)),
            token_by_ledger: StableBTreeMap::init(manager.get(memory::TOKEN_BY_LEDGER)),
            pools: StableBTreeMap::init(manager.get(memory::POOLS)),
            pool_by_key: StableBTreeMap::init(manager.get(memory::POOL_BY_KEY)),
            ticks: StableBTreeMap::init(manager.get(memory::TICKS)),
            bitmap: StableBTreeMap::init(manager.get(memory::BITMAP)),
            positions: StableBTreeMap::init(manager.get(memory::POSITIONS)),
            balances: StableBTreeMap::init(manager.get(memory::BALANCES)),
            protocol_fees: StableBTreeMap::init(manager.get(memory::PROTOCOL_FEES)),
            transfers: StableBTreeMap::init(manager.get(memory::TRANSFERS)),
            transfers_by_owner: StableBTreeMap::init(manager.get(memory::TRANSFERS_BY_OWNER)),
            positions_by_owner: StableBTreeMap::init(manager.get(memory::POSITIONS_BY_OWNER)),
        }
    }

    /// The layout version the stored config names, read without decoding the rest of the
    /// config: `None` when not even that decodes. `upgrade` checks it before it reads
    /// anything else.
    pub fn layout_version(&self) -> Option<u32> {
        layout_version_of(self.config.get().bytes())
    }

    /// Replaces the stored config's bytes, as another layout would have written them, and
    /// returns the old ones. A test hook: it bypasses `commit`.
    #[cfg(any(test, feature = "inttest"))]
    pub fn replace_config_bytes(&mut self, bytes: Vec<u8>) -> Vec<u8> {
        use ic_stable_structures::Storable;
        let row = StoredConfig::from_bytes(std::borrow::Cow::Owned(bytes));
        self.config.set(row).into_bytes()
    }

    /// The hash of the last event's stored bytes; zeros while the log is empty.
    pub fn tip(&self) -> [u8; 32] {
        self.counters.get().value().tip
    }

    /// Records the hash of the event just appended. Only `State::commit` calls it.
    pub(crate) fn set_tip(&mut self, tip: [u8; 32]) {
        let ids = self.counters.get().value().ids;
        self.counters.set(CellRow::new(StoredCounters { ids, tip }));
    }

    /// Open transfer records.
    pub fn transfer_count(&self) -> u64 {
        self.transfers.len()
    }

    /// Approved tokens in ledger order, from the first ledger after `start_after`.
    pub fn tokens_after(
        &self,
        start_after: Option<&Principal>,
        limit: usize,
    ) -> Vec<(TokenId, TokenInfo)> {
        let low = start_after.map_or(Unbounded, |ledger| Excluded(PrincipalKey::new(ledger).0));
        self.token_by_ledger
            .range((low, Unbounded))
            .take(limit)
            .map(|entry| {
                let id = TokenId(entry.value());
                let token = self
                    .token(id)
                    .expect("BUG: the token index names a missing token");
                (id, token)
            })
            .collect()
    }

    /// Pools in id order, from the first id after `start_after`.
    pub fn pools_after(
        &self,
        start_after: Option<PoolId>,
        limit: usize,
    ) -> Vec<(PoolId, PoolState)> {
        let low = start_after.map_or(Unbounded, |id| Excluded(id.0));
        self.pools
            .range((low, Unbounded))
            .take(limit)
            .map(|entry| (PoolId(*entry.key()), entry.value().0))
            .collect()
    }

    /// The positions of one account in opening order, from the first id after
    /// `start_after`.
    pub fn position_ids_of(
        &self,
        owner: &Account,
        start_after: Option<PositionId>,
        limit: usize,
    ) -> Vec<PositionId> {
        let low = match start_after {
            None => Included(PositionOwnerKey::new(owner, PositionId(0)).0),
            Some(id) => Excluded(PositionOwnerKey::new(owner, id).0),
        };
        let high = Included(PositionOwnerKey::new(owner, PositionId(u64::MAX)).0);
        self.positions_by_owner
            .keys_range((low, high))
            .take(limit)
            .map(|key| {
                PositionOwnerKey(key)
                    .decode()
                    .expect("BUG: a stored position owner key does not decode")
                    .1
            })
            .collect()
    }

    /// The initialized ticks of `pool` above `start_after`, lowest first.
    pub fn ticks_after(
        &self,
        pool: PoolId,
        start_after: Option<i32>,
        limit: usize,
    ) -> Vec<(i32, TickInfo)> {
        let low = match start_after {
            None => Included(TickKey::new(pool, i32::MIN).0),
            Some(tick) => Excluded(TickKey::new(pool, tick).0),
        };
        let high = Included(TickKey::new(pool, i32::MAX).0);
        self.ticks
            .range((low, high))
            .take(limit)
            .map(|entry| (TickKey(*entry.key()).decode().1, entry.value().0))
            .collect()
    }

    /// The balances of every account of `owner`, by subaccount then token id, from the
    /// first one after `start_after`, which must be an account of `owner`.
    pub fn balances_after(
        &self,
        owner: &Principal,
        start_after: Option<(&Account, TokenId)>,
        limit: usize,
    ) -> Vec<(Account, TokenId, u128)> {
        let low = match start_after {
            None => Included(BalanceKey::new(&Account::new(*owner, None), TokenId(0)).0),
            Some((account, token)) => Excluded(BalanceKey::new(account, token).0),
        };
        let last = Account::new(*owner, Some([u8::MAX; 32]));
        let high = Included(BalanceKey::new(&last, TokenId(u32::MAX)).0);
        self.balances
            .range((low, high))
            .take(limit)
            .map(|entry| {
                let (account, token) = BalanceKey(*entry.key())
                    .decode()
                    .expect("BUG: a stored balance key does not decode");
                (account, token, entry.value())
            })
            .collect()
    }

    /// Open transfers in id order, from the first id after `start_after`.
    pub fn transfers_after(
        &self,
        start_after: Option<TransferId>,
        limit: usize,
    ) -> Vec<TransferRecord> {
        let low = start_after.map_or(Unbounded, |id| Excluded(id.0));
        self.transfers
            .range((low, Unbounded))
            .take(limit)
            .map(|entry| entry.value().0)
            .collect()
    }

    /// The ids of every open transfer whose books belong to an account of `owner`, by
    /// subaccount then id.
    pub fn transfer_ids_of(&self, owner: &Principal) -> Vec<TransferId> {
        let first = Account::new(*owner, None);
        let last = Account::new(*owner, Some([u8::MAX; 32]));
        let low = TransferOwnerKey::new(&first, TransferId(0)).0;
        let high = TransferOwnerKey::new(&last, TransferId(u64::MAX)).0;
        self.transfers_by_owner
            .keys_range(low..=high)
            .map(|key| {
                TransferOwnerKey(key)
                    .decode()
                    .expect("BUG: a stored transfer owner key does not decode")
                    .1
            })
            .collect()
    }
}

impl<M: Memory> Store for StableStore<M> {
    fn config(&self) -> Config {
        self.config.get().value().clone()
    }

    fn counters(&self) -> IdCounters {
        self.counters.get().value().ids
    }

    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.tokens.get(&id.0).map(|row| row.0)
    }

    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        self.token_by_ledger
            .get(&PrincipalKey::new(ledger).0)
            .map(TokenId)
    }

    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.pools.get(&id.0).map(|row| row.0)
    }

    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.pool_by_key.get(&PoolKeyBytes::new(key).0).map(PoolId)
    }

    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.ticks.get(&TickKey::new(pool, tick).0).map(|row| row.0)
    }

    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.bitmap
            .get(&WordKey::new(pool, word).0)
            .map(U256::from_be_bytes)
            .unwrap_or_default()
    }

    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.positions.get(&id.0).map(|row| row.0)
    }

    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.balances
            .get(&BalanceKey::new(account, token).0)
            .unwrap_or_default()
    }

    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.protocol_fees.get(&token.0).unwrap_or_default()
    }

    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.transfers.get(&id.0).map(|row| row.0)
    }

    /// One range of the tick map: each row after the first costs a step of the map's
    /// iterator, not a search from its root.
    fn tick_rows(&self, pool: PoolId, from: i32, to: i32) -> Option<TickRows<'_>> {
        let low = TickKey::new(pool, from.min(to)).0;
        let high = TickKey::new(pool, from.max(to)).0;
        let rows = self
            .ticks
            .range(low..=high)
            .map(|entry| (TickKey(*entry.key()).decode().1, entry.value().0));
        Some(if from <= to {
            Box::new(rows)
        } else {
            Box::new(rows.rev())
        })
    }
}

impl<M: Memory> StoreMut for StableStore<M> {
    fn write_config(&mut self, config: Config) {
        self.config.set(CellRow::new(config));
    }

    fn write_counters(&mut self, ids: IdCounters) {
        let tip = self.counters.get().value().tip;
        self.counters.set(CellRow::new(StoredCounters { ids, tip }));
    }

    fn write_token(&mut self, id: TokenId, token: TokenInfo) {
        let ledger = PrincipalKey::new(&token.ledger).0;
        if let Some(old) = self.tokens.insert(id.0, StoredToken(token)) {
            self.token_by_ledger
                .remove(&PrincipalKey::new(&old.0.ledger).0);
        }
        self.token_by_ledger.insert(ledger, id.0);
    }

    fn write_pool(&mut self, id: PoolId, pool: PoolState) {
        let key = PoolKeyBytes::new(&pool.key()).0;
        let old = self.pools.insert(id.0, StoredPool(pool));
        let old_key = old.map(|old| PoolKeyBytes::new(&old.0.key()).0);
        if old_key == Some(key) {
            return;
        }
        if let Some(old_key) = old_key {
            self.pool_by_key.remove(&old_key);
        }
        self.pool_by_key.insert(key, id.0);
    }

    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        let key = TickKey::new(pool, tick).0;
        match info {
            Some(info) => self.ticks.insert(key, StoredTick(info)),
            None => self.ticks.remove(&key),
        };
    }

    fn write_word(&mut self, pool: PoolId, word: i16, value: U256) {
        let key = WordKey::new(pool, word).0;
        if value.is_zero() {
            self.bitmap.remove(&key);
        } else {
            self.bitmap.insert(key, value.to_be_bytes::<32>());
        }
    }

    fn write_position(&mut self, id: PositionId, position: Option<PositionState>) {
        let owner = position.map(|position| position.owner);
        let old = match position {
            Some(position) => self.positions.insert(id.0, StoredPosition(position)),
            None => self.positions.remove(&id.0),
        };
        let old_owner = old.map(|old| old.0.owner);
        if old_owner == owner {
            return;
        }
        if let Some(old_owner) = old_owner {
            self.positions_by_owner
                .remove(&PositionOwnerKey::new(&old_owner, id).0);
        }
        if let Some(owner) = owner {
            self.positions_by_owner
                .insert(PositionOwnerKey::new(&owner, id).0, ());
        }
    }

    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128) {
        let key = BalanceKey::new(&account, token).0;
        if amount == 0 {
            self.balances.remove(&key);
        } else {
            self.balances.insert(key, amount);
        }
    }

    fn write_protocol_fees(&mut self, token: TokenId, amount: u128) {
        if amount == 0 {
            self.protocol_fees.remove(&token.0);
        } else {
            self.protocol_fees.insert(token.0, amount);
        }
    }

    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        let owner = record
            .as_ref()
            .and_then(|record| indexed_owner(record.owner));
        let old = match record {
            Some(record) => self.transfers.insert(id.0, StoredTransfer(record)),
            None => self.transfers.remove(&id.0),
        };
        let old_owner = old.and_then(|old| indexed_owner(old.0.owner));
        if old_owner == owner {
            return;
        }
        if let Some(old_owner) = old_owner {
            self.transfers_by_owner
                .remove(&TransferOwnerKey::new(&old_owner, id).0);
        }
        if let Some(owner) = owner {
            self.transfers_by_owner
                .insert(TransferOwnerKey::new(&owner, id).0, ());
        }
    }
}

/// The account a transfer record is indexed under: protocol-owned records are not indexed.
fn indexed_owner(owner: Owner) -> Option<Account> {
    match owner {
        Owner::Account(account) => Some(account),
        Owner::Protocol => None,
    }
}

impl<M: Memory> StoreScan for StableStore<M> {
    fn scan_tokens(&self) -> Vec<(TokenId, TokenInfo)> {
        self.tokens
            .iter()
            .map(|entry| (TokenId(*entry.key()), entry.value().0))
            .collect()
    }

    fn scan_token_index(&self) -> Vec<(Principal, TokenId)> {
        self.token_by_ledger
            .iter()
            .map(|entry| {
                let ledger = PrincipalKey(*entry.key())
                    .decode()
                    .expect("BUG: a stored ledger key does not decode");
                (ledger, TokenId(entry.value()))
            })
            .collect()
    }

    fn scan_pools(&self) -> Vec<(PoolId, PoolState)> {
        self.pools
            .iter()
            .map(|entry| (PoolId(*entry.key()), entry.value().0))
            .collect()
    }

    fn scan_pool_index(&self) -> Vec<(PoolKey, PoolId)> {
        self.pool_by_key
            .iter()
            .map(|entry| {
                let key = PoolKeyBytes(*entry.key())
                    .decode()
                    .expect("BUG: a stored pool key does not decode");
                (key, PoolId(entry.value()))
            })
            .collect()
    }

    fn scan_ticks(&self) -> Vec<(PoolId, i32, TickInfo)> {
        self.ticks
            .iter()
            .map(|entry| {
                let (pool, tick) = TickKey(*entry.key()).decode();
                (pool, tick, entry.value().0)
            })
            .collect()
    }

    fn scan_words(&self) -> Vec<(PoolId, i16, U256)> {
        self.bitmap
            .iter()
            .map(|entry| {
                let (pool, word) = WordKey(*entry.key()).decode();
                (pool, word, U256::from_be_bytes(entry.value()))
            })
            .collect()
    }

    fn scan_positions(&self) -> Vec<(PositionId, PositionState)> {
        self.positions
            .iter()
            .map(|entry| (PositionId(*entry.key()), entry.value().0))
            .collect()
    }

    fn scan_position_index(&self) -> Vec<(Account, PositionId)> {
        self.positions_by_owner
            .keys()
            .map(|key| {
                PositionOwnerKey(key)
                    .decode()
                    .expect("BUG: a stored position owner key does not decode")
            })
            .collect()
    }

    fn scan_balances(&self) -> Vec<(Account, TokenId, u128)> {
        self.balances
            .iter()
            .map(|entry| {
                let (account, token) = BalanceKey(*entry.key())
                    .decode()
                    .expect("BUG: a stored balance key does not decode");
                (account, token, entry.value())
            })
            .collect()
    }

    fn scan_protocol_fees(&self) -> Vec<(TokenId, u128)> {
        self.protocol_fees
            .iter()
            .map(|entry| (TokenId(*entry.key()), entry.value()))
            .collect()
    }

    fn scan_transfers(&self) -> Vec<(TransferId, TransferRecord)> {
        self.transfers
            .iter()
            .map(|entry| (TransferId(*entry.key()), entry.value().0))
            .collect()
    }

    fn scan_transfer_index(&self) -> Vec<(Account, TransferId)> {
        self.transfers_by_owner
            .keys()
            .map(|key| {
                TransferOwnerKey(key)
                    .decode()
                    .expect("BUG: a stored transfer owner key does not decode")
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
