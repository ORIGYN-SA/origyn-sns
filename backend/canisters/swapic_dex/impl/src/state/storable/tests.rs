use std::borrow::Cow;

use alloy_primitives::U256;
use candid::Principal;
use ic_stable_structures::storable::Bound;
use ic_stable_structures::Storable;
use swapic_dex_core::journal::{
    ErrorText, Owner, Purpose, TransferKind, TransferRecord, TransferState,
};
use swapic_dex_core::types::{
    Account, BuildVersion, Config, EventId, Fee, FeeTier, IdCounters, LedgerKind, PauseState,
    PoolId, PoolState, PositionId, PositionState, TickInfo, TickSpacing, TokenId, TokenInfo,
    TokenPauseBy, TransferId,
};

use super::*;
use crate::state::config::default_limits;

/// Values at and next to both ends of each stored number type: min, min+1, max-1, max, and
/// for signed types also -1, 0 and 1.
const U32: [u32; 4] = [0, 1, u32::MAX - 1, u32::MAX];
const U64: [u64; 4] = [0, 1, u64::MAX - 1, u64::MAX];
const U128: [u128; 4] = [0, 1, u128::MAX - 1, u128::MAX];
const I32: [i32; 7] = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
const I128: [i128; 7] = [i128::MIN, i128::MIN + 1, -1, 0, 1, i128::MAX - 1, i128::MAX];
/// The fees a pool can have: 0 to 999,999 pips.
const FEES: [u32; 4] = [0, 1, 999_998, 999_999];
/// The tick spacings a pool can have: 1 to 16,383.
const SPACINGS: [i32; 4] = [1, 2, 16_382, 16_383];

fn u256_edges() -> [U256; 4] {
    [U256::ZERO, U256::ONE, U256::MAX - U256::ONE, U256::MAX]
}

fn price_edges() -> [U256; 4] {
    let max = max_stored_sqrt_price();
    [U256::ZERO, U256::ONE, max - U256::ONE, max]
}

/// Principals of every length a row can hold: none, one byte, ten bytes, 29 bytes.
fn principals() -> [Principal; 4] {
    [
        Principal::management_canister(),
        Principal::anonymous(),
        Principal::from_slice(&[0xAB; 10]),
        Principal::from_slice(&[0xFF; 29]),
    ]
}

fn subaccounts() -> [Option<[u8; 32]>; 4] {
    [None, Some([1; 32]), Some([0xFE; 32]), Some([0xFF; 32])]
}

/// Picks entry `i` of `values`, the last one once `i` runs past the end.
fn at<T: Copy, const N: usize>(values: [T; N], i: usize) -> T {
    values[i.min(N - 1)]
}

/// Enough rows that every edge of every field appears in at least one.
const ROWS: usize = 7;

fn pool(i: usize) -> PoolState {
    PoolState {
        token0: TokenId(at(U32, i)),
        token1: TokenId(at(U32, i + 1)),
        fee: Fee::new(at(FEES, i)).unwrap(),
        tick_spacing: TickSpacing::new(at(SPACINGS, i)).unwrap(),
        sqrt_price_x96: at(price_edges(), i),
        tick: at(I32, i),
        liquidity: at(U128, i),
        fee_growth_global0_x128: at(u256_edges(), i),
        fee_growth_global1_x128: at(u256_edges(), 3 - i.min(3)),
        reserve0: at(U128, 3 - i.min(3)),
        reserve1: at(U128, i),
        created_event: EventId(at(U64, i)),
    }
}

fn tick(i: usize) -> TickInfo {
    TickInfo {
        liquidity_gross: at(U128, i),
        liquidity_net: at(I128, i),
        fee_growth_outside0_x128: at(u256_edges(), i),
        fee_growth_outside1_x128: at(u256_edges(), 3 - i.min(3)),
    }
}

fn position(i: usize) -> PositionState {
    PositionState {
        owner: Account::new(at(principals(), i), at(subaccounts(), i)),
        pool: PoolId(at(U32, i)),
        tick_lower: at(I32, i),
        tick_upper: at(I32, 6 - i.min(6)),
        liquidity: at(U128, i),
        fee_growth_inside0_last_x128: at(u256_edges(), i),
        fee_growth_inside1_last_x128: at(u256_edges(), 3 - i.min(3)),
        tokens_owed0: at(U128, i),
        tokens_owed1: at(U128, 3 - i.min(3)),
    }
}

fn counters(i: usize) -> StoredCounters {
    StoredCounters {
        ids: IdCounters {
            next_token_id: TokenId(at(U32, i)),
            next_pool_id: PoolId(at(U32, 3 - i.min(3))),
            next_position_id: PositionId(at(U64, i)),
            next_transfer_id: TransferId(at(U64, 3 - i.min(3))),
        },
        tip: [i as u8; 32],
    }
}

fn config(i: usize) -> Config {
    Config {
        layout_version: at(U32, i),
        version: BuildVersion {
            major: at(U32, i),
            minor: 2,
            patch: at(U32, 3 - i.min(3)),
        },
        commit_hash: "abc".repeat(i),
        test_mode: i.is_multiple_of(2),
        sns_governance: at(principals(), i),
        guardians: principals()[..i.min(3)].to_vec(),
        paused: PauseState {
            swaps: i % 2 == 1,
            ..PauseState::default()
        },
        protocol_fee_divisor: u8::try_from(i * 40).unwrap_or(u8::MAX),
        fee_tiers: vec![FeeTier {
            fee: Fee::new(at(FEES, i)).unwrap(),
            tick_spacing: TickSpacing::new(at(SPACINGS, i)).unwrap(),
        }],
        limits: default_limits(),
    }
}

fn token(i: usize) -> TokenInfo {
    TokenInfo {
        ledger: at(principals(), i),
        symbol: "X".repeat(i * 5),
        decimals: u8::try_from(i * 40).unwrap_or(u8::MAX),
        fee: at(U128, i),
        minting_account: (i % 2 == 1)
            .then(|| Account::new(at(principals(), i), at(subaccounts(), i))),
        approved_event: EventId(at(U64, i)),
        paused: i.is_multiple_of(2),
        ledger_kind: if i.is_multiple_of(2) {
            LedgerKind::Dfinity
        } else {
            LedgerKind::Other
        },
        ledger_module_hash: (i.is_multiple_of(2)).then_some([i as u8; 32]),
        ledger_controllers: principals()[..i.min(4)].to_vec(),
        paused_by: i.is_multiple_of(2).then_some(TokenPauseBy::Dex {
            transfer: TransferId(at(U64, i)),
        }),
    }
}

fn transfer(i: usize) -> TransferRecord {
    let account = Account::new(at(principals(), i), at(subaccounts(), i));
    TransferRecord {
        id: TransferId(at(U64, i)),
        token: TokenId(at(U32, i)),
        kind: if i.is_multiple_of(2) {
            TransferKind::Deposit { from: account }
        } else {
            TransferKind::Withdrawal { to: account }
        },
        owner: if i.is_multiple_of(3) {
            Owner::Protocol
        } else {
            Owner::Account(account)
        },
        amount: at(U128, 3 - i.min(3)),
        fee: (i % 2 == 1).then(|| at(U128, i)),
        memo: [i as u8; 16],
        created_at_time: at(U64, i),
        purpose: match i % 8 {
            0 => Purpose::Deposit,
            1 => Purpose::Withdraw,
            2 => Purpose::Swap,
            3 => Purpose::AddLiquidity,
            4 => Purpose::RemoveLiquidity,
            5 => Purpose::CollectFees,
            6 => Purpose::Refund,
            _ => Purpose::ProtocolFees,
        },
        event: EventId(at(U64, i)),
        state: match i % 3 {
            0 => TransferState::InFlight { since: at(U64, i) },
            1 => TransferState::Unknown { since: 1 },
            _ => TransferState::Stuck { since: u64::MAX },
        },
        attempts: at(U32, i),
        any_unknown: i % 2 == 1,
        last_error: (i.is_multiple_of(2)).then(|| ErrorText::new(&"e".repeat(i * 100))),
    }
}

/// Round trips `value` through `Storable` and checks the encoding fits the bound.
fn round_trip<T: Storable + Clone + PartialEq + std::fmt::Debug>(value: T) {
    let bytes = value.to_bytes().into_owned();
    assert_eq!(value.clone().into_bytes(), bytes);
    if let Bound::Bounded {
        max_size,
        is_fixed_size,
    } = T::BOUND
    {
        assert!(bytes.len() <= max_size as usize, "{} bytes", bytes.len());
        if is_fixed_size {
            assert_eq!(bytes.len(), max_size as usize);
        }
    }
    assert_eq!(T::from_bytes(Cow::Owned(bytes)), value);
}

#[test]
fn pool_rows_round_trip_at_every_edge() {
    for i in 0..ROWS {
        let row = pool(i);
        let bytes = encode_pool(&row).unwrap();
        assert_eq!(bytes.len(), POOL_V1_LEN);
        assert_eq!(bytes[0], ROW_V1);
        assert_eq!(decode_pool(&bytes), Some(row), "row {i}");
        round_trip(StoredPool(row));
    }
}

#[test]
fn tick_rows_round_trip_at_every_edge() {
    for i in 0..ROWS {
        let row = tick(i);
        let bytes = encode_tick(&row);
        assert_eq!(bytes.len(), TICK_V1_LEN);
        assert_eq!(bytes[0], ROW_V1);
        assert_eq!(decode_tick(&bytes), Some(row), "row {i}");
        round_trip(StoredTick(row));
    }
}

#[test]
fn position_rows_round_trip_at_every_edge() {
    for i in 0..ROWS {
        let row = position(i);
        let bytes = encode_position(&row);
        assert_eq!(bytes.len(), POSITION_V1_LEN);
        assert_eq!(bytes[0], ROW_V1);
        assert_eq!(decode_position(&bytes), Some(row), "row {i}");
        round_trip(StoredPosition(row));
    }
}

#[test]
fn counters_round_trip_at_every_edge() {
    for i in 0..ROWS {
        let row = counters(i);
        let bytes = encode_counters(&row);
        assert_eq!(bytes.len(), COUNTERS_V1_LEN);
        assert_eq!(bytes[0], ROW_V1);
        assert_eq!(decode_counters(&bytes), Some(row), "row {i}");
        round_trip(CellRow::new(row));
    }
}

#[test]
fn the_default_counters_are_version_1_zero_ids_and_a_zero_tip() {
    let bytes = encode_counters(&StoredCounters::default());
    let mut expected = vec![0; COUNTERS_V1_LEN];
    expected[0] = ROW_V1;
    assert_eq!(bytes, expected);
    assert_eq!(StoredCountersRow::default().bytes(), expected);
}

#[test]
fn cbor_rows_round_trip() {
    for i in 0..ROWS {
        round_trip(StoredConfig::new(config(i)));
        round_trip(StoredToken(token(i)));
        round_trip(StoredTransfer(transfer(i)));
    }
    round_trip(StoredConfig::default());
}

#[test]
fn a_cell_row_holds_its_value_and_the_bytes_it_is_stored_as() {
    let row = StoredConfig::new(config(2));
    assert_eq!(row.value(), &config(2));
    assert_eq!(row.bytes(), minicbor::to_vec(config(2)).unwrap());
    let row = CellRow::new(counters(3));
    assert_eq!(row.value(), &counters(3));
    assert_eq!(row.bytes(), encode_counters(&counters(3)));
}

#[test]
fn a_cell_row_that_does_not_decode_still_loads_with_its_bytes() {
    for bytes in [vec![0xFF], Vec::new(), later_layout_config()] {
        let row = StoredConfig::from_bytes(Cow::Owned(bytes.clone()));
        assert_eq!(row.bytes(), bytes);
        assert_eq!(row.to_bytes().into_owned(), bytes);
        assert_eq!(row.into_bytes(), bytes);
    }
    let mut version2 = encode_counters(&counters(1));
    version2[0] = 2;
    let row = StoredCountersRow::from_bytes(Cow::Owned(version2.clone()));
    assert_eq!(row.bytes(), version2);
}

/// The config of a later layout: version 2, and a second field this code reads as a
/// `BuildVersion` but which is now text.
fn later_layout_config() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = minicbor::Encoder::new(&mut bytes);
    encoder
        .array(2)
        .unwrap()
        .u32(2)
        .unwrap()
        .str("later")
        .unwrap();
    bytes
}

#[test]
fn the_layout_version_reads_alone_from_a_stored_config() {
    for i in 0..ROWS {
        let config = config(i);
        let bytes = minicbor::to_vec(&config).unwrap();
        assert_eq!(
            layout_version_of(&bytes),
            Some(config.layout_version),
            "row {i}"
        );
    }
    let later = later_layout_config();
    assert_eq!(layout_version_of(&later), Some(2));
    assert_eq!(<Config as CellValue>::decode(&later), None);
}

#[test]
fn bytes_that_do_not_start_with_a_layout_version_name_none() {
    let not_a_version = [
        Vec::new(),
        vec![0xFF],
        // An empty array.
        vec![0x80],
        // A number, not an array.
        vec![0x01],
        // An array whose first item is text.
        vec![0x81, 0x61, b'x'],
        // An array whose first item is above u32.
        vec![0x81, 0x1B, 1, 0, 0, 0, 0, 0, 0, 0],
    ];
    for bytes in not_a_version {
        assert_eq!(layout_version_of(&bytes), None, "{bytes:?}");
    }
}

#[test]
fn numbers_are_stored_big_endian_after_the_version() {
    let row = PoolState {
        token0: TokenId(0x0102_0304),
        ..pool(0)
    };
    assert_eq!(encode_pool(&row).unwrap()[1..5], [1, 2, 3, 4]);
    let row = TickInfo {
        liquidity_net: -2,
        ..tick(3)
    };
    let bytes = encode_tick(&row);
    assert_eq!(bytes[17..33], (-2i128).to_be_bytes());
    let row = StoredCounters {
        ids: IdCounters {
            next_token_id: TokenId(0x0102_0304),
            ..IdCounters::default()
        },
        tip: [9; 32],
    };
    let bytes = encode_counters(&row);
    assert_eq!(bytes[..5], [ROW_V1, 1, 2, 3, 4]);
    assert_eq!(bytes[25..], [9; 32]);
}

#[test]
fn a_price_of_160_bits_is_stored_and_a_wider_one_is_not() {
    let max = max_stored_sqrt_price();
    assert_eq!(max, (U256::ONE << 160) - U256::ONE);
    assert_eq!(encode_u160(max), Some([0xFF; 20]));
    assert_eq!(encode_u160(U256::ZERO), Some([0; 20]));
    assert_eq!(encode_u160(max + U256::ONE), None);
    assert_eq!(encode_u160(U256::MAX), None);
    let row = PoolState {
        sqrt_price_x96: max + U256::ONE,
        ..pool(0)
    };
    assert_eq!(encode_pool(&row), None);
}

#[test]
#[should_panic(expected = "BUG: a pool price above 160 bits reached the store")]
fn storing_a_wider_price_is_a_bug() {
    let row = PoolState {
        sqrt_price_x96: U256::MAX,
        ..pool(0)
    };
    StoredPool(row).into_bytes();
}

/// `bytes` one byte short, one byte long, and with versions 0 and 2.
fn damaged(bytes: &[u8]) -> [Vec<u8>; 4] {
    let short = bytes[..bytes.len() - 1].to_vec();
    let long = [bytes, &[0]].concat();
    let mut version0 = bytes.to_vec();
    version0[0] = 0;
    let mut version2 = bytes.to_vec();
    version2[0] = 2;
    [short, long, version0, version2]
}

#[test]
fn rows_of_the_wrong_length_or_version_do_not_decode() {
    for bytes in damaged(&encode_pool(&pool(1)).unwrap()) {
        assert_eq!(decode_pool(&bytes), None);
    }
    for bytes in damaged(&encode_tick(&tick(1))) {
        assert_eq!(decode_tick(&bytes), None);
    }
    for bytes in damaged(&encode_position(&position(1))) {
        assert_eq!(decode_position(&bytes), None);
    }
    for bytes in damaged(&encode_counters(&counters(1))) {
        assert_eq!(decode_counters(&bytes), None);
    }
    assert_eq!(decode_pool(&[]), None);
    assert_eq!(decode_tick(&[]), None);
    assert_eq!(decode_position(&[]), None);
    assert_eq!(decode_counters(&[]), None);
}

#[test]
fn a_pool_row_with_an_invalid_fee_or_spacing_does_not_decode() {
    let bytes = encode_pool(&pool(0)).unwrap();
    let mut bad_fee = bytes.clone();
    bad_fee[9..13].copy_from_slice(&1_000_000u32.to_be_bytes());
    assert_eq!(decode_pool(&bad_fee), None);
    let mut bad_spacing = bytes.clone();
    bad_spacing[13..17].copy_from_slice(&0i32.to_be_bytes());
    assert_eq!(decode_pool(&bad_spacing), None);
}

#[test]
fn a_position_row_with_an_invalid_owner_does_not_decode() {
    let mut bytes = encode_position(&position(0));
    // The owner's principal length byte, at most 29.
    bytes[1] = 30;
    assert_eq!(decode_position(&bytes), None);
}

#[test]
#[should_panic(expected = "BUG: a stored pool row does not decode")]
fn reading_a_damaged_pool_row_is_a_bug() {
    StoredPool::from_bytes(Cow::Borrowed(&[1, 2, 3]));
}

#[test]
#[should_panic(expected = "BUG: a stored tick row does not decode")]
fn reading_a_damaged_tick_row_is_a_bug() {
    StoredTick::from_bytes(Cow::Borrowed(&[]));
}

#[test]
#[should_panic(expected = "BUG: a stored position row does not decode")]
fn reading_a_damaged_position_row_is_a_bug() {
    StoredPosition::from_bytes(Cow::Borrowed(&[ROW_V1]));
}

#[test]
#[should_panic(expected = "BUG: the stored counters do not decode")]
fn reading_damaged_counters_is_a_bug() {
    StoredCountersRow::from_bytes(Cow::Borrowed(&[0; 3])).value();
}

#[test]
#[should_panic(expected = "BUG: the stored config does not decode")]
fn reading_a_damaged_config_is_a_bug() {
    StoredConfig::from_bytes(Cow::Borrowed(&[0xFF])).value();
}

#[test]
#[should_panic(expected = "BUG: a stored token row does not decode")]
fn reading_a_damaged_token_row_is_a_bug() {
    StoredToken::from_bytes(Cow::Borrowed(&[0xFF]));
}

#[test]
#[should_panic(expected = "BUG: a stored transfer record does not decode")]
fn reading_a_damaged_transfer_record_is_a_bug() {
    StoredTransfer::from_bytes(Cow::Borrowed(&[0xFF]));
}
