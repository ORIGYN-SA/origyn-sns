use proptest::prelude::*;

use super::*;
use crate::journal::{Purpose, RecordStart, TransferRecord};
use crate::ops::{self, Commit, CreatePoolArgs};
use crate::pool::{self as engine, StepBudget, SwapAmount};
use crate::store::testing::{
    self, account, ledger, tick_info, token_info, Op, Spoil, Tampered, NOW,
};
use crate::store::{apply, MemStore, Overlay, Store, StoreMut};
use crate::types::{Config, EventId, FeeTier, IdCounters, PoolState, PositionState};

/// Two tokens, a pool with spacing 60, ticks at -60 and 15,360, a position and a transfer.
fn sound() -> MemStore {
    let ops = [
        Op::ApproveToken { ledger: 1 },
        Op::ApproveToken { ledger: 2 },
        Op::CreatePool {
            a: 0,
            b: 1,
            tier: 1,
        },
        Op::SetTick {
            pool: 0,
            index: 4,
            info: Some(1),
        },
        Op::SetTick {
            pool: 0,
            index: 8,
            info: Some(2),
        },
        Op::OpenPosition {
            owner: 2,
            pool: 0,
            liquidity: 3,
        },
        Op::Credit {
            account: 1,
            token: 1,
            amount: 9,
        },
        Op::AddProtocolFees {
            token: 0,
            amount: 9,
        },
        Op::StartTransfer {
            owner: Some(3),
            token: 0,
            amount: 5,
            withdrawal: true,
        },
        Op::StartTransfer {
            owner: None,
            token: 1,
            amount: 5,
            withdrawal: true,
        },
    ];
    testing::build(&ops).0
}

fn pool() -> PoolState {
    sound().pool(PoolId(0)).unwrap()
}

#[test]
fn a_sound_state_has_no_violations() {
    assert_eq!(check(&sound()), Vec::new());
    assert_eq!(check(&MemStore::default()), Vec::new());
}

#[test]
fn ticks_and_bits_must_match() {
    let mut store = sound();
    store.write_tick(PoolId(0), 120, Some(tick_info(0)));
    store.write_tick(PoolId(0), 121, Some(tick_info(0)));
    store.write_tick(PoolId(5), 0, Some(tick_info(0)));
    store.write_word(PoolId(0), 2, U256::ONE << 7);
    store.write_word(PoolId(6), 0, U256::ONE);
    assert_eq!(
        check_bitmap(&store),
        vec![
            Violation::TickWithoutBit {
                pool: PoolId(0),
                tick: 120
            },
            Violation::TickNotAligned {
                pool: PoolId(0),
                tick: 121
            },
            Violation::TickWithoutPool {
                pool: PoolId(5),
                tick: 0
            },
            Violation::BitWithoutTick {
                pool: PoolId(0),
                word: 2,
                bit: 7,
            },
            Violation::StrayWord {
                pool: PoolId(6),
                word: 0
            },
            Violation::BitWithoutTick {
                pool: PoolId(6),
                word: 0,
                bit: 0,
            },
        ]
    );
}

#[test]
fn a_stored_zero_word_is_stray() {
    let mut words = sound().scan_words();
    words.push((PoolId(0), 2, U256::ZERO));
    let store = Tampered {
        inner: sound(),
        words: Some(words),
        ..Tampered::default()
    };
    assert_eq!(
        check(&store),
        vec![Violation::StrayWord {
            pool: PoolId(0),
            word: 2
        }]
    );
}

#[test]
fn indexes_must_match_their_rows() {
    let store = Tampered {
        inner: sound(),
        token_index: Some(vec![(ledger(1), TokenId(0)), (ledger(3), TokenId(1))]),
        pool_index: Some(Vec::new()),
        position_index: Some(vec![(account(0), PositionId(0))]),
        transfer_index: Some(vec![
            (account(3), TransferId(0)),
            (account(3), TransferId(1)),
        ]),
        ..Tampered::default()
    };
    assert_eq!(
        check_indexes(&store),
        vec![
            Violation::TokenIndex { ledger: ledger(2) },
            Violation::TokenIndex { ledger: ledger(3) },
            Violation::PoolIndex { key: pool().key() },
            Violation::PositionIndex {
                owner: account(2),
                position: PositionId(0),
            },
            Violation::PositionIndex {
                owner: account(0),
                position: PositionId(0),
            },
            Violation::TransferIndex {
                owner: account(3),
                transfer: TransferId(1),
            },
        ]
    );
}

#[test]
fn every_id_must_be_below_its_counter() {
    let mut store = sound();
    store.write_counters(IdCounters::default());
    assert_eq!(
        check_ids(&store),
        vec![
            Violation::IdNotAllocated {
                kind: IdKind::Token,
                id: 0
            },
            Violation::IdNotAllocated {
                kind: IdKind::Token,
                id: 1
            },
            Violation::IdNotAllocated {
                kind: IdKind::Pool,
                id: 0
            },
            Violation::IdNotAllocated {
                kind: IdKind::Position,
                id: 0,
            },
            Violation::IdNotAllocated {
                kind: IdKind::Transfer,
                id: 0,
            },
            Violation::IdNotAllocated {
                kind: IdKind::Transfer,
                id: 1,
            },
        ]
    );
}

#[test]
fn every_token_id_a_row_names_must_be_allocated() {
    // `sound` hands out tokens 0 and 1.
    let mut store = sound();
    store.write_balance(account(0), TokenId(7), 5);
    store.write_balance(account(1), TokenId(7), 6);
    store.write_protocol_fees(TokenId(8), 1);
    store.write_pool(
        PoolId(0),
        PoolState {
            token1: TokenId(9),
            ..pool()
        },
    );
    let record = TransferRecord::deposit(
        TransferId(0),
        TokenId(10),
        account(0),
        1,
        RecordStart {
            purpose: Purpose::Deposit,
            event: crate::types::EventId(0),
            now: NOW,
        },
    )
    .unwrap();
    store.write_transfer(TransferId(0), Some(record));
    // Each id once, however many rows name it.
    let unallocated = [7, 8, 9, 10].map(|id| Violation::IdNotAllocated {
        kind: IdKind::Token,
        id,
    });
    assert_eq!(check_ids(&store), unallocated);
    assert_eq!(check(&store), unallocated);
}

#[test]
fn rows_must_point_where_they_should() {
    let mut store = sound();
    let record = TransferRecord::deposit(
        TransferId(6),
        TokenId(0),
        account(0),
        1,
        RecordStart {
            purpose: Purpose::Deposit,
            event: crate::types::EventId(0),
            now: NOW,
        },
    )
    .unwrap();
    store.write_transfer(TransferId(1), Some(record));
    let orphan = PositionState {
        pool: PoolId(8),
        ..store.position(PositionId(0)).unwrap()
    };
    store.write_position(PositionId(0), Some(orphan));
    let tampered = Tampered {
        balances: Some(vec![(account(0), TokenId(0), 0)]),
        protocol_fees: Some(vec![(TokenId(1), 0)]),
        inner: store,
        ..Tampered::default()
    };
    assert_eq!(
        check_rows(&tampered),
        vec![
            Violation::TransferIdMismatch {
                key: TransferId(1),
                record: TransferId(6),
            },
            Violation::PositionWithoutPool {
                position: PositionId(0),
                pool: PoolId(8),
            },
            Violation::ZeroBalance {
                account: account(0),
                token: TokenId(0),
            },
            Violation::ZeroProtocolFees { token: TokenId(1) },
        ]
    );
    // The store moved the owner index with the record, so the full check finds the same.
    assert_eq!(check(&tampered), check_rows(&tampered));
}

/// Every scan with a row repeated or two rows swapped, as a store with that bug returns it.
#[test]
fn every_scan_must_be_in_strict_key_order() {
    let store = testing::two_of_each();
    assert_eq!(check(&store), Vec::new());
    for scan in Scan::ALL {
        for how in [Spoil::Repeat, Spoil::Swap] {
            let spoiled = testing::spoiled(&store, scan, how);
            let order = vec![Violation::ScanOrder { scan }];
            assert_eq!(check_scan_order(&spoiled), order, "{scan:?} {how:?}");
            assert!(check(&spoiled).contains(&order[0]), "{scan:?} {how:?}");
        }
    }
}

#[test]
fn a_token_row_can_be_checked_alone() {
    let mut store = MemStore::default();
    store.write_token(TokenId(0), token_info(ledger(4)));
    assert_eq!(
        check(&store),
        vec![Violation::IdNotAllocated {
            kind: IdKind::Token,
            id: 0
        }]
    );
}

proptest! {
    #[test]
    fn committed_operations_keep_every_invariant(ops in testing::ops(40)) {
        let mut store = MemStore::default();
        for op in &ops {
            testing::commit(&mut store, op);
            prop_assert_eq!(check(&store), Vec::new());
        }
    }
}

/// A pool the engine built: spacing 60 at price 1, a position around the price and one
/// above it, and a swap that crossed both of their lower ticks and grew the fees.
fn engine_pool() -> (MemStore, PoolId, [PositionId; 2]) {
    let mut store = MemStore::default();
    let mut ov = Overlay::new(&store);
    let config = Config {
        fee_tiers: vec![FeeTier {
            fee: testing::fee(3_000),
            tick_spacing: testing::spacing(60),
        }],
        ..Config::default()
    };
    ov.set_config(config);
    for index in 1..=2 {
        let id = ov.alloc_token_id().unwrap();
        ov.set_token(id, token_info(ledger(index)));
    }
    let commit = Commit {
        now: NOW,
        event: EventId(0),
    };
    let args = CreatePoolArgs {
        token0: ledger(1),
        token1: ledger(2),
        fee: 3_000,
        sqrt_price_x96: U256::from(1u8) << 96,
    };
    let pool = ops::create_pool(&mut ov, &args, commit).unwrap().pool;
    let owner = account(1);
    let (around, _) = engine::open_position(&mut ov, owner, pool, -120, 120, 1_000_000).unwrap();
    let (above, _) = engine::open_position(&mut ov, owner, pool, 60, 600, 1_000_000).unwrap();
    let mut budget = StepBudget::new(100);
    let amount = SwapAmount::ExactIn(10_000);
    engine::swap(&mut ov, pool, false, amount, None, 0, &mut budget).unwrap();
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    (store, pool, [around, above])
}

fn pool_violations_after(
    change: impl FnOnce(&mut MemStore, PoolId, [PositionId; 2]),
) -> Vec<Violation> {
    let (mut store, pool, positions) = engine_pool();
    change(&mut store, pool, positions);
    check_pools(&store)
}

#[test]
fn an_engine_built_pool_keeps_every_pool_invariant() {
    let (store, pool, _) = engine_pool();
    assert!(store.pool(pool).unwrap().tick > 120);
    assert_eq!(check(&store), Vec::new());
    assert_eq!(check_pools(&store), Vec::new());
}

/// A position row without liquidity is reported, and only that: it adds to no tick and is
/// worth nothing.
#[test]
fn a_position_must_hold_liquidity() {
    let empty = PositionId(9);
    let found = pool_violations_after(|store, _, [around, _]| {
        let mut row = store.position(around).unwrap();
        row.liquidity = 0;
        row.tokens_owed0 = 0;
        row.tokens_owed1 = 0;
        store.write_position(empty, Some(row));
    });
    assert_eq!(
        found,
        vec![Violation::PositionWithoutLiquidity { position: empty }]
    );
}

/// A position of a pool that is not stored is reported by both checks, and only that: it
/// cannot be valued without its pool.
#[test]
fn a_position_must_have_its_pool() {
    let (mut store, _, [around, _]) = engine_pool();
    let mut row = store.position(around).unwrap();
    row.pool = PoolId(7);
    store.write_position(PositionId(9), Some(row));
    let missing = Violation::PositionWithoutPool {
        position: PositionId(9),
        pool: PoolId(7),
    };
    assert_eq!(check_pools(&store), vec![missing]);
    assert!(check(&store).contains(&missing));
}

#[test]
fn a_position_range_must_be_valid_for_its_pool() {
    let bad = PositionId(9);
    let found = pool_violations_after(|store, _, [around, _]| {
        let mut row = store.position(around).unwrap();
        row.tick_lower = -61;
        store.write_position(bad, Some(row));
    });
    assert_eq!(found, vec![Violation::PositionRange { position: bad }]);
}

/// A price the math cannot use leaves every position of the pool without a value.
#[test]
fn a_position_value_must_be_computable() {
    let (store, pool, [around, above]) = engine_pool();
    let mut broken = store;
    let mut state = broken.pool(pool).unwrap();
    state.sqrt_price_x96 = U256::from(1u8) << 160;
    broken.write_pool(pool, state);
    assert_eq!(
        check_pools(&broken),
        vec![
            Violation::PositionValue { position: around },
            Violation::PositionValue { position: above },
        ]
    );
}

/// Tick rows hold exactly the sums of their positions, and none exists without one.
#[test]
fn tick_liquidity_must_be_the_sum_of_its_positions() {
    let found = pool_violations_after(|store, pool, _| {
        let mut lower = store.tick(pool, -120).unwrap();
        lower.liquidity_gross += 1;
        store.write_tick(pool, -120, Some(lower));
        let mut upper = store.tick(pool, 600).unwrap();
        upper.liquidity_net -= 1;
        store.write_tick(pool, 600, Some(upper));
        store.write_tick(pool, 1_200, Some(lower));
    });
    let tick = |tick| Violation::TickLiquidity {
        pool: PoolId(0),
        tick,
    };
    assert_eq!(found, vec![tick(-120), tick(600), tick(1_200)]);
}

#[test]
fn active_liquidity_must_be_the_sum_over_the_current_tick() {
    let (store, pool, _) = engine_pool();
    let expected = store.pool(pool).unwrap().liquidity;
    let found = pool_violations_after(|store, pool, _| {
        let mut state = store.pool(pool).unwrap();
        state.liquidity += 5;
        store.write_pool(pool, state);
    });
    let violation = Violation::ActiveLiquidity {
        pool,
        stored: expected + 5,
        expected,
    };
    assert_eq!(found, vec![violation]);
}

/// Each reserve must cover what every position of the pool would get if removed now.
#[test]
fn reserves_must_cover_every_position() {
    let (store, pool, _) = engine_pool();
    let held = store.pool(pool).unwrap();
    let found = pool_violations_after(|store, pool, _| {
        let mut state = store.pool(pool).unwrap();
        state.reserve1 = 0;
        store.write_pool(pool, state);
    });
    let [Violation::PoolCollateral {
        pool: short,
        token,
        reserve: 0,
        owed,
    }] = found[..]
    else {
        panic!("one collateral violation, not {found:?}");
    };
    assert_eq!((short, token), (pool, held.token1));
    assert!(owed > U256::ZERO && owed <= U256::from(held.reserve1));
}
