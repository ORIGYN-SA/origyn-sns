use alloy_primitives::U256;
use candid::Principal;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::events::{decode_all, DecodeError};
use crate::journal::TransferRecord;
use crate::types::{
    cbor, Account, Config, Fee, IdCounters, PoolId, PoolKey, PoolState, PositionId, PositionState,
    TickInfo, TokenId, TokenInfo, TransferId,
};

use super::changes::{balance_rows, fee_rows};
use super::{Store, StoreScan};

/// Every row of a state: the primary rows, the derived indexes and the bitmap words, each
/// list as the store's scan returned it. It carries a state from one place to another: the
/// canister's test-only state dump is `Snapshot::of(&store).encode()`, and its tests decode
/// it here. A snapshot is itself a `Store` and a `StoreScan`, so `replay::diff` and the
/// invariant checks run on it directly.
///
/// Nothing is checked or sorted on the way: a store that keeps a row, an index or the scan
/// order wrong gives a snapshot that is wrong the same way, for `diff` and the invariants
/// to find. Reads search the rows in order, which suits test-sized states.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Snapshot {
    #[n(0)]
    pub config: Config,
    #[n(1)]
    pub counters: IdCounters,
    #[n(2)]
    pub tokens: Vec<(TokenId, TokenInfo)>,
    #[cbor(n(3), with = "token_index_rows")]
    pub token_index: Vec<(Principal, TokenId)>,
    #[n(4)]
    pub pools: Vec<(PoolId, PoolState)>,
    #[cbor(n(5), with = "pool_index_rows")]
    pub pool_index: Vec<(PoolKey, PoolId)>,
    #[n(6)]
    pub ticks: Vec<(PoolId, i32, TickInfo)>,
    #[cbor(n(7), with = "word_rows")]
    pub words: Vec<(PoolId, i16, U256)>,
    #[n(8)]
    pub positions: Vec<(PositionId, PositionState)>,
    #[n(9)]
    pub position_index: Vec<(Account, PositionId)>,
    #[cbor(n(10), with = "balance_rows")]
    pub balances: Vec<(Account, TokenId, u128)>,
    #[cbor(n(11), with = "fee_rows")]
    pub protocol_fees: Vec<(TokenId, u128)>,
    #[n(12)]
    pub transfers: Vec<(TransferId, TransferRecord)>,
    #[n(13)]
    pub transfer_index: Vec<(Account, TransferId)>,
}

impl Snapshot {
    /// Every row of `store`, read through its scans.
    pub fn of<S: StoreScan>(store: &S) -> Self {
        Self {
            config: store.config(),
            counters: store.counters(),
            tokens: store.scan_tokens(),
            token_index: store.scan_token_index(),
            pools: store.scan_pools(),
            pool_index: store.scan_pool_index(),
            ticks: store.scan_ticks(),
            words: store.scan_words(),
            positions: store.scan_positions(),
            position_index: store.scan_position_index(),
            balances: store.scan_balances(),
            protocol_fees: store.scan_protocol_fees(),
            transfers: store.scan_transfers(),
            transfer_index: store.scan_transfer_index(),
        }
    }

    /// The snapshot as CBOR, with the number forms of `types::cbor`.
    pub fn encode(&self) -> Vec<u8> {
        // Writing to a Vec cannot fail and no encoder in this crate returns an error, so the
        // empty default (which does not decode) is never returned.
        minicbor::to_vec(self).unwrap_or_default()
    }

    /// The snapshot encoded as `bytes`. Trailing bytes are an error. Never panics, whatever
    /// the bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        decode_all(bytes)
    }
}

impl Store for Snapshot {
    fn config(&self) -> Config {
        self.config.clone()
    }

    fn counters(&self) -> IdCounters {
        self.counters
    }

    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        value_of(&self.tokens, &id).cloned()
    }

    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        value_of(&self.token_index, ledger).copied()
    }

    fn pool(&self, id: PoolId) -> Option<PoolState> {
        value_of(&self.pools, &id).copied()
    }

    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        value_of(&self.pool_index, key).copied()
    }

    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.ticks
            .iter()
            .find(|row| (row.0, row.1) == (pool, tick))
            .map(|row| row.2)
    }

    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.words
            .iter()
            .find(|row| (row.0, row.1) == (pool, word))
            .map(|row| row.2)
            .unwrap_or_default()
    }

    fn position(&self, id: PositionId) -> Option<PositionState> {
        value_of(&self.positions, &id).copied()
    }

    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.balances
            .iter()
            .find(|row| (&row.0, row.1) == (account, token))
            .map(|row| row.2)
            .unwrap_or_default()
    }

    fn protocol_fees(&self, token: TokenId) -> u128 {
        value_of(&self.protocol_fees, &token)
            .copied()
            .unwrap_or_default()
    }

    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        value_of(&self.transfers, &id).cloned()
    }
}

impl StoreScan for Snapshot {
    fn scan_tokens(&self) -> Vec<(TokenId, TokenInfo)> {
        self.tokens.clone()
    }

    fn scan_token_index(&self) -> Vec<(Principal, TokenId)> {
        self.token_index.clone()
    }

    fn scan_pools(&self) -> Vec<(PoolId, PoolState)> {
        self.pools.clone()
    }

    fn scan_pool_index(&self) -> Vec<(PoolKey, PoolId)> {
        self.pool_index.clone()
    }

    fn scan_ticks(&self) -> Vec<(PoolId, i32, TickInfo)> {
        self.ticks.clone()
    }

    fn scan_words(&self) -> Vec<(PoolId, i16, U256)> {
        self.words.clone()
    }

    fn scan_positions(&self) -> Vec<(PositionId, PositionState)> {
        self.positions.clone()
    }

    fn scan_position_index(&self) -> Vec<(Account, PositionId)> {
        self.position_index.clone()
    }

    fn scan_balances(&self) -> Vec<(Account, TokenId, u128)> {
        self.balances.clone()
    }

    fn scan_protocol_fees(&self) -> Vec<(TokenId, u128)> {
        self.protocol_fees.clone()
    }

    fn scan_transfers(&self) -> Vec<(TransferId, TransferRecord)> {
        self.transfers.clone()
    }

    fn scan_transfer_index(&self) -> Vec<(Account, TransferId)> {
        self.transfer_index.clone()
    }
}

/// The value of the first row with `key`.
fn value_of<'a, K: PartialEq, V>(rows: &'a [(K, V)], key: &K) -> Option<&'a V> {
    rows.iter().find(|row| row.0 == *key).map(|row| &row.1)
}

/// One token index row as a CBOR array: ledger, token.
#[derive(Encode, Decode)]
struct TokenIndexRow {
    #[cbor(n(0), with = "cbor::principal")]
    ledger: Principal,
    #[n(1)]
    token: TokenId,
}

/// One pool index row as a CBOR array: the key's token0, token1 and fee, then the pool.
#[derive(Encode, Decode)]
struct PoolIndexRow {
    #[n(0)]
    token0: TokenId,
    #[n(1)]
    token1: TokenId,
    #[n(2)]
    fee: Fee,
    #[n(3)]
    pool: PoolId,
}

/// One bitmap word row as a CBOR array: pool, word index, word.
#[derive(Encode, Decode)]
struct WordRow {
    #[n(0)]
    pool: PoolId,
    #[n(1)]
    word: i16,
    #[cbor(n(2), with = "cbor::uint256")]
    value: U256,
}

/// `rows` as a CBOR array of their row structs.
fn encode_rows<T, R: Encode<Ctx>, Ctx, W: Write>(
    rows: &[T],
    to_row: impl Fn(&T) -> R,
    e: &mut Encoder<W>,
    ctx: &mut Ctx,
) -> Result<(), encode::Error<W::Error>> {
    rows.iter().map(to_row).collect::<Vec<_>>().encode(e, ctx)
}

/// A CBOR array of row structs as rows.
fn decode_rows<'b, T, R: Decode<'b, Ctx>, Ctx>(
    d: &mut Decoder<'b>,
    ctx: &mut Ctx,
    from_row: impl Fn(R) -> T,
) -> Result<Vec<T>, decode::Error> {
    Ok(Vec::<R>::decode(d, ctx)?
        .into_iter()
        .map(from_row)
        .collect())
}

mod token_index_rows {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        rows: &[(Principal, TokenId)],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        let to_row = |(ledger, token): &(Principal, TokenId)| TokenIndexRow {
            ledger: *ledger,
            token: *token,
        };
        encode_rows(rows, to_row, e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<(Principal, TokenId)>, decode::Error> {
        decode_rows(d, ctx, |row: TokenIndexRow| (row.ledger, row.token))
    }
}

mod pool_index_rows {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        rows: &[(PoolKey, PoolId)],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        let to_row = |(key, pool): &(PoolKey, PoolId)| PoolIndexRow {
            token0: key.token0,
            token1: key.token1,
            fee: key.fee,
            pool: *pool,
        };
        encode_rows(rows, to_row, e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<(PoolKey, PoolId)>, decode::Error> {
        // The key is taken as stored, without the order check of `PoolKey::new`: a snapshot
        // shows what the store held.
        let from_row = |row: PoolIndexRow| {
            let key = PoolKey {
                token0: row.token0,
                token1: row.token1,
                fee: row.fee,
            };
            (key, row.pool)
        };
        decode_rows(d, ctx, from_row)
    }
}

mod word_rows {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        rows: &[(PoolId, i16, U256)],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        let to_row = |(pool, word, value): &(PoolId, i16, U256)| WordRow {
            pool: *pool,
            word: *word,
            value: *value,
        };
        encode_rows(rows, to_row, e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<(PoolId, i16, U256)>, decode::Error> {
        decode_rows(d, ctx, |row: WordRow| (row.pool, row.word, row.value))
    }
}
