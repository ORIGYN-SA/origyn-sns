use std::cell::RefCell;
use std::collections::BTreeMap;

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::TransferRecord;
use crate::types::{
    Account, Config, IdCounters, IdKind, PoolId, PoolKey, PoolState, PositionId, PositionState,
    TickInfo, TokenId, TokenInfo, TransferId,
};

use super::{tick_bit, word_tick_range, Changes, Store, TickWalk};

/// Why an overlay write was refused. Nothing was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayError {
    InsufficientBalance {
        account: Account,
        token: TokenId,
        balance: u128,
        required: u128,
    },
    BalanceOverflow {
        account: Account,
        token: TokenId,
    },
    InsufficientProtocolFees {
        token: TokenId,
        fees: u128,
        required: u128,
    },
    ProtocolFeesOverflow {
        token: TokenId,
    },
    /// The counter has no next id.
    IdsExhausted(IdKind),
}

/// A tick this overlay wrote: its row (`None` deletes it), and the base's row.
#[derive(Clone, Copy)]
struct TickWrite {
    info: Option<TickInfo>,
    base: Option<TickInfo>,
}

/// A scratch copy of the state. Reads see the overlay's own writes first, then the base
/// store; writes stay in the overlay until `into_changes`.
///
/// Balances and protocol fees change only by relative, checked amounts that read the current
/// value, so no code can write a balance it read earlier.
///
/// The overlay keeps each base tick row and bitmap word it reads, and reads each from the base
/// once. The base cannot change while an overlay lives: the overlay borrows it, and no code
/// holds an overlay across an await. A kept row is only ever the base's answer; a read of a
/// tick or word the overlay wrote gives the overlay's own value.
pub struct Overlay<'a, S: Store> {
    base: &'a S,
    config: Option<Config>,
    counters: Option<IdCounters>,
    tokens: BTreeMap<TokenId, TokenInfo>,
    pools: BTreeMap<PoolId, PoolState>,
    ticks: BTreeMap<(PoolId, i32), TickWrite>,
    /// The written ticks that exist here and not in the base (`true`), or in the base and not
    /// here (`false`): the bitmap bits this overlay flips. Crossing a tick flips none.
    flips: BTreeMap<(PoolId, i32), bool>,
    positions: BTreeMap<PositionId, Option<PositionState>>,
    balances: BTreeMap<(Account, TokenId), u128>,
    protocol_fees: BTreeMap<TokenId, u128>,
    transfers: BTreeMap<TransferId, Option<TransferRecord>>,
    /// The base tick rows read so far, `None` for a tick the base has no row of.
    base_ticks: RefCell<BTreeMap<(PoolId, i32), Option<TickInfo>>>,
    /// The base bitmap words read so far.
    base_words: RefCell<BTreeMap<(PoolId, i16), U256>>,
}

impl<'a, S: Store> Overlay<'a, S> {
    pub fn new(base: &'a S) -> Self {
        Self {
            base,
            config: None,
            counters: None,
            tokens: BTreeMap::new(),
            pools: BTreeMap::new(),
            ticks: BTreeMap::new(),
            flips: BTreeMap::new(),
            positions: BTreeMap::new(),
            balances: BTreeMap::new(),
            protocol_fees: BTreeMap::new(),
            transfers: BTreeMap::new(),
            base_ticks: RefCell::new(BTreeMap::new()),
            base_words: RefCell::new(BTreeMap::new()),
        }
    }

    /// The store under this overlay.
    pub(crate) fn base(&self) -> &'a S {
        self.base
    }

    /// `Store::tick`, with a base row not read yet read through `walk`, a walk over the
    /// base's rows of `pool`: what a swap does for each tick it crosses.
    pub(crate) fn tick_walked(
        &self,
        pool: PoolId,
        tick: i32,
        walk: &mut TickWalk<'a, S>,
    ) -> Option<TickInfo> {
        match self.ticks.get(&(pool, tick)) {
            Some(write) => write.info,
            None => self.base_tick_with(pool, tick, |tick| walk.read(tick)),
        }
    }

    /// The base's row of `tick`, read from the base at the first ask only.
    fn base_tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.base_tick_with(pool, tick, |tick| self.base.tick(pool, tick))
    }

    /// The base's row of `tick`: the one kept, else the one `read` reads, then kept.
    fn base_tick_with(
        &self,
        pool: PoolId,
        tick: i32,
        read: impl FnOnce(i32) -> Option<TickInfo>,
    ) -> Option<TickInfo> {
        if let Some(row) = self.base_ticks.borrow().get(&(pool, tick)) {
            return *row;
        }
        let row = read(tick);
        self.base_ticks.borrow_mut().insert((pool, tick), row);
        row
    }

    /// The base's bitmap word, read from the base at the first ask only.
    fn base_word(&self, pool: PoolId, word: i16) -> U256 {
        if let Some(value) = self.base_words.borrow().get(&(pool, word)) {
            return *value;
        }
        let value = self.base.bitmap_word(pool, word);
        self.base_words.borrow_mut().insert((pool, word), value);
        value
    }

    pub fn set_config(&mut self, config: Config) {
        self.config = Some(config);
    }

    pub fn set_token(&mut self, id: TokenId, token: TokenInfo) {
        self.tokens.insert(id, token);
    }

    pub fn set_pool(&mut self, id: PoolId, pool: PoolState) {
        self.pools.insert(id, pool);
    }

    /// `None` deletes the tick. The bitmap follows when the overlay's rows are applied.
    pub fn set_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        let base = match self.ticks.get(&(pool, tick)) {
            Some(write) => write.base,
            None => self.base_tick(pool, tick),
        };
        self.ticks.insert((pool, tick), TickWrite { info, base });
        let in_base = base.is_some();
        if info.is_some() == in_base {
            self.flips.remove(&(pool, tick));
        } else {
            self.flips.insert((pool, tick), info.is_some());
        }
    }

    /// `None` deletes the position.
    pub fn set_position(&mut self, id: PositionId, position: Option<PositionState>) {
        self.positions.insert(id, position);
    }

    /// `None` deletes the record.
    pub fn set_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        self.transfers.insert(id, record);
    }

    pub fn add_balance(
        &mut self,
        account: &Account,
        token: TokenId,
        amount: u128,
    ) -> Result<(), OverlayError> {
        let balance = self.balance(account, token).checked_add(amount).ok_or(
            OverlayError::BalanceOverflow {
                account: *account,
                token,
            },
        )?;
        self.balances.insert((*account, token), balance);
        Ok(())
    }

    pub fn sub_balance(
        &mut self,
        account: &Account,
        token: TokenId,
        amount: u128,
    ) -> Result<(), OverlayError> {
        let current = self.balance(account, token);
        let balance = current
            .checked_sub(amount)
            .ok_or(OverlayError::InsufficientBalance {
                account: *account,
                token,
                balance: current,
                required: amount,
            })?;
        self.balances.insert((*account, token), balance);
        Ok(())
    }

    pub fn add_protocol_fees(&mut self, token: TokenId, amount: u128) -> Result<(), OverlayError> {
        let fees = self
            .protocol_fees(token)
            .checked_add(amount)
            .ok_or(OverlayError::ProtocolFeesOverflow { token })?;
        self.protocol_fees.insert(token, fees);
        Ok(())
    }

    pub fn sub_protocol_fees(&mut self, token: TokenId, amount: u128) -> Result<(), OverlayError> {
        let current = self.protocol_fees(token);
        let fees = current
            .checked_sub(amount)
            .ok_or(OverlayError::InsufficientProtocolFees {
                token,
                fees: current,
                required: amount,
            })?;
        self.protocol_fees.insert(token, fees);
        Ok(())
    }

    pub fn alloc_token_id(&mut self) -> Result<TokenId, OverlayError> {
        let mut counters = self.counters();
        let id = counters.next_token_id;
        counters.next_token_id = id.next().ok_or(OverlayError::IdsExhausted(IdKind::Token))?;
        self.counters = Some(counters);
        Ok(id)
    }

    pub fn alloc_pool_id(&mut self) -> Result<PoolId, OverlayError> {
        let mut counters = self.counters();
        let id = counters.next_pool_id;
        counters.next_pool_id = id.next().ok_or(OverlayError::IdsExhausted(IdKind::Pool))?;
        self.counters = Some(counters);
        Ok(id)
    }

    pub fn alloc_position_id(&mut self) -> Result<PositionId, OverlayError> {
        let mut counters = self.counters();
        let id = counters.next_position_id;
        counters.next_position_id = id
            .next()
            .ok_or(OverlayError::IdsExhausted(IdKind::Position))?;
        self.counters = Some(counters);
        Ok(id)
    }

    pub fn alloc_transfer_id(&mut self) -> Result<TransferId, OverlayError> {
        let mut counters = self.counters();
        let id = counters.next_transfer_id;
        counters.next_transfer_id = id
            .next()
            .ok_or(OverlayError::IdsExhausted(IdKind::Transfer))?;
        self.counters = Some(counters);
        Ok(id)
    }

    /// The rows whose value differs from the base store, in key order.
    pub fn into_changes(self) -> Changes {
        let base = self.base;
        Changes {
            config: self.config.filter(|config| *config != base.config()),
            counters: self
                .counters
                .filter(|counters| *counters != base.counters()),
            tokens: self
                .tokens
                .into_iter()
                .filter(|(id, token)| base.token(*id).as_ref() != Some(token))
                .collect(),
            pools: self
                .pools
                .into_iter()
                .filter(|(id, pool)| base.pool(*id).as_ref() != Some(pool))
                .collect(),
            ticks: self
                .ticks
                .into_iter()
                .filter(|(_, write)| write.base != write.info)
                .map(|((pool, tick), write)| (pool, tick, write.info))
                .collect(),
            positions: self
                .positions
                .into_iter()
                .filter(|(id, position)| base.position(*id) != *position)
                .collect(),
            balances: self
                .balances
                .into_iter()
                .filter(|((account, token), amount)| base.balance(account, *token) != *amount)
                .map(|((account, token), amount)| (account, token, amount))
                .collect(),
            protocol_fees: self
                .protocol_fees
                .into_iter()
                .filter(|(token, amount)| base.protocol_fees(*token) != *amount)
                .collect(),
            transfers: self
                .transfers
                .into_iter()
                .filter(|(id, record)| base.transfer(*id) != *record)
                .collect(),
        }
    }
}

impl<S: Store> Store for Overlay<'_, S> {
    fn config(&self) -> Config {
        self.config.clone().unwrap_or_else(|| self.base.config())
    }

    fn counters(&self) -> IdCounters {
        self.counters.unwrap_or_else(|| self.base.counters())
    }

    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.tokens
            .get(&id)
            .cloned()
            .or_else(|| self.base.token(id))
    }

    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        if let Some((id, _)) = self
            .tokens
            .iter()
            .find(|(_, token)| token.ledger == *ledger)
        {
            return Some(*id);
        }
        // The base's token may have been rewritten here with another ledger.
        self.base.token_by_ledger(ledger).filter(|id| {
            self.tokens
                .get(id)
                .is_none_or(|token| token.ledger == *ledger)
        })
    }

    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.pools.get(&id).copied().or_else(|| self.base.pool(id))
    }

    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        if let Some((id, _)) = self.pools.iter().find(|(_, pool)| pool.key() == *key) {
            return Some(*id);
        }
        // The base's pool may have been rewritten here with another key.
        self.base
            .pool_by_key(key)
            .filter(|id| self.pools.get(id).is_none_or(|pool| pool.key() == *key))
    }

    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        match self.ticks.get(&(pool, tick)) {
            Some(write) => write.info,
            None => self.base_tick(pool, tick),
        }
    }

    /// The base word with the bits of ticks this overlay created or deleted flipped. It reads
    /// no base tick row, so a swap step costs the same however many ticks the swap crossed.
    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        let base_word = self.base_word(pool, word);
        // With no flipped tick in the pool the base word is the answer: no pool row is read.
        if self
            .flips
            .range((pool, i32::MIN)..=(pool, i32::MAX))
            .next()
            .is_none()
        {
            return base_word;
        }
        let Some(spacing) = self.pool(pool).map(|state| state.tick_spacing) else {
            return base_word;
        };
        let (low, high) = word_tick_range(word, spacing);
        self.flips
            .range((pool, low)..=(pool, high))
            .filter_map(|((_, tick), exists)| Some((tick_bit(*tick, spacing)?, *exists)))
            .fold(base_word, |mut value, ((_, bit), exists)| {
                value.set_bit(bit, exists);
                value
            })
    }

    fn position(&self, id: PositionId) -> Option<PositionState> {
        match self.positions.get(&id) {
            Some(position) => *position,
            None => self.base.position(id),
        }
    }

    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        match self.balances.get(&(*account, token)) {
            Some(amount) => *amount,
            None => self.base.balance(account, token),
        }
    }

    fn protocol_fees(&self, token: TokenId) -> u128 {
        match self.protocol_fees.get(&token) {
            Some(amount) => *amount,
            None => self.base.protocol_fees(token),
        }
    }

    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        match self.transfers.get(&id) {
            Some(record) => record.clone(),
            None => self.base.transfer(id),
        }
    }
}
