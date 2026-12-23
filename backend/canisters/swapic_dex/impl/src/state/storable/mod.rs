//! The stored form of every row. Hot rows (pools, ticks, positions, the counters) have fixed
//! big-endian layouts with a leading version byte, so a read allocates nothing but the row;
//! rarely written rows (config, tokens, transfers) are CBOR with numbered fields.
//!
//! Only `apply` writes rows, from values the engine produced, so a stored row that does not
//! decode means the memory is corrupt: reading one panics with a `BUG:` message.
//!
//! The two cells, config and counters, decode their rows when the state opens, which on an
//! upgrade comes before `upgrade` has checked the stored layout. So a cell row that does not
//! decode (another layout wrote it) still loads as a `CellRow` and panics only when read, and
//! the layout check reads the config's layout version alone (`layout_version_of`).

use std::borrow::Cow;

use alloy_primitives::U256;
use ic_stable_structures::storable::Bound;
use ic_stable_structures::Storable;
use swapic_dex_core::journal::TransferRecord;
use swapic_dex_core::types::keys::AccountKey;
use swapic_dex_core::types::{
    Config, EventId, Fee, IdCounters, PoolId, PoolState, PositionId, PositionState, TickInfo,
    TickSpacing, TokenId, TokenInfo, TransferId,
};

/// The version byte of the first fixed layout of pools, ticks, positions and the counters.
pub const ROW_V1: u8 = 1;
/// `PoolState` v1: version, token0, token1, fee, tick spacing, a 160-bit price, tick,
/// liquidity, two fee growths, two reserves, the creating event.
pub const POOL_V1_LEN: usize = 161;
/// `TickInfo` v1: version, `liquidity_gross`, `liquidity_net`, two fee growths outside.
pub const TICK_V1_LEN: usize = 97;
/// `PositionState` v1: version, owner, pool, range, liquidity, two fee growths inside, two
/// owed amounts.
pub const POSITION_V1_LEN: usize = 187;
/// The counters v1: version, four next ids and the event log's tip hash.
pub const COUNTERS_V1_LEN: usize = 57;

/// The largest square root price a pool row holds: 2^160 - 1.
pub fn max_stored_sqrt_price() -> U256 {
    (U256::ONE << 160) - U256::ONE
}

/// A row stored alone in a stable cell.
pub trait CellValue: Sized {
    /// The panic message of a stored row that does not decode.
    const DAMAGED: &'static str;

    fn encode(&self) -> Vec<u8>;

    /// `None` when `bytes` are not a row of this layout.
    fn decode(bytes: &[u8]) -> Option<Self>;
}

/// A cell row as stored: its bytes, and the value they hold when they decode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellRow<T> {
    bytes: Vec<u8>,
    value: Option<T>,
}

impl<T: CellValue> CellRow<T> {
    pub fn new(value: T) -> Self {
        Self {
            bytes: value.encode(),
            value: Some(value),
        }
    }

    /// The stored value. Panics with a `BUG:` message when the stored bytes do not decode.
    pub fn value(&self) -> &T {
        self.value
            .as_ref()
            .unwrap_or_else(|| panic!("{}", T::DAMAGED))
    }

    /// The stored bytes, as they are.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl<T: CellValue + Default> Default for CellRow<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// The canister's settings, CBOR, in their cell.
pub type StoredConfig = CellRow<Config>;

/// The counters in their cell.
pub type StoredCountersRow = CellRow<StoredCounters>;

/// The next ids and the hash of the last event (zeros while the log is empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoredCounters {
    pub ids: IdCounters,
    pub tip: [u8; 32],
}

/// The layout version a stored config names, read alone: every layout stores the config as a
/// CBOR array whose first item is the layout version. `None` when the bytes do not start that
/// way.
pub fn layout_version_of(config: &[u8]) -> Option<u32> {
    let mut decoder = minicbor::Decoder::new(config);
    match decoder.array().ok()? {
        Some(0) => None,
        _ => decoder.u32().ok(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredToken(pub TokenInfo);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredPool(pub PoolState);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredTick(pub TickInfo);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredPosition(pub PositionState);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTransfer(pub TransferRecord);

/// The fixed bytes of a pool, or `None` when its price does not fit 160 bits.
pub fn encode_pool(pool: &PoolState) -> Option<Vec<u8>> {
    let price = encode_u160(pool.sqrt_price_x96)?;
    let mut out = Vec::with_capacity(POOL_V1_LEN);
    out.push(ROW_V1);
    out.extend_from_slice(&pool.token0.0.to_be_bytes());
    out.extend_from_slice(&pool.token1.0.to_be_bytes());
    out.extend_from_slice(&pool.fee.pips().to_be_bytes());
    out.extend_from_slice(&pool.tick_spacing.get().to_be_bytes());
    out.extend_from_slice(&price);
    out.extend_from_slice(&pool.tick.to_be_bytes());
    out.extend_from_slice(&pool.liquidity.to_be_bytes());
    out.extend_from_slice(&pool.fee_growth_global0_x128.to_be_bytes::<32>());
    out.extend_from_slice(&pool.fee_growth_global1_x128.to_be_bytes::<32>());
    out.extend_from_slice(&pool.reserve0.to_be_bytes());
    out.extend_from_slice(&pool.reserve1.to_be_bytes());
    out.extend_from_slice(&pool.created_event.0.to_be_bytes());
    Some(out)
}

/// The pool stored as `bytes`, or `None` when they are not a v1 pool row.
pub fn decode_pool(bytes: &[u8]) -> Option<PoolState> {
    let mut r = Reader::row(bytes, POOL_V1_LEN)?;
    let pool = PoolState {
        token0: TokenId(r.u32()?),
        token1: TokenId(r.u32()?),
        fee: Fee::new(r.u32()?).ok()?,
        tick_spacing: TickSpacing::new(r.i32()?).ok()?,
        sqrt_price_x96: r.u160()?,
        tick: r.i32()?,
        liquidity: r.u128()?,
        fee_growth_global0_x128: r.u256()?,
        fee_growth_global1_x128: r.u256()?,
        reserve0: r.u128()?,
        reserve1: r.u128()?,
        created_event: EventId(r.u64()?),
    };
    r.finish()?;
    Some(pool)
}

/// The fixed bytes of a tick.
pub fn encode_tick(tick: &TickInfo) -> Vec<u8> {
    let mut out = Vec::with_capacity(TICK_V1_LEN);
    out.push(ROW_V1);
    out.extend_from_slice(&tick.liquidity_gross.to_be_bytes());
    out.extend_from_slice(&tick.liquidity_net.to_be_bytes());
    out.extend_from_slice(&tick.fee_growth_outside0_x128.to_be_bytes::<32>());
    out.extend_from_slice(&tick.fee_growth_outside1_x128.to_be_bytes::<32>());
    out
}

/// The tick stored as `bytes`, or `None` when they are not a v1 tick row.
pub fn decode_tick(bytes: &[u8]) -> Option<TickInfo> {
    let mut r = Reader::row(bytes, TICK_V1_LEN)?;
    let tick = TickInfo {
        liquidity_gross: r.u128()?,
        liquidity_net: r.i128()?,
        fee_growth_outside0_x128: r.u256()?,
        fee_growth_outside1_x128: r.u256()?,
    };
    r.finish()?;
    Some(tick)
}

/// The fixed bytes of a position.
pub fn encode_position(position: &PositionState) -> Vec<u8> {
    let mut out = Vec::with_capacity(POSITION_V1_LEN);
    out.push(ROW_V1);
    out.extend_from_slice(&AccountKey::new(&position.owner).0);
    out.extend_from_slice(&position.pool.0.to_be_bytes());
    out.extend_from_slice(&position.tick_lower.to_be_bytes());
    out.extend_from_slice(&position.tick_upper.to_be_bytes());
    out.extend_from_slice(&position.liquidity.to_be_bytes());
    out.extend_from_slice(&position.fee_growth_inside0_last_x128.to_be_bytes::<32>());
    out.extend_from_slice(&position.fee_growth_inside1_last_x128.to_be_bytes::<32>());
    out.extend_from_slice(&position.tokens_owed0.to_be_bytes());
    out.extend_from_slice(&position.tokens_owed1.to_be_bytes());
    out
}

/// The position stored as `bytes`, or `None` when they are not a v1 position row.
pub fn decode_position(bytes: &[u8]) -> Option<PositionState> {
    let mut r = Reader::row(bytes, POSITION_V1_LEN)?;
    let position = PositionState {
        owner: AccountKey(r.take()?).decode().ok()?,
        pool: PoolId(r.u32()?),
        tick_lower: r.i32()?,
        tick_upper: r.i32()?,
        liquidity: r.u128()?,
        fee_growth_inside0_last_x128: r.u256()?,
        fee_growth_inside1_last_x128: r.u256()?,
        tokens_owed0: r.u128()?,
        tokens_owed1: r.u128()?,
    };
    r.finish()?;
    Some(position)
}

/// The fixed bytes of the counters.
pub fn encode_counters(counters: &StoredCounters) -> Vec<u8> {
    let ids = counters.ids;
    let mut out = Vec::with_capacity(COUNTERS_V1_LEN);
    out.push(ROW_V1);
    out.extend_from_slice(&ids.next_token_id.0.to_be_bytes());
    out.extend_from_slice(&ids.next_pool_id.0.to_be_bytes());
    out.extend_from_slice(&ids.next_position_id.0.to_be_bytes());
    out.extend_from_slice(&ids.next_transfer_id.0.to_be_bytes());
    out.extend_from_slice(&counters.tip);
    out
}

/// The counters stored as `bytes`, or `None` when they are not a v1 counters row.
pub fn decode_counters(bytes: &[u8]) -> Option<StoredCounters> {
    let mut r = Reader::row(bytes, COUNTERS_V1_LEN)?;
    let ids = IdCounters {
        next_token_id: TokenId(r.u32()?),
        next_pool_id: PoolId(r.u32()?),
        next_position_id: PositionId(r.u64()?),
        next_transfer_id: TransferId(r.u64()?),
    };
    let counters = StoredCounters {
        ids,
        tip: r.take()?,
    };
    r.finish()?;
    Some(counters)
}

/// The 20 big-endian bytes of `value`, or `None` when it does not fit 160 bits.
pub fn encode_u160(value: U256) -> Option<[u8; 20]> {
    let bytes = value.to_be_bytes::<32>();
    let (high, low) = bytes.split_last_chunk::<20>()?;
    high.iter().all(|byte| *byte == 0).then_some(*low)
}

/// Reads a fixed row front to back. Every read returns `None` past the end.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    /// A reader after the version byte of a v1 row of `len` bytes.
    fn row(bytes: &'a [u8], len: usize) -> Option<Self> {
        if bytes.len() != len {
            return None;
        }
        let (version, rest) = bytes.split_first()?;
        (*version == ROW_V1).then_some(Self { bytes: rest })
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.bytes.split_first_chunk::<N>()?;
        self.bytes = rest;
        Some(*head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.take().map(i32::from_be_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }

    fn u128(&mut self) -> Option<u128> {
        self.take().map(u128::from_be_bytes)
    }

    fn i128(&mut self) -> Option<i128> {
        self.take().map(i128::from_be_bytes)
    }

    fn u160(&mut self) -> Option<U256> {
        self.take::<20>().map(|bytes| {
            let mut wide = [0u8; 32];
            wide.iter_mut()
                .skip(12)
                .zip(bytes)
                .for_each(|(slot, byte)| *slot = byte);
            U256::from_be_bytes(wide)
        })
    }

    fn u256(&mut self) -> Option<U256> {
        self.take().map(U256::from_be_bytes::<32>)
    }

    /// `Some` when every byte was read.
    fn finish(self) -> Option<()> {
        self.bytes.is_empty().then_some(())
    }
}

/// A cell row loads whatever bytes it holds; see the module doc.
impl<T: CellValue> Storable for CellRow<T> {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.bytes)
    }

    fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        let bytes = bytes.into_owned();
        let value = T::decode(&bytes);
        Self { bytes, value }
    }

    const BOUND: Bound = Bound::Unbounded;
}

impl CellValue for Config {
    const DAMAGED: &'static str = "BUG: the stored config does not decode";

    fn encode(&self) -> Vec<u8> {
        to_cbor(self)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        minicbor::decode(bytes).ok()
    }
}

impl CellValue for StoredCounters {
    const DAMAGED: &'static str = "BUG: the stored counters do not decode";

    fn encode(&self) -> Vec<u8> {
        encode_counters(self)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        decode_counters(bytes)
    }
}

impl Storable for StoredToken {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(to_cbor(&self.0))
    }

    fn into_bytes(self) -> Vec<u8> {
        to_cbor(&self.0)
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(minicbor::decode(&bytes).expect("BUG: a stored token row does not decode"))
    }

    const BOUND: Bound = Bound::Unbounded;
}

impl Storable for StoredPool {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.into_bytes())
    }

    fn into_bytes(self) -> Vec<u8> {
        encode_pool(&self.0).expect("BUG: a pool price above 160 bits reached the store")
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(decode_pool(&bytes).expect("BUG: a stored pool row does not decode"))
    }

    const BOUND: Bound = Bound::Bounded {
        max_size: 256,
        is_fixed_size: false,
    };
}

impl Storable for StoredTick {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(encode_tick(&self.0))
    }

    fn into_bytes(self) -> Vec<u8> {
        encode_tick(&self.0)
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(decode_tick(&bytes).expect("BUG: a stored tick row does not decode"))
    }

    const BOUND: Bound = Bound::Bounded {
        max_size: 128,
        is_fixed_size: false,
    };
}

impl Storable for StoredPosition {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(encode_position(&self.0))
    }

    fn into_bytes(self) -> Vec<u8> {
        encode_position(&self.0)
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(decode_position(&bytes).expect("BUG: a stored position row does not decode"))
    }

    const BOUND: Bound = Bound::Bounded {
        max_size: 256,
        is_fixed_size: false,
    };
}

impl Storable for StoredTransfer {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(to_cbor(&self.0))
    }

    fn into_bytes(self) -> Vec<u8> {
        to_cbor(&self.0)
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(minicbor::decode(&bytes).expect("BUG: a stored transfer record does not decode"))
    }

    const BOUND: Bound = Bound::Unbounded;
}

/// CBOR of a value whose encoding cannot fail: every encoder of core writes to a `Vec`.
fn to_cbor<T: minicbor::Encode<()>>(value: &T) -> Vec<u8> {
    minicbor::to_vec(value).expect("BUG: a core row failed to encode")
}

#[cfg(test)]
mod tests;
