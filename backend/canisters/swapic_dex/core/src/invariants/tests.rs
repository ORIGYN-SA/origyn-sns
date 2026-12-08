use proptest::prelude::*;

use super::*;
use crate::journal::{Purpose, RecordStart, TransferRecord};
use crate::store::testing::{
    self, account, ledger, tick_info, token_info, Op, Spoil, Tampered, NOW,
};
use crate::store::{MemStore, Store, StoreMut};
use crate::types::{IdCounters, PoolState, PositionState};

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
            push: true,
        },
        Op::StartTransfer {
            owner: None,
            token: 1,
            amount: 5,
            push: true,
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
