//! A dry run of `apply`: reads go to the real store and writes are recorded instead of made.
//! `apply` checks every row before its first write, so its reads never need the recorded
//! writes. `commit` records first, so a refused call, or an event the log cannot take,
//! leaves every row untouched.

use alloy_primitives::U256;
use candid::Principal;
use swapic_dex_core::journal::TransferRecord;
use swapic_dex_core::store::{apply, ApplyError, Changes, Store, StoreMut, TickRows};
use swapic_dex_core::types::{
    Account, Config, IdCounters, PoolId, PoolKey, PoolState, PositionId, PositionState, TickInfo,
    TokenId, TokenInfo, TransferId,
};

use super::storable::encode_u160;

/// One row write of `apply`, in the order it made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    Config(Config),
    Counters(IdCounters),
    Token(TokenId, TokenInfo),
    Pool(PoolId, PoolState),
    Tick(PoolId, i32, Option<TickInfo>),
    Word(PoolId, i16, U256),
    Position(PositionId, Option<PositionState>),
    Balance(Account, TokenId, u128),
    ProtocolFees(TokenId, u128),
    Transfer(TransferId, Option<TransferRecord>),
}

/// Reads through to `base`; records writes.
pub struct Recorder<'a, S> {
    base: &'a S,
    writes: Vec<Write>,
}

impl<'a, S: Store> Recorder<'a, S> {
    /// A recorder over `base` with no writes yet.
    pub fn new(base: &'a S) -> Self {
        Self {
            base,
            writes: Vec::new(),
        }
    }

    /// The writes `apply(base, changes)` would make, or why it refuses.
    pub fn record(base: &'a S, changes: &Changes) -> Result<Vec<Write>, ApplyError> {
        let mut recorder = Self::new(base);
        apply(&mut recorder, changes)?;
        Ok(recorder.into_writes())
    }

    /// The writes recorded so far, in order.
    pub fn into_writes(self) -> Vec<Write> {
        self.writes
    }
}

/// The first pool whose price does not fit the 160 bits of its stored row.
pub fn pool_price_too_large(writes: &[Write]) -> Option<PoolId> {
    writes.iter().find_map(|write| match write {
        Write::Pool(id, pool) if encode_u160(pool.sqrt_price_x96).is_none() => Some(*id),
        _ => None,
    })
}

/// Makes the recorded writes, in order.
pub fn write_all<M: StoreMut>(store: &mut M, writes: Vec<Write>) {
    for write in writes {
        match write {
            Write::Config(config) => store.write_config(config),
            Write::Counters(counters) => store.write_counters(counters),
            Write::Token(id, token) => store.write_token(id, token),
            Write::Pool(id, pool) => store.write_pool(id, pool),
            Write::Tick(pool, tick, info) => store.write_tick(pool, tick, info),
            Write::Word(pool, word, value) => store.write_word(pool, word, value),
            Write::Position(id, position) => store.write_position(id, position),
            Write::Balance(account, token, amount) => store.write_balance(account, token, amount),
            Write::ProtocolFees(token, amount) => store.write_protocol_fees(token, amount),
            Write::Transfer(id, record) => store.write_transfer(id, record),
        }
    }
}

impl<S: Store> Store for Recorder<'_, S> {
    fn config(&self) -> Config {
        self.base.config()
    }

    fn counters(&self) -> IdCounters {
        self.base.counters()
    }

    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.base.token(id)
    }

    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        self.base.token_by_ledger(ledger)
    }

    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.base.pool(id)
    }

    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.base.pool_by_key(key)
    }

    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.base.tick(pool, tick)
    }

    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.base.bitmap_word(pool, word)
    }

    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.base.position(id)
    }

    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.base.balance(account, token)
    }

    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.base.protocol_fees(token)
    }

    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.base.transfer(id)
    }

    fn tick_rows(&self, pool: PoolId, from: i32, to: i32) -> Option<TickRows<'_>> {
        self.base.tick_rows(pool, from, to)
    }
}

impl<S: Store> StoreMut for Recorder<'_, S> {
    fn write_config(&mut self, config: Config) {
        self.writes.push(Write::Config(config));
    }

    fn write_counters(&mut self, counters: IdCounters) {
        self.writes.push(Write::Counters(counters));
    }

    fn write_token(&mut self, id: TokenId, token: TokenInfo) {
        self.writes.push(Write::Token(id, token));
    }

    fn write_pool(&mut self, id: PoolId, pool: PoolState) {
        self.writes.push(Write::Pool(id, pool));
    }

    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        self.writes.push(Write::Tick(pool, tick, info));
    }

    fn write_word(&mut self, pool: PoolId, word: i16, value: U256) {
        self.writes.push(Write::Word(pool, word, value));
    }

    fn write_position(&mut self, id: PositionId, position: Option<PositionState>) {
        self.writes.push(Write::Position(id, position));
    }

    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128) {
        self.writes.push(Write::Balance(account, token, amount));
    }

    fn write_protocol_fees(&mut self, token: TokenId, amount: u128) {
        self.writes.push(Write::ProtocolFees(token, amount));
    }

    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        self.writes.push(Write::Transfer(id, record));
    }
}
