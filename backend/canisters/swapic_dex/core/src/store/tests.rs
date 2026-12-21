use std::cell::RefCell;
use std::collections::BTreeMap;

use alloy_primitives::U256;
use proptest::prelude::*;

use super::testing::{
    self, account, fee, ledger, spacing, tick_info, token_info, view, Tampered, NOW,
};
use super::*;
use crate::events::DecodeError;
use crate::invariants::{self, Scan, Violation};
use crate::journal::{Owner, Purpose, RecordStart, WithdrawalAmounts};
use crate::replay::diff;
use crate::types::{EventId, IdKind, PauseSwitch};

fn pool_state(token0: u32, token1: u32, tick_spacing: i32) -> PoolState {
    PoolState {
        token0: TokenId(token0),
        token1: TokenId(token1),
        fee: fee(3_000),
        tick_spacing: spacing(tick_spacing),
        sqrt_price_x96: U256::ONE << 96,
        tick: 0,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event: EventId(1),
    }
}

fn position(owner: Account, pool: PoolId) -> PositionState {
    PositionState {
        owner,
        pool,
        tick_lower: -60,
        tick_upper: 60,
        liquidity: 5,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    }
}

fn start(purpose: Purpose) -> RecordStart {
    RecordStart {
        purpose,
        event: EventId(0),
        now: NOW,
    }
}

fn deposit_record(id: u64, from: Account) -> TransferRecord {
    TransferRecord::deposit(
        TransferId(id),
        TokenId(0),
        from,
        50,
        start(Purpose::Deposit),
    )
    .unwrap()
}

fn withdrawal_record(id: u64, owner: Owner) -> TransferRecord {
    let amounts = WithdrawalAmounts { amount: 49, fee: 1 };
    TransferRecord::withdrawal(
        TransferId(id),
        TokenId(1),
        account(3),
        owner,
        amounts,
        start(Purpose::Withdraw),
    )
    .unwrap()
}

/// Two tokens, one pool with spacing 60 and a tick at -60, a position, a balance, protocol
/// fees and a transfer.
fn base() -> MemStore {
    let mut store = MemStore::default();
    let changes = Changes {
        counters: Some(IdCounters {
            next_token_id: TokenId(2),
            next_pool_id: PoolId(1),
            next_position_id: PositionId(1),
            next_transfer_id: TransferId(1),
        }),
        tokens: vec![
            (TokenId(0), token_info(ledger(1))),
            (TokenId(1), token_info(ledger(2))),
        ],
        pools: vec![(PoolId(0), pool_state(0, 1, 60))],
        ticks: vec![(PoolId(0), -60, Some(tick_info(1)))],
        positions: vec![(PositionId(0), Some(position(account(0), PoolId(0))))],
        balances: vec![(account(0), TokenId(0), 100)],
        protocol_fees: vec![(TokenId(0), 9)],
        transfers: vec![(TransferId(0), Some(deposit_record(0, account(0))))],
        ..Changes::default()
    };
    apply(&mut store, &changes).unwrap();
    store
}

fn bit(index: usize) -> U256 {
    U256::ONE << index
}

#[test]
fn mem_store_passes_the_store_suite() {
    suite::run(MemStore::default).unwrap();
}

#[test]
fn the_suite_passes_a_store_that_only_wraps_another() {
    assert_eq!(suite::run(Tampered::default), Ok(()));
}

fn failure(check: &'static str) -> Result<(), suite::SuiteFailure> {
    Err(suite::SuiteFailure { check })
}

fn longest() -> Principal {
    Principal::from_slice(&[0xFF; 29])
}

#[test]
fn the_suite_names_the_check_a_store_with_a_wrong_scan_order_fails() {
    let reversed = || Tampered {
        reverse_scans: true,
        ..Tampered::default()
    };
    assert_eq!(suite::run(reversed), failure("token scan in id order"));
    assert_eq!(
        suite::pools_keep_the_key_index(&mut reversed()),
        failure("pool scan in id order")
    );
    assert_eq!(
        suite::ticks_at_the_edges(&mut reversed()),
        failure("tick scan in pool then tick order")
    );
    assert_eq!(
        suite::zero_words_are_absent(&mut reversed()),
        failure("word scan in word order")
    );
    assert_eq!(
        suite::positions_keep_the_owner_index(&mut reversed()),
        failure("position index in owner then number order")
    );
    assert_eq!(
        suite::zero_balances_are_deleted(&mut reversed()),
        failure("balance scan in account then token order")
    );
    assert_eq!(
        suite::zero_protocol_fees_are_deleted(&mut reversed()),
        failure("protocol fee scan in token order")
    );
    assert_eq!(
        suite::transfers_keep_the_owner_index(&mut reversed()),
        failure("transfer index holds only account-owned records")
    );
}

#[test]
fn the_suite_names_the_check_a_store_with_a_wrong_index_fails() {
    let mut forgetful = Tampered {
        forget_ledger: Some(longest()),
        ..Tampered::default()
    };
    assert_eq!(
        suite::tokens_keep_the_ledger_index(&mut forgetful),
        failure("token index of a 29-byte principal")
    );
    // Indexes that keep their entries after the rows are deleted.
    let first = Account::new(Principal::management_canister(), None);
    let last = Account::new(longest(), Some([0xFF; 32]));
    let mut stale = Tampered {
        position_index: Some(vec![
            (first, PositionId(0)),
            (first, PositionId(1)),
            (last, PositionId(u64::MAX)),
        ]),
        ..Tampered::default()
    };
    assert_eq!(
        suite::positions_keep_the_owner_index(&mut stale),
        failure("position index after a delete")
    );
    let mut stale = Tampered {
        transfer_index: Some(vec![(last, TransferId(1)), (last, TransferId(u64::MAX))]),
        ..Tampered::default()
    };
    assert_eq!(
        suite::transfers_keep_the_owner_index(&mut stale),
        failure("transfer index after deletes")
    );
}

#[test]
fn overlay_reads_see_earlier_writes() {
    let base = base();
    let mut ov = Overlay::new(&base);
    let mut config = Config::default();
    config.paused.set(PauseSwitch::Swaps, true);
    ov.set_config(config.clone());
    let token = TokenInfo {
        paused: true,
        ..token_info(ledger(1))
    };
    ov.set_token(TokenId(0), token.clone());
    let moved = PoolState {
        tick: -100,
        ..pool_state(0, 1, 60)
    };
    ov.set_pool(PoolId(0), moved);
    ov.set_tick(PoolId(0), -60, None);
    ov.set_tick(PoolId(0), 120, Some(tick_info(2)));
    ov.set_position(PositionId(0), None);
    ov.add_balance(&account(0), TokenId(0), 5).unwrap();
    ov.sub_protocol_fees(TokenId(0), 9).unwrap();
    ov.set_transfer(TransferId(0), None);
    assert_eq!(ov.config(), config);
    assert_eq!(ov.token(TokenId(0)), Some(token));
    assert_eq!(ov.token(TokenId(1)), base.token(TokenId(1)));
    assert_eq!(ov.pool(PoolId(0)), Some(moved));
    assert_eq!(ov.tick(PoolId(0), -60), None);
    assert_eq!(ov.tick(PoolId(0), 120), Some(tick_info(2)));
    assert_eq!(ov.position(PositionId(0)), None);
    assert_eq!(ov.balance(&account(0), TokenId(0)), 105);
    assert_eq!(ov.balance(&account(1), TokenId(0)), 0);
    assert_eq!(ov.protocol_fees(TokenId(0)), 0);
    assert_eq!(ov.transfer(TransferId(0)), None);
    // The base store has not changed.
    assert_eq!(base.balance(&account(0), TokenId(0)), 100);
    assert!(base.tick(PoolId(0), -60).is_some());
}

#[test]
fn into_changes_holds_only_rows_that_differ() {
    let base = base();
    let mut ov = Overlay::new(&base);
    ov.set_config(base.config());
    ov.set_token(TokenId(0), base.token(TokenId(0)).unwrap());
    ov.set_pool(PoolId(0), base.pool(PoolId(0)).unwrap());
    ov.set_tick(PoolId(0), -60, base.tick(PoolId(0), -60));
    ov.set_tick(PoolId(0), 60, None);
    ov.set_position(PositionId(0), base.position(PositionId(0)));
    ov.set_position(PositionId(7), None);
    ov.add_balance(&account(0), TokenId(0), 30).unwrap();
    ov.sub_balance(&account(0), TokenId(0), 30).unwrap();
    ov.add_balance(&account(1), TokenId(0), 0).unwrap();
    ov.add_protocol_fees(TokenId(0), 0).unwrap();
    ov.set_transfer(TransferId(0), base.transfer(TransferId(0)));
    ov.set_transfer(TransferId(9), None);
    assert_eq!(ov.into_changes(), Changes::default());
}

#[test]
fn into_changes_lists_each_changed_row_once_with_its_value_after() {
    let base = base();
    let mut ov = Overlay::new(&base);
    ov.add_balance(&account(0), TokenId(0), 1).unwrap();
    ov.add_balance(&account(0), TokenId(0), 2).unwrap();
    ov.sub_balance(&account(0), TokenId(0), 103).unwrap();
    ov.add_balance(&account(2), TokenId(1), 7).unwrap();
    ov.set_tick(PoolId(0), 60, Some(tick_info(1)));
    ov.set_tick(PoolId(0), 60, Some(tick_info(3)));
    let id = ov.alloc_transfer_id().unwrap();
    ov.set_transfer(id, Some(withdrawal_record(id.0, Owner::Protocol)));
    let changes = ov.into_changes();
    assert_eq!(
        changes.balances,
        vec![(account(0), TokenId(0), 0), (account(2), TokenId(1), 7)]
    );
    assert_eq!(changes.ticks, vec![(PoolId(0), 60, Some(tick_info(3)))]);
    assert_eq!(
        changes.transfers,
        vec![(TransferId(1), Some(withdrawal_record(1, Owner::Protocol)))]
    );
    assert_eq!(changes.counters.unwrap().next_transfer_id, TransferId(2));
    assert_eq!(changes.config, None);
}

#[test]
fn balance_and_fee_errors_write_nothing() {
    let base = base();
    let mut ov = Overlay::new(&base);
    assert_eq!(
        ov.sub_balance(&account(0), TokenId(0), 101),
        Err(OverlayError::InsufficientBalance {
            account: account(0),
            token: TokenId(0),
            balance: 100,
            required: 101,
        })
    );
    ov.add_balance(&account(1), TokenId(0), u128::MAX).unwrap();
    assert_eq!(
        ov.add_balance(&account(1), TokenId(0), 1),
        Err(OverlayError::BalanceOverflow {
            account: account(1),
            token: TokenId(0),
        })
    );
    assert_eq!(
        ov.sub_protocol_fees(TokenId(0), 10),
        Err(OverlayError::InsufficientProtocolFees {
            token: TokenId(0),
            fees: 9,
            required: 10,
        })
    );
    ov.add_protocol_fees(TokenId(1), u128::MAX).unwrap();
    assert_eq!(
        ov.add_protocol_fees(TokenId(1), 1),
        Err(OverlayError::ProtocolFeesOverflow { token: TokenId(1) })
    );
    assert_eq!(ov.balance(&account(0), TokenId(0)), 100);
    assert_eq!(ov.balance(&account(1), TokenId(0)), u128::MAX);
    assert_eq!(ov.protocol_fees(TokenId(0)), 9);
    assert_eq!(ov.protocol_fees(TokenId(1)), u128::MAX);
}

#[test]
fn ids_are_handed_out_in_order() {
    let base = base();
    let mut ov = Overlay::new(&base);
    assert_eq!(ov.alloc_token_id(), Ok(TokenId(2)));
    assert_eq!(ov.alloc_token_id(), Ok(TokenId(3)));
    assert_eq!(ov.alloc_pool_id(), Ok(PoolId(1)));
    assert_eq!(ov.alloc_position_id(), Ok(PositionId(1)));
    assert_eq!(ov.alloc_transfer_id(), Ok(TransferId(1)));
    assert_eq!(
        ov.into_changes().counters,
        Some(IdCounters {
            next_token_id: TokenId(4),
            next_pool_id: PoolId(2),
            next_position_id: PositionId(2),
            next_transfer_id: TransferId(2),
        })
    );
}

#[test]
fn id_overflow_is_an_error() {
    let mut store = MemStore::default();
    let last = IdCounters {
        next_token_id: TokenId(u32::MAX),
        next_pool_id: PoolId(u32::MAX),
        next_position_id: PositionId(u64::MAX),
        next_transfer_id: TransferId(u64::MAX),
    };
    store.write_counters(last);
    let mut ov = Overlay::new(&store);
    assert_eq!(
        ov.alloc_token_id(),
        Err(OverlayError::IdsExhausted(IdKind::Token))
    );
    assert_eq!(
        ov.alloc_pool_id(),
        Err(OverlayError::IdsExhausted(IdKind::Pool))
    );
    assert_eq!(
        ov.alloc_position_id(),
        Err(OverlayError::IdsExhausted(IdKind::Position))
    );
    assert_eq!(
        ov.alloc_transfer_id(),
        Err(OverlayError::IdsExhausted(IdKind::Transfer))
    );
    assert_eq!(ov.into_changes(), Changes::default());
}

#[test]
fn overlay_lookups_follow_rewritten_rows() {
    let base = base();
    let mut ov = Overlay::new(&base);
    assert_eq!(ov.token_by_ledger(&ledger(1)), Some(TokenId(0)));
    ov.set_token(TokenId(0), token_info(ledger(3)));
    assert_eq!(ov.token_by_ledger(&ledger(1)), None);
    assert_eq!(ov.token_by_ledger(&ledger(3)), Some(TokenId(0)));
    assert_eq!(ov.token_by_ledger(&ledger(2)), Some(TokenId(1)));
    let key = base.pool(PoolId(0)).unwrap().key();
    assert_eq!(ov.pool_by_key(&key), Some(PoolId(0)));
    ov.set_pool(PoolId(0), pool_state(1, 0, 60));
    assert_eq!(ov.pool_by_key(&key), None);
    assert_eq!(ov.pool_by_key(&pool_state(1, 0, 60).key()), Some(PoolId(0)));
    ov.set_pool(PoolId(5), pool_state(0, 1, 1));
    assert_eq!(ov.pool_by_key(&key), Some(PoolId(5)));
}

#[test]
fn overlay_bitmap_flips_only_ticks_that_appear_or_disappear() {
    let base = base();
    assert_eq!(base.bitmap_word(PoolId(0), -1), bit(255));
    let mut ov = Overlay::new(&base);
    ov.set_tick(PoolId(0), -60, None);
    ov.set_tick(PoolId(0), 60 * 256, Some(tick_info(1)));
    ov.set_tick(PoolId(0), 60 * 257, None);
    assert_eq!(ov.bitmap_word(PoolId(0), -1), U256::ZERO);
    assert_eq!(ov.bitmap_word(PoolId(0), 1), bit(0));
    assert_eq!(ov.bitmap_word(PoolId(0), 0), U256::ZERO);
    // A rewritten tick that exists on both sides keeps its bit.
    ov.set_tick(PoolId(0), -60, Some(tick_info(4)));
    assert_eq!(ov.bitmap_word(PoolId(0), -1), bit(255));
    // A pool unknown to both reads the base word.
    assert_eq!(ov.bitmap_word(PoolId(9), 0), U256::ZERO);
}

#[test]
fn overlay_bitmap_of_a_new_pool() {
    let base = base();
    let mut ov = Overlay::new(&base);
    let id = ov.alloc_pool_id().unwrap();
    ov.set_pool(id, pool_state(1, 0, 1));
    ov.set_tick(id, -1, Some(tick_info(0)));
    ov.set_tick(id, i32::from(i16::MIN) * 256, Some(tick_info(0)));
    assert_eq!(ov.bitmap_word(id, -1), bit(255));
    assert_eq!(ov.bitmap_word(id, i16::MIN), bit(0));
    let changes = ov.into_changes();
    let mut store = base.clone();
    apply(&mut store, &changes).unwrap();
    assert_eq!(store.bitmap_word(id, -1), bit(255));
    assert_eq!(store.bitmap_word(id, i16::MIN), bit(0));
}

/// A credit reads the balance it changes in the same synchronous step, so two credits to
/// one account, in one operation or in two, always add up.
#[test]
fn finding_c7_relative_credit() {
    let mut store = base();
    let mut ov = Overlay::new(&store);
    ov.add_balance(&account(0), TokenId(0), 5).unwrap();
    ov.sub_balance(&account(0), TokenId(0), 30).unwrap();
    ov.add_balance(&account(0), TokenId(0), 7).unwrap();
    let first = ov.into_changes();
    assert_eq!(first.balances, vec![(account(0), TokenId(0), 82)]);
    apply(&mut store, &first).unwrap();
    // A deposit settling after a swap paid the same account: the credit starts from the
    // balance as it is now, not as it was when the deposit began.
    let mut swap = Overlay::new(&store);
    swap.add_balance(&account(0), TokenId(0), 18).unwrap();
    let swap = swap.into_changes();
    apply(&mut store, &swap).unwrap();
    let mut deposit = Overlay::new(&store);
    deposit.add_balance(&account(0), TokenId(0), 1_000).unwrap();
    let deposit = deposit.into_changes();
    apply(&mut store, &deposit).unwrap();
    assert_eq!(store.balance(&account(0), TokenId(0)), 1_100);
}

fn refused(store: &mut MemStore, changes: Changes) -> ApplyError {
    let before = store.clone();
    let error = apply(store, &changes).unwrap_err();
    assert_eq!(*store, before, "a refused apply wrote rows");
    error
}

#[test]
fn apply_refuses_counters_that_go_back() {
    let mut store = base();
    let counters = store.counters();
    let cases = [
        (
            IdKind::Token,
            IdCounters {
                next_token_id: TokenId(1),
                ..counters
            },
        ),
        (
            IdKind::Pool,
            IdCounters {
                next_pool_id: PoolId(0),
                ..counters
            },
        ),
        (
            IdKind::Position,
            IdCounters {
                next_position_id: PositionId(0),
                ..counters
            },
        ),
        (
            IdKind::Transfer,
            IdCounters {
                next_transfer_id: TransferId(0),
                ..counters
            },
        ),
    ];
    for (kind, counters) in cases {
        let changes = Changes {
            counters: Some(counters),
            ..Changes::default()
        };
        assert_eq!(
            refused(&mut store, changes),
            ApplyError::CounterDecreased(kind)
        );
    }
}

#[test]
fn apply_refuses_ids_never_allocated() {
    let mut store = base();
    let token = Changes {
        tokens: vec![(TokenId(2), token_info(ledger(4)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, token),
        ApplyError::IdNotAllocated {
            kind: IdKind::Token,
            id: 2
        }
    );
    let pool = Changes {
        pools: vec![(PoolId(1), pool_state(1, 0, 60))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, pool),
        ApplyError::IdNotAllocated {
            kind: IdKind::Pool,
            id: 1
        }
    );
    let position = Changes {
        positions: vec![(PositionId(1), Some(position(account(0), PoolId(0))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, position),
        ApplyError::IdNotAllocated {
            kind: IdKind::Position,
            id: 1,
        }
    );
    let transfer = Changes {
        transfers: vec![(TransferId(1), Some(deposit_record(1, account(0))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, transfer),
        ApplyError::IdNotAllocated {
            kind: IdKind::Transfer,
            id: 1,
        }
    );
}

#[test]
fn apply_refuses_a_token_that_changes_or_takes_a_ledger() {
    let mut store = base();
    let changed = Changes {
        tokens: vec![(TokenId(0), token_info(ledger(4)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, changed),
        ApplyError::TokenLedgerChanged(TokenId(0))
    );
    let counters = Some(IdCounters {
        next_token_id: TokenId(4),
        ..store.counters()
    });
    let taken = Changes {
        counters,
        tokens: vec![(TokenId(2), token_info(ledger(1)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, taken),
        ApplyError::LedgerTaken(ledger(1))
    );
    let twice = Changes {
        counters,
        tokens: vec![
            (TokenId(2), token_info(ledger(4))),
            (TokenId(3), token_info(ledger(4))),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, twice),
        ApplyError::LedgerTaken(ledger(4))
    );
    let rewritten_in_batch = Changes {
        counters,
        tokens: vec![
            (TokenId(2), token_info(ledger(4))),
            (TokenId(2), token_info(ledger(5))),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, rewritten_in_batch),
        ApplyError::TokenLedgerChanged(TokenId(2))
    );
    let same_twice = Changes {
        counters,
        tokens: vec![
            (TokenId(2), token_info(ledger(4))),
            (TokenId(2), token_info(ledger(4))),
        ],
        ..Changes::default()
    };
    apply(&mut store, &same_twice).unwrap();
    assert_eq!(store.token_by_ledger(&ledger(4)), Some(TokenId(2)));
}

#[test]
fn apply_refuses_a_pool_that_changes_or_takes_a_key() {
    let mut store = base();
    let other_key = Changes {
        pools: vec![(PoolId(0), pool_state(1, 0, 60))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, other_key),
        ApplyError::PoolKeyChanged(PoolId(0))
    );
    let other_spacing = Changes {
        pools: vec![(PoolId(0), pool_state(0, 1, 10))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, other_spacing),
        ApplyError::PoolKeyChanged(PoolId(0))
    );
    let counters = Some(IdCounters {
        next_pool_id: PoolId(3),
        ..store.counters()
    });
    let taken = Changes {
        counters,
        pools: vec![(PoolId(1), pool_state(0, 1, 1))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, taken),
        ApplyError::PoolKeyTaken(pool_state(0, 1, 1).key())
    );
    let twice = Changes {
        counters,
        pools: vec![
            (PoolId(1), pool_state(1, 0, 1)),
            (PoolId(2), pool_state(1, 0, 60)),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, twice),
        ApplyError::PoolKeyTaken(pool_state(1, 0, 1).key())
    );
    let moved_in_batch = Changes {
        counters,
        pools: vec![
            (PoolId(1), pool_state(1, 0, 1)),
            (PoolId(1), pool_state(1, 0, 60)),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, moved_in_batch),
        ApplyError::PoolKeyChanged(PoolId(1))
    );
}

#[test]
fn apply_refuses_ticks_that_no_pool_can_hold() {
    let mut store = base();
    let without_pool = Changes {
        ticks: vec![(PoolId(1), 0, Some(tick_info(0)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, without_pool),
        ApplyError::TickWithoutPool {
            pool: PoolId(1),
            tick: 0
        }
    );
    let unaligned = Changes {
        ticks: vec![(PoolId(0), 61, Some(tick_info(0)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, unaligned),
        ApplyError::TickNotAligned {
            pool: PoolId(0),
            tick: 61
        }
    );
    let deleted_unaligned = Changes {
        ticks: vec![(PoolId(0), -1, None)],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, deleted_unaligned),
        ApplyError::TickNotAligned {
            pool: PoolId(0),
            tick: -1
        }
    );
    // With spacing 1, the word of i32::MIN does not fit an i16.
    let mut wide = base();
    let counters = Some(IdCounters {
        next_pool_id: PoolId(2),
        ..wide.counters()
    });
    let far = Changes {
        counters,
        pools: vec![(PoolId(1), pool_state(1, 0, 1))],
        ticks: vec![(PoolId(1), i32::MIN, Some(tick_info(0)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut wide, far),
        ApplyError::TickOutOfRange {
            pool: PoolId(1),
            tick: i32::MIN
        }
    );
}

#[test]
fn apply_refuses_a_store_whose_bitmap_disagrees_with_its_ticks() {
    let mut store = base();
    store.write_word(PoolId(0), -1, U256::ZERO);
    let delete = Changes {
        ticks: vec![(PoolId(0), -60, None)],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, delete),
        ApplyError::BitmapMismatch {
            pool: PoolId(0),
            tick: -60
        }
    );
    store.write_word(PoolId(0), 0, bit(1));
    let create = Changes {
        ticks: vec![(PoolId(0), 60, Some(tick_info(0)))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, create),
        ApplyError::BitmapMismatch {
            pool: PoolId(0),
            tick: 60
        }
    );
}

#[test]
fn apply_refuses_a_position_that_changes_identity() {
    let mut store = base();
    let cases = [
        position(account(1), PoolId(0)),
        position(account(0), PoolId(1)),
        PositionState {
            tick_lower: -120,
            ..position(account(0), PoolId(0))
        },
        PositionState {
            tick_upper: 120,
            ..position(account(0), PoolId(0))
        },
    ];
    for case in cases {
        let changes = Changes {
            positions: vec![(PositionId(0), Some(case))],
            ..Changes::default()
        };
        assert_eq!(
            refused(&mut store, changes),
            ApplyError::PositionChanged(PositionId(0))
        );
    }
    // A deleted number is never reused, even in the same batch.
    let reused = Changes {
        positions: vec![
            (PositionId(0), None),
            (PositionId(0), Some(position(account(2), PoolId(0)))),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, reused),
        ApplyError::PositionChanged(PositionId(0))
    );
    let counters = Some(IdCounters {
        next_position_id: PositionId(2),
        ..store.counters()
    });
    let batch = Changes {
        counters,
        positions: vec![
            (PositionId(1), Some(position(account(2), PoolId(0)))),
            (PositionId(1), Some(position(account(3), PoolId(0)))),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, batch),
        ApplyError::PositionChanged(PositionId(1))
    );
    let liquidity_only = Changes {
        positions: vec![(
            PositionId(0),
            Some(PositionState {
                liquidity: 1,
                ..position(account(0), PoolId(0))
            }),
        )],
        ..Changes::default()
    };
    apply(&mut store, &liquidity_only).unwrap();
}

#[test]
fn apply_refuses_a_transfer_under_another_id_or_owner() {
    let mut store = base();
    let wrong_key = Changes {
        transfers: vec![(TransferId(0), Some(deposit_record(5, account(0))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, wrong_key),
        ApplyError::TransferIdMismatch {
            key: TransferId(0),
            record: TransferId(5),
        }
    );
    let other_owner = Changes {
        transfers: vec![(TransferId(0), Some(deposit_record(0, account(1))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, other_owner),
        ApplyError::TransferOwnerChanged(TransferId(0))
    );
    let counters = Some(IdCounters {
        next_transfer_id: TransferId(2),
        ..store.counters()
    });
    let batch = Changes {
        counters,
        transfers: vec![
            (TransferId(1), Some(withdrawal_record(1, Owner::Protocol))),
            (
                TransferId(1),
                Some(withdrawal_record(1, Owner::Account(account(0)))),
            ),
        ],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, batch),
        ApplyError::TransferOwnerChanged(TransferId(1))
    );
    let deleted = Changes {
        transfers: vec![(TransferId(0), None), (TransferId(8), None)],
        ..Changes::default()
    };
    apply(&mut store, &deleted).unwrap();
    assert_eq!(store.transfer(TransferId(0)), None);
}

/// A deleted row leaves nothing to compare a new row with, so the number of a closed
/// position or a settled transfer is never written again: not with another owner, pool or
/// range, and not even with the same ones.
#[test]
fn apply_refuses_a_closed_position_or_settled_transfer_coming_back() {
    let mut store = base();
    let close = Changes {
        positions: vec![(PositionId(0), None)],
        transfers: vec![(TransferId(0), None)],
        ..Changes::default()
    };
    apply(&mut store, &close).unwrap();
    let reused_position = ApplyError::IdReused {
        kind: IdKind::Position,
        id: 0,
    };
    let reused_transfer = ApplyError::IdReused {
        kind: IdKind::Transfer,
        id: 0,
    };
    let positions = [
        position(account(0), PoolId(0)),
        position(account(1), PoolId(0)),
        PositionState {
            tick_upper: 120,
            ..position(account(0), PoolId(0))
        },
    ];
    for position in positions {
        let reopened = Changes {
            positions: vec![(PositionId(0), Some(position))],
            ..Changes::default()
        };
        assert_eq!(refused(&mut store, reopened), reused_position);
    }
    let records = [
        deposit_record(0, account(0)),
        deposit_record(0, account(1)),
        withdrawal_record(0, Owner::Protocol),
    ];
    for record in records {
        let reopened = Changes {
            transfers: vec![(TransferId(0), Some(record))],
            ..Changes::default()
        };
        assert_eq!(refused(&mut store, reopened), reused_transfer);
    }
    // Moving the counters on does not make an old number new.
    let counters = Some(IdCounters {
        next_position_id: PositionId(2),
        next_transfer_id: TransferId(2),
        ..store.counters()
    });
    let moved = Changes {
        counters,
        positions: vec![(PositionId(0), Some(position(account(1), PoolId(0))))],
        ..Changes::default()
    };
    assert_eq!(refused(&mut store, moved), reused_position);
    let moved = Changes {
        counters,
        transfers: vec![(TransferId(0), Some(deposit_record(0, account(1))))],
        ..Changes::default()
    };
    assert_eq!(refused(&mut store, moved), reused_transfer);
    // A number that this change hands out is new.
    let opened = Changes {
        counters,
        positions: vec![(PositionId(1), Some(position(account(1), PoolId(0))))],
        transfers: vec![(TransferId(1), Some(deposit_record(1, account(1))))],
        ..Changes::default()
    };
    apply(&mut store, &opened).unwrap();
    // A number handed out earlier and never written is not new either.
    let skip = Changes {
        counters: Some(IdCounters {
            next_position_id: PositionId(3),
            next_transfer_id: TransferId(3),
            ..store.counters()
        }),
        ..Changes::default()
    };
    apply(&mut store, &skip).unwrap();
    let late = Changes {
        positions: vec![(PositionId(2), Some(position(account(1), PoolId(0))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, late),
        ApplyError::IdReused {
            kind: IdKind::Position,
            id: 2
        }
    );
    let late = Changes {
        transfers: vec![(TransferId(2), Some(deposit_record(2, account(1))))],
        ..Changes::default()
    };
    assert_eq!(
        refused(&mut store, late),
        ApplyError::IdReused {
            kind: IdKind::Transfer,
            id: 2
        }
    );
}

/// Balance, protocol fee, pool and transfer rows name tokens by id, and each id must have
/// been handed out, by an earlier change or by the same one.
#[test]
fn apply_refuses_rows_that_name_a_token_never_allocated() {
    let mut store = base();
    // `base` hands out tokens 0 and 1.
    let unknown = TokenId(2);
    let new_pool = Some(IdCounters {
        next_pool_id: PoolId(2),
        ..store.counters()
    });
    let new_transfer = Some(IdCounters {
        next_transfer_id: TransferId(2),
        ..store.counters()
    });
    let cases = [
        Changes {
            counters: new_pool,
            pools: vec![(PoolId(1), pool_state(0, 2, 60))],
            ..Changes::default()
        },
        Changes {
            counters: new_pool,
            pools: vec![(PoolId(1), pool_state(2, 1, 60))],
            ..Changes::default()
        },
        Changes {
            balances: vec![(account(0), unknown, 5)],
            ..Changes::default()
        },
        Changes {
            balances: vec![(account(1), unknown, 0)],
            ..Changes::default()
        },
        Changes {
            protocol_fees: vec![(unknown, 5)],
            ..Changes::default()
        },
        Changes {
            counters: new_transfer,
            transfers: vec![(
                TransferId(1),
                Some(TransferRecord {
                    token: unknown,
                    ..deposit_record(1, account(0))
                }),
            )],
            ..Changes::default()
        },
    ];
    for changes in cases {
        assert_eq!(
            refused(&mut store, changes),
            ApplyError::IdNotAllocated {
                kind: IdKind::Token,
                id: 2
            }
        );
    }
    // A token handed out in the same change can be named in it.
    let approved = Changes {
        counters: Some(IdCounters {
            next_token_id: TokenId(3),
            ..store.counters()
        }),
        tokens: vec![(unknown, token_info(ledger(3)))],
        balances: vec![(account(0), unknown, 5)],
        protocol_fees: vec![(unknown, 1)],
        ..Changes::default()
    };
    apply(&mut store, &approved).unwrap();
    assert_eq!(store.balance(&account(0), unknown), 5);
    assert_eq!(invariants::check(&store), Vec::new());
}

#[test]
fn apply_handles_a_tick_written_twice_in_one_batch() {
    let mut store = base();
    let flicker = Changes {
        ticks: vec![(PoolId(0), 60, Some(tick_info(0))), (PoolId(0), 60, None)],
        ..Changes::default()
    };
    apply(&mut store, &flicker).unwrap();
    assert_eq!(store.bitmap_word(PoolId(0), 0), U256::ZERO);
    assert_eq!(store.tick(PoolId(0), 60), None);
}

#[test]
fn mem_store_moves_its_indexes_with_the_rows() {
    let mut store = MemStore::default();
    store.write_token(TokenId(0), token_info(ledger(1)));
    store.write_token(TokenId(0), token_info(ledger(2)));
    assert_eq!(store.scan_token_index(), vec![(ledger(2), TokenId(0))]);
    store.write_pool(PoolId(0), pool_state(0, 1, 60));
    store.write_pool(PoolId(0), pool_state(1, 0, 60));
    assert_eq!(
        store.scan_pool_index(),
        vec![(pool_state(1, 0, 60).key(), PoolId(0))]
    );
    store.write_position(PositionId(3), Some(position(account(0), PoolId(0))));
    store.write_position(PositionId(3), Some(position(account(1), PoolId(0))));
    assert_eq!(
        store.scan_position_index(),
        vec![(account(1), PositionId(3))]
    );
    store.write_transfer(TransferId(4), Some(deposit_record(4, account(0))));
    store.write_transfer(TransferId(4), Some(withdrawal_record(4, Owner::Protocol)));
    assert_eq!(store.scan_transfer_index(), Vec::new());
    store.write_transfer(TransferId(4), Some(deposit_record(4, account(2))));
    assert_eq!(
        store.scan_transfer_index(),
        vec![(account(2), TransferId(4))]
    );
}

#[test]
fn changes_round_trip_through_cbor() {
    let (_, changes) = testing::build(&[
        testing::Op::ApproveToken { ledger: 0 },
        testing::Op::ApproveToken { ledger: 1 },
        testing::Op::CreatePool {
            a: 0,
            b: 1,
            tier: 1,
        },
        testing::Op::SetTick {
            pool: 0,
            index: 0,
            info: Some(1),
        },
        testing::Op::Credit {
            account: 2,
            token: 1,
            amount: u64::MAX,
        },
        testing::Op::AddProtocolFees {
            token: 0,
            amount: 3,
        },
        testing::Op::StartTransfer {
            owner: None,
            token: 0,
            amount: 9,
            withdrawal: true,
        },
        testing::Op::Pause { switch: 3 },
    ]);
    for change in changes {
        let bytes = minicbor::to_vec(&change).unwrap();
        assert_eq!(minicbor::decode::<Changes>(&bytes).unwrap(), change);
    }
    assert_eq!(minicbor::to_vec(Changes::default()).unwrap()[0], 0x89);
}

/// Commits one overlay's changes to `store`.
fn commit_with(store: &mut MemStore, write: impl FnOnce(&mut Overlay<'_, MemStore>)) {
    let mut ov = Overlay::new(&*store);
    write(&mut ov);
    let changes = ov.into_changes();
    apply(store, &changes).unwrap();
}

/// The old deposit wrote the balance it computed before its ledger call, erasing a refused
/// withdrawal's restore credited to the same account meanwhile. Credits here add to the
/// balance as it is when they commit.
#[test]
fn hardening_8_settled_deposit_keeps_a_credit_made_meanwhile() {
    let mut store = base();
    // Account 0 holds 100 of token 0 and deposits 50 more.
    let deposit = deposit_record(5, account(0));
    // While the deposit waits for its ledger, a refused withdrawal of the same account and
    // token gives its amount and fee, 40, back.
    let amounts = WithdrawalAmounts { amount: 39, fee: 1 };
    let refused = TransferRecord::withdrawal(
        TransferId(6),
        TokenId(0),
        account(3),
        Owner::Account(account(0)),
        amounts,
        start(Purpose::Withdraw),
    )
    .unwrap();
    let restore = refused.closing_credit(false).unwrap().unwrap();
    commit_with(&mut store, |ov| {
        ov.add_balance(&account(0), restore.token, restore.amount)
            .unwrap()
    });
    let credit = deposit.closing_credit(true).unwrap().unwrap();
    commit_with(&mut store, |ov| {
        ov.add_balance(&account(0), credit.token, credit.amount)
            .unwrap()
    });
    // Writing the 150 computed before the ledger call would have erased the 40.
    assert_eq!(store.balance(&account(0), TokenId(0)), 100 + 40 + 50);
}

/// The old balance map kept every entry at zero, so scans over it only grew. A balance
/// taken down to zero leaves no row.
#[test]
fn hardening_12_zeroed_balances_leave_nothing_to_scan() {
    let mut store = base();
    for n in 0..4 {
        commit_with(&mut store, |ov| {
            ov.add_balance(&account(n), TokenId(1), 7).unwrap()
        });
    }
    for n in 0..4 {
        commit_with(&mut store, |ov| {
            ov.sub_balance(&account(n), TokenId(1), 7).unwrap()
        });
    }
    assert_eq!(store.scan_balances(), vec![(account(0), TokenId(0), 100)]);
    commit_with(&mut store, |ov| {
        ov.sub_protocol_fees(TokenId(0), 9).unwrap()
    });
    assert!(store.scan_protocol_fees().is_empty());
}

/// Any caller could make the old DEX store a zero entry for a fresh swap recipient. A zero
/// credit writes no row at all.
#[test]
fn hardening_43_a_zero_credit_writes_no_row() {
    let store = base();
    let mut ov = Overlay::new(&store);
    ov.add_balance(&account(3), TokenId(1), 0).unwrap();
    ov.add_protocol_fees(TokenId(1), 0).unwrap();
    assert_eq!(ov.into_changes(), Changes::default());
}

/// The old code stored a reserve or balance that went below zero as a huge number. A debit
/// larger than the balance is refused and changes nothing.
#[test]
fn hardening_22_a_balance_cannot_go_below_zero() {
    let store = base();
    let mut ov = Overlay::new(&store);
    assert_eq!(
        ov.sub_balance(&account(0), TokenId(0), 101),
        Err(OverlayError::InsufficientBalance {
            account: account(0),
            token: TokenId(0),
            balance: 100,
            required: 101,
        })
    );
    assert_eq!(ov.balance(&account(0), TokenId(0)), 100);
    assert_eq!(ov.into_changes(), Changes::default());
}

/// The old code read balances through a narrower type and cut values above its maximum.
/// Balances here are u128 from end to end: the largest one reads back exactly.
#[test]
fn hardening_25_large_balances_are_never_truncated() {
    let mut store = base();
    commit_with(&mut store, |ov| {
        ov.add_balance(&account(0), TokenId(0), u128::MAX - 100)
            .unwrap()
    });
    assert_eq!(store.balance(&account(0), TokenId(0)), u128::MAX);
    assert_eq!(
        store.scan_balances(),
        vec![(account(0), TokenId(0), u128::MAX)]
    );
}

/// The old credit saturated at the maximum and dropped the rest. A credit that does not
/// fit is an error here and writes nothing, for balances and protocol fees alike.
#[test]
fn hardening_37_credit_overflow_is_an_error() {
    let store = base();
    let mut ov = Overlay::new(&store);
    assert_eq!(
        ov.add_balance(&account(0), TokenId(0), u128::MAX),
        Err(OverlayError::BalanceOverflow {
            account: account(0),
            token: TokenId(0),
        })
    );
    assert_eq!(
        ov.add_protocol_fees(TokenId(0), u128::MAX),
        Err(OverlayError::ProtocolFeesOverflow { token: TokenId(0) })
    );
    assert_eq!(ov.into_changes(), Changes::default());
}

/// The old swap wrote the debit and the credit as two absolute values from one read, so
/// when both hit the same balance the debit was lost. Both count here.
#[test]
fn hardening_62_debit_and_credit_of_the_same_balance_both_count() {
    let store = base();
    let mut ov = Overlay::new(&store);
    ov.sub_balance(&account(0), TokenId(0), 30).unwrap();
    ov.add_balance(&account(0), TokenId(0), 50).unwrap();
    assert_eq!(
        ov.into_changes().balances,
        vec![(account(0), TokenId(0), 120)]
    );
}

/// The old BadFee handling rewrote a fee copy in every pool. The fee lives only in the token
/// row, so a new fee is one row.
#[test]
fn hardening_28_a_fee_change_writes_only_the_token_row() {
    let store = base();
    let mut ov = Overlay::new(&store);
    let token = TokenInfo {
        fee: 20,
        ..store.token(TokenId(0)).unwrap()
    };
    ov.set_token(TokenId(0), token.clone());
    let expected = Changes {
        tokens: vec![(TokenId(0), token)],
        ..Changes::default()
    };
    assert_eq!(ov.into_changes(), expected);
}

/// Pools name their tokens by id, so every pool of a token reads the new fee from the one
/// token row: no index over pools is needed to keep fees right.
#[test]
fn hardening_45_every_pool_reads_the_fee_from_the_token_row() {
    let mut store = base();
    commit_with(&mut store, |ov| {
        let id = ov.alloc_token_id().unwrap();
        ov.set_token(id, token_info(ledger(3)));
        let pool = ov.alloc_pool_id().unwrap();
        ov.set_pool(pool, pool_state(0, 2, 60));
    });
    commit_with(&mut store, |ov| {
        let token = TokenInfo {
            fee: 77,
            ..ov.token(TokenId(0)).unwrap()
        };
        ov.set_token(TokenId(0), token);
    });
    for (_, pool) in store.scan_pools() {
        assert_eq!(store.token(pool.token0).unwrap().fee, 77);
    }
}

/// The old deposit and withdraw took any canister as a token. A transfer record names its
/// token by id, and only an approved ledger has one, in the store and in an overlay of it.
#[test]
fn hardening_39_only_approved_ledgers_have_a_token_id() {
    let store = base();
    assert_eq!(store.token_by_ledger(&ledger(1)), Some(TokenId(0)));
    assert_eq!(store.token_by_ledger(&ledger(99)), None);
    let ov = Overlay::new(&store);
    assert_eq!(ov.token_by_ledger(&ledger(99)), None);
}

/// `base` plus a token with a 29-byte ledger, the largest balance of an account with a
/// 29-byte principal and a protocol-owned withdrawal: rows of every kind, some at the edges.
fn populated() -> MemStore {
    let mut store = base();
    commit_with(&mut store, |ov| {
        let token = ov.alloc_token_id().unwrap();
        ov.set_token(token, token_info(ledger(0)));
        ov.add_balance(&account(2), TokenId(1), u128::MAX).unwrap();
        let transfer = ov.alloc_transfer_id().unwrap();
        ov.set_transfer(
            transfer,
            Some(withdrawal_record(transfer.0, Owner::Protocol)),
        );
    });
    store
}

#[test]
fn a_snapshot_round_trips_a_populated_store() {
    let store = populated();
    let snapshot = Snapshot::of(&store);
    let lists = [
        snapshot.tokens.len(),
        snapshot.token_index.len(),
        snapshot.pools.len(),
        snapshot.pool_index.len(),
        snapshot.ticks.len(),
        snapshot.words.len(),
        snapshot.positions.len(),
        snapshot.position_index.len(),
        snapshot.balances.len(),
        snapshot.protocol_fees.len(),
        snapshot.transfers.len(),
        snapshot.transfer_index.len(),
    ];
    assert!(lists.iter().all(|len| *len > 0), "{lists:?}");
    let decoded = Snapshot::decode(&snapshot.encode()).unwrap();
    assert_eq!(decoded, snapshot);
    // It reads, scans and checks like the store it came from.
    assert_eq!(view(&decoded), view(&store));
    assert_eq!(Snapshot::of(&decoded), snapshot);
    assert!(diff(&decoded, &store).is_empty());
    assert_eq!(invariants::check(&decoded), Vec::new());
}

#[test]
fn diff_of_a_store_and_its_own_snapshot_is_empty() {
    for store in [MemStore::default(), base(), populated()] {
        assert!(diff(&store, &Snapshot::of(&store)).is_empty());
    }
}

/// A snapshot holds what the store held, so a store that keeps an index or the scan order
/// wrong is found in its snapshot.
#[test]
fn a_snapshot_shows_a_store_that_keeps_rows_wrong() {
    let store = populated();
    let mut missing = Snapshot::of(&store);
    let (ledger, _) = missing.token_index.remove(0);
    assert!(diff(&store, &missing).indexes);
    assert!(invariants::check(&missing).contains(&Violation::TokenIndex { ledger }));
    let mut reversed = Snapshot::of(&store);
    reversed.tokens.reverse();
    let decoded = Snapshot::decode(&reversed.encode()).unwrap();
    assert_eq!(decoded.scan_tokens(), reversed.tokens);
    assert_ne!(decoded.scan_tokens(), store.scan_tokens());
    assert_eq!(diff(&store, &decoded).right_unordered, vec![Scan::Tokens]);
    assert!(invariants::check(&decoded).contains(&Violation::ScanOrder { scan: Scan::Tokens }));
}

#[test]
fn damaged_snapshots_are_refused() {
    let snapshot = Snapshot::of(&base());
    testing::refuses_damaged_copies(&snapshot);
    let bytes = snapshot.encode();
    let mut longer = bytes.clone();
    longer.push(0);
    let at = bytes.len();
    assert_eq!(
        Snapshot::decode(&longer),
        Err(DecodeError::TrailingBytes { at })
    );
    assert!(matches!(
        Snapshot::decode(&[]),
        Err(DecodeError::Malformed { .. })
    ));
}

#[test]
fn damaged_changes_are_refused() {
    let changes = Changes {
        config: Some(Config::default()),
        counters: Some(IdCounters::default()),
        tokens: vec![(TokenId(0), token_info(ledger(1)))],
        pools: vec![(PoolId(0), pool_state(0, 1, 60))],
        ticks: vec![(PoolId(0), -60, Some(tick_info(1))), (PoolId(0), 60, None)],
        positions: vec![
            (PositionId(0), Some(position(account(0), PoolId(0)))),
            (PositionId(1), None),
        ],
        balances: vec![(account(1), TokenId(0), 5)],
        protocol_fees: vec![(TokenId(1), 6)],
        transfers: vec![
            (TransferId(0), Some(deposit_record(0, account(2)))),
            (TransferId(1), None),
        ],
    };
    testing::refuses_damaged_copies(&changes);
}

proptest! {
    #[test]
    fn overlay_view_equals_its_changes_applied(base_ops in testing::ops(24), batch in testing::ops(24)) {
        let (base, _) = testing::build(&base_ops);
        let mut ov = Overlay::new(&base);
        for op in &batch {
            testing::run_op(&mut ov, op);
        }
        let seen = view(&ov);
        let changes = ov.into_changes();
        let mut applied = base.clone();
        apply(&mut applied, &changes).unwrap();
        prop_assert_eq!(view(&applied), seen);
        // Every listed row differs from the base.
        prop_assert!(changes.config.as_ref().is_none_or(|c| *c != base.config()));
        prop_assert!(changes.counters.is_none_or(|c| c != base.counters()));
        prop_assert!(changes.tokens.iter().all(|(id, t)| base.token(*id).as_ref() != Some(t)));
        prop_assert!(changes.pools.iter().all(|(id, p)| base.pool(*id).as_ref() != Some(p)));
        prop_assert!(changes.ticks.iter().all(|(p, t, i)| base.tick(*p, *t) != *i));
        prop_assert!(changes.positions.iter().all(|(id, p)| base.position(*id) != *p));
        prop_assert!(changes.balances.iter().all(|(a, t, v)| base.balance(a, *t) != *v));
        prop_assert!(changes.protocol_fees.iter().all(|(t, v)| base.protocol_fees(*t) != *v));
        prop_assert!(changes.transfers.iter().all(|(id, r)| base.transfer(*id) != *r));
    }

    #[test]
    fn changes_decoder_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..160)) {
        let _ = minicbor::decode::<Changes>(&bytes);
    }

    #[test]
    fn random_stores_round_trip_through_a_snapshot(ops in testing::ops(40)) {
        let (store, _) = testing::build(&ops);
        let snapshot = Snapshot::of(&store);
        let decoded = Snapshot::decode(&snapshot.encode()).unwrap();
        prop_assert_eq!(&decoded, &snapshot);
        prop_assert_eq!(view(&decoded), view(&store));
        prop_assert!(diff(&decoded, &store).is_empty());
    }

    #[test]
    fn snapshot_decoder_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = Snapshot::decode(&bytes);
    }

    #[test]
    fn mutated_snapshots_never_panic(ops in testing::ops(12), edits in testing::edits()) {
        let bytes = Snapshot::of(&testing::build(&ops).0).encode();
        let bytes = testing::mutate(bytes, &edits);
        if let Ok(snapshot) = Snapshot::decode(&bytes) {
            // Whatever decodes encodes to bytes that decode to the same snapshot.
            prop_assert_eq!(Snapshot::decode(&snapshot.encode()).unwrap(), snapshot);
        }
    }
}

/// The tick spacings of the pools of `pools_of_every_spacing`.
const SPACINGS: [i32; 4] = [1, 10, 60, 200];

/// One pool for each of `SPACINGS`, with tick rows at `ticks`: a pool, an index into
/// `TICK_INDEXES` (times the pool's spacing) and a seed.
fn pools_of_every_spacing(ticks: &[(usize, usize, u8)]) -> MemStore {
    let mut store = MemStore::default();
    let changes = Changes {
        counters: Some(IdCounters {
            next_token_id: TokenId(5),
            next_pool_id: PoolId(4),
            next_position_id: PositionId(0),
            next_transfer_id: TransferId(0),
        }),
        tokens: (0..5u8)
            .map(|i| (TokenId(u32::from(i)), token_info(ledger(i + 1))))
            .collect(),
        pools: (0..4u32)
            .map(|i| (PoolId(i), pool_state(i, i + 1, SPACINGS[i as usize])))
            .collect(),
        ticks: ticks
            .iter()
            .map(|(pool, index, seed)| {
                let (pool, tick) = slot(*pool, *index);
                (pool, tick, Some(tick_info(*seed)))
            })
            .collect(),
        ..Changes::default()
    };
    apply(&mut store, &changes).unwrap();
    store
}

/// The pool and tick of a pool number and an index into `TICK_INDEXES`.
fn slot(pool: usize, index: usize) -> (PoolId, i32) {
    (
        PoolId(pool as u32),
        testing::TICK_INDEXES[index] * SPACINGS[pool],
    )
}

/// The words of every pool of `pools_of_every_spacing` and of a pool that does not exist,
/// over every word `TICK_INDEXES` reach and one more on each side.
fn every_word<S: Store>(store: &S) -> Vec<U256> {
    (0..=4)
        .chain([9])
        .flat_map(|pool| (-4i16..=3).map(move |word| (PoolId(pool), word)))
        .map(|(pool, word)| store.bitmap_word(pool, word))
        .collect()
}

/// The reference: an overlay's word as the overlay computed it before it remembered which
/// ticks the base had, reading the base row of every tick written in the word.
fn word_from_base_tick_rows<S: Store>(
    base: &S,
    ov: &Overlay<'_, S>,
    written: &BTreeMap<(PoolId, i32), Option<TickInfo>>,
    pool: PoolId,
    word: i16,
) -> U256 {
    let base_word = base.bitmap_word(pool, word);
    let Some(spacing) = ov.pool(pool).map(|state| state.tick_spacing) else {
        return base_word;
    };
    let (low, high) = word_tick_range(word, spacing);
    written
        .range((pool, low)..=(pool, high))
        .filter(|((_, tick), info)| info.is_some() != base.tick(pool, *tick).is_some())
        .filter_map(|((_, tick), info)| Some((tick_bit(*tick, spacing)?, info.is_some())))
        .fold(base_word, |mut value, ((_, bit), exists)| {
            value.set_bit(bit, exists);
            value
        })
}

/// Writes the tick at `slot` and checks every word against the reference.
fn write_and_compare(
    base: &MemStore,
    ov: &mut Overlay<'_, MemStore>,
    written: &mut BTreeMap<(PoolId, i32), Option<TickInfo>>,
    (pool, index): (usize, usize),
    seed: Option<u8>,
) {
    let (pool, tick) = slot(pool, index);
    let info = seed.map(tick_info);
    ov.set_tick(pool, tick, info);
    written.insert((pool, tick), info);
    let reference: Vec<U256> = (0..=4)
        .chain([9])
        .flat_map(|pool| (-4i16..=3).map(move |word| (PoolId(pool), word)))
        .map(|(pool, word)| word_from_base_tick_rows(base, ov, written, pool, word))
        .collect();
    assert_eq!(
        every_word(ov),
        reference,
        "after {tick} of {pool:?} set to {seed:?}"
    );
}

/// Commits the overlay and checks that the store's bitmap is the one the overlay read, and
/// the one the store's tick rows imply.
fn commit_and_check(base: &MemStore, ov: Overlay<'_, MemStore>) {
    let words = every_word(&ov);
    let mut store = base.clone();
    apply(&mut store, &ov.into_changes()).unwrap();
    assert_eq!(every_word(&store), words);
    assert_eq!(invariants::check_bitmap(&store), vec![]);
}

#[test]
fn overlay_words_follow_ticks_deleted_and_created_again_at_word_edges() {
    // Base ticks at -257, -256, -1, 0, 255 and 256 times each spacing.
    let edges = [1, 2, 4, 5, 7, 8];
    let ticks: Vec<_> = (0..4)
        .flat_map(|pool| edges.map(|index| (pool, index, 1)))
        .collect();
    let base = pools_of_every_spacing(&ticks);
    let mut ov = Overlay::new(&base);
    let mut written = BTreeMap::new();
    // A base tick deleted, created again and deleted; a new tick created, deleted and created
    // again; a base tick rewritten; a tick the base lacks deleted, then created and deleted.
    let script = [
        (2, None),
        (2, Some(3)),
        (2, None),
        (6, Some(2)),
        (6, None),
        (6, Some(4)),
        (5, Some(5)),
        (3, None),
        (3, Some(6)),
        (3, None),
        (8, None),
        (7, Some(8)),
    ];
    for pool in 0..4 {
        for (index, seed) in script {
            write_and_compare(&base, &mut ov, &mut written, (pool, index), seed);
        }
    }
    commit_and_check(&base, ov);
}

/// A store that names every read it serves.
struct Counted<'a> {
    inner: &'a MemStore,
    reads: RefCell<Vec<&'static str>>,
}

impl Counted<'_> {
    fn read(&self, name: &'static str) {
        self.reads.borrow_mut().push(name);
    }

    /// The reads since the last call.
    fn take(&self) -> Vec<&'static str> {
        self.reads.take()
    }
}

impl Store for Counted<'_> {
    fn config(&self) -> Config {
        self.read("config");
        self.inner.config()
    }
    fn counters(&self) -> IdCounters {
        self.read("counters");
        self.inner.counters()
    }
    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.read("token");
        self.inner.token(id)
    }
    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        self.read("token_by_ledger");
        self.inner.token_by_ledger(ledger)
    }
    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.read("pool");
        self.inner.pool(id)
    }
    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.read("pool_by_key");
        self.inner.pool_by_key(key)
    }
    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.read("tick");
        self.inner.tick(pool, tick)
    }
    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.read("bitmap_word");
        self.inner.bitmap_word(pool, word)
    }
    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.read("position");
        self.inner.position(id)
    }
    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.read("balance");
        self.inner.balance(account, token)
    }
    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.read("protocol_fees");
        self.inner.protocol_fees(token)
    }
    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.read("transfer");
        self.inner.transfer(id)
    }
}

#[test]
fn an_overlay_word_reads_one_base_row_however_many_ticks_the_overlay_wrote() {
    // The pool of spacing 1, with a tick row at each of the 256 ticks of word 0.
    let mut store = pools_of_every_spacing(&[]);
    let full = Changes {
        ticks: (0..256)
            .map(|tick| (PoolId(0), tick, Some(tick_info(1))))
            .collect(),
        ..Changes::default()
    };
    apply(&mut store, &full).unwrap();
    let counted = Counted {
        inner: &store,
        reads: RefCell::default(),
    };
    let mut ov = Overlay::new(&counted);
    for crossed in [0, 1, 10, 256] {
        // A swap rewrites each tick it crosses; none appears or disappears.
        for tick in 0..crossed {
            ov.set_tick(PoolId(0), tick, Some(tick_info(7)));
        }
        counted.take();
        assert_eq!(ov.bitmap_word(PoolId(0), 0), U256::MAX);
        // The overlay keeps the base word it read first.
        let expected: &[&str] = if crossed == 0 { &["bitmap_word"] } else { &[] };
        assert_eq!(counted.take(), expected, "after {crossed} ticks");
    }
    // Whether the base had a tick is read at its first write only.
    ov.set_tick(PoolId(0), 5, Some(tick_info(9)));
    assert_eq!(counted.take(), Vec::<&str>::new());
    ov.set_tick(PoolId(0), 300, None);
    assert_eq!(counted.take(), ["tick"]);
    // Ticks that disappear and appear, in a pool the overlay wrote, as adding liquidity does.
    for tick in 0..100 {
        ov.set_tick(PoolId(0), tick, None);
    }
    for tick in 256..356 {
        ov.set_tick(PoolId(0), tick, Some(tick_info(1)));
    }
    let pool = ov.pool(PoolId(0)).unwrap();
    ov.set_pool(PoolId(0), pool);
    counted.take();
    assert_eq!(ov.bitmap_word(PoolId(0), 0), U256::MAX << 100);
    assert_eq!(counted.take(), Vec::<&str>::new());
    assert_eq!(ov.bitmap_word(PoolId(0), 1), (U256::ONE << 100) - U256::ONE);
    assert_eq!(counted.take(), ["bitmap_word"]);
    // With the pool not written here, its row is read too, for the tick spacing: still one
    // row, whatever the number of ticks.
    let mut fresh = Overlay::new(&counted);
    for tick in 0..200 {
        fresh.set_tick(PoolId(0), tick, None);
    }
    counted.take();
    assert_eq!(fresh.bitmap_word(PoolId(0), 0), U256::MAX << 200);
    assert_eq!(counted.take(), ["bitmap_word", "pool"]);
}

proptest! {
    #[test]
    fn overlay_words_equal_the_words_read_from_base_tick_rows(
        base_ticks in prop::collection::vec((0..4usize, 0..11usize, any::<u8>()), 0..24),
        writes in prop::collection::vec(
            ((0..4usize, 0..11usize), prop::option::of(any::<u8>())),
            1..48,
        ),
    ) {
        let base = pools_of_every_spacing(&base_ticks);
        let mut ov = Overlay::new(&base);
        let mut written = BTreeMap::new();
        for (slot, seed) in writes {
            write_and_compare(&base, &mut ov, &mut written, slot, seed);
        }
        commit_and_check(&base, ov);
    }
}
