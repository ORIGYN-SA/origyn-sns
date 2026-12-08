use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::events::tests::sample_kinds;
use crate::events::{encode, hash, EventKind, GENESIS_PARENT};
use crate::invariants;
use crate::store::testing::{self, account, ledger, tick_info, token_info, Op, Spoil, Tampered};
use crate::store::{Overlay, Snapshot, Store, StoreMut};
use crate::types::{Config, IdCounters, PauseSwitch, PoolState, TokenInfo};

/// Commits `ops` one by one as the canister does: apply, then append an event that holds
/// the changes and the hash of the event before. Returns the live state and the log.
fn run(ops: &[Op]) -> (MemStore, Vec<Vec<u8>>, [u8; 32]) {
    let mut live = MemStore::default();
    let mut blocks = Vec::new();
    let mut tip = GENESIS_PARENT;
    let kinds = sample_kinds();
    for (n, op) in ops.iter().enumerate() {
        let mut ov = Overlay::new(&live);
        testing::run_op(&mut ov, op);
        let changes = ov.into_changes();
        let event = Event {
            time: testing::NOW + u64::try_from(n).unwrap(),
            caller: account(u8::try_from(n % 4).unwrap()).owner,
            kind: kinds[n % kinds.len()].clone(),
            changes,
            parent_hash: tip,
        };
        let bytes = encode(&event).unwrap();
        apply(&mut live, &event.changes).unwrap();
        tip = hash(&bytes);
        blocks.push(bytes);
    }
    (live, blocks, tip)
}

fn sample_ops() -> Vec<Op> {
    vec![
        Op::ApproveToken { ledger: 1 },
        Op::ApproveToken { ledger: 0 },
        Op::CreatePool {
            a: 0,
            b: 1,
            tier: 1,
        },
        Op::SetTick {
            pool: 0,
            index: 2,
            info: Some(4),
        },
        Op::SetTick {
            pool: 0,
            index: 8,
            info: Some(5),
        },
        Op::OpenPosition {
            owner: 1,
            pool: 0,
            liquidity: 9,
        },
        Op::Credit {
            account: 0,
            token: 1,
            amount: 500,
        },
        Op::Debit {
            account: 0,
            token: 1,
            amount: 200,
        },
        Op::StartTransfer {
            owner: Some(2),
            token: 0,
            amount: 70,
            push: true,
        },
        Op::StartTransfer {
            owner: Some(3),
            token: 1,
            amount: 70,
            push: false,
        },
        Op::ChangeTransfer {
            transfer: 1,
            close: false,
        },
        Op::SetTick {
            pool: 0,
            index: 2,
            info: None,
        },
        Op::AddProtocolFees {
            token: 0,
            amount: 3,
        },
        Op::Pause { switch: 4 },
    ]
}

fn decoded(blocks: &[Vec<u8>]) -> Vec<Event> {
    blocks
        .iter()
        .map(|bytes| events::decode(bytes).unwrap())
        .collect()
}

#[test]
fn rebuild_from_the_log_equals_the_live_state() {
    let (live, blocks, tip) = run(&sample_ops());
    verify_chain(&blocks, GENESIS_PARENT, tip).unwrap();
    let rebuilt = rebuild(decoded(&blocks)).unwrap();
    assert_eq!(rebuilt, live);
    assert!(diff(&rebuilt, &live).is_empty());
    assert_eq!(invariants::check(&live), Vec::new());
}

#[test]
fn an_empty_log_is_a_valid_chain_and_an_empty_state() {
    verify_chain(&[], GENESIS_PARENT, GENESIS_PARENT).unwrap();
    assert_eq!(
        verify_chain(&[], GENESIS_PARENT, [1; 32]),
        Err(ChainError::TipMismatch {
            found: GENESIS_PARENT
        })
    );
    assert_eq!(rebuild(Vec::new()).unwrap(), MemStore::default());
}

#[test]
fn a_part_of_the_log_verifies_from_the_hash_before_it() {
    let (_, blocks, tip) = run(&sample_ops());
    let before = hash(&blocks[4]);
    verify_chain(&blocks[5..], before, tip).unwrap();
    assert_eq!(
        verify_chain(&blocks[5..], GENESIS_PARENT, tip),
        Err(ChainError::BrokenLink { index: 0 })
    );
}

#[test]
fn a_changed_byte_breaks_the_chain() {
    let (_, blocks, tip) = run(&sample_ops());
    // Change the time of event 3: it still decodes, but event 4 no longer links to it.
    let mut tampered = blocks.clone();
    let time_at = 2;
    tampered[3][time_at] ^= 1;
    assert!(events::decode(&tampered[3]).is_ok());
    assert_eq!(
        verify_chain(&tampered, GENESIS_PARENT, tip),
        Err(ChainError::BrokenLink { index: 4 })
    );
    // Changing the last event changes the tip.
    let last = tampered.len() - 1;
    let mut end = blocks.clone();
    end[last][time_at] ^= 1;
    assert!(matches!(
        verify_chain(&end, GENESIS_PARENT, tip),
        Err(ChainError::TipMismatch { .. })
    ));
}

#[test]
fn an_undecodable_block_is_reported() {
    let (_, mut blocks, tip) = run(&sample_ops());
    blocks[2].truncate(10);
    assert!(matches!(
        verify_chain(&blocks, GENESIS_PARENT, tip),
        Err(ChainError::Undecodable { index: 2, .. })
    ));
}

#[test]
fn a_removed_event_breaks_the_chain() {
    let (_, mut blocks, tip) = run(&sample_ops());
    blocks.remove(6);
    assert_eq!(
        verify_chain(&blocks, GENESIS_PARENT, tip),
        Err(ChainError::BrokenLink { index: 6 })
    );
}

#[test]
fn rebuild_reports_the_event_it_cannot_apply() {
    let (_, blocks, _) = run(&sample_ops());
    let mut events = decoded(&blocks);
    // Event 5 now writes a tick to a pool that does not exist.
    events[5].changes.ticks = vec![(PoolId(9), 0, Some(tick_info(0)))];
    assert_eq!(
        rebuild(events),
        Err(ReplayError::Apply {
            event: EventId(5),
            error: ApplyError::TickWithoutPool {
                pool: PoolId(9),
                tick: 0
            },
        })
    );
}

/// A store with one token, one pool and one tick, built without events.
fn small() -> MemStore {
    let ops = [
        Op::ApproveToken { ledger: 1 },
        Op::ApproveToken { ledger: 2 },
        Op::CreatePool {
            a: 0,
            b: 1,
            tier: 0,
        },
        Op::SetTick {
            pool: 0,
            index: 5,
            info: Some(1),
        },
        Op::OpenPosition {
            owner: 0,
            pool: 0,
            liquidity: 1,
        },
        Op::StartTransfer {
            owner: Some(0),
            token: 0,
            amount: 1,
            push: false,
        },
    ];
    testing::build(&ops).0
}

#[test]
fn diff_of_equal_states_is_empty() {
    assert!(diff(&small(), &small()).is_empty());
    assert!(diff(&MemStore::default(), &MemStore::default()).is_empty());
}

#[test]
fn diff_names_each_differing_row() {
    let left = small();
    let mut right = small();
    let mut config = Config::default();
    config.paused.set(PauseSwitch::Swaps, true);
    right.write_config(config);
    right.write_counters(IdCounters {
        next_token_id: TokenId(9),
        ..right.counters()
    });
    right.write_token(
        TokenId(1),
        TokenInfo {
            paused: true,
            ..token_info(ledger(2))
        },
    );
    right.write_balance(account(0), TokenId(0), 5);
    right.write_balance(account(1), TokenId(1), 6);
    right.write_protocol_fees(TokenId(1), 7);
    right.write_position(PositionId(0), None);
    right.write_transfer(TransferId(0), None);
    let found = diff(&left, &right);
    assert!(found.config && found.counters);
    assert_eq!(found.tokens, vec![TokenId(1)]);
    assert_eq!(
        found.balances,
        vec![
            BalanceDiff {
                account: account(0),
                token: TokenId(0),
                left: 0,
                right: 5,
            },
            BalanceDiff {
                account: account(1),
                token: TokenId(1),
                left: 0,
                right: 6,
            },
        ]
    );
    assert_eq!(
        found.protocol_fees,
        vec![FeeDiff {
            token: TokenId(1),
            left: 0,
            right: 7,
        }]
    );
    assert_eq!(found.positions, vec![PositionId(0)]);
    assert_eq!(found.transfers, vec![TransferId(0)]);
    assert!(found.indexes);
    assert!(found.pools.is_empty());
    assert!(!found.is_empty());
}

#[test]
fn diff_names_a_pool_whose_row_tick_or_word_differs() {
    let left = small();
    let pool = left.pool(PoolId(0)).unwrap();
    let mut row = small();
    row.write_pool(
        PoolId(0),
        PoolState {
            liquidity: 1,
            ..pool
        },
    );
    assert_eq!(diff(&left, &row).pools, vec![PoolId(0)]);
    let mut tick = small();
    tick.write_tick(PoolId(0), 1, Some(tick_info(9)));
    assert_eq!(diff(&left, &tick).pools, vec![PoolId(0)]);
    let mut word = small();
    word.write_word(PoolId(0), 5, U256::ONE);
    let found = diff(&left, &word);
    assert_eq!(found.pools, vec![PoolId(0)]);
    assert!(!found.indexes);
    // A state with a removed balance shows the other side as zero.
    let mut credited = small();
    credited.write_balance(account(2), TokenId(0), 4);
    assert_eq!(
        diff(&credited, &left).balances,
        vec![BalanceDiff {
            account: account(2),
            token: TokenId(0),
            left: 4,
            right: 0,
        }]
    );
}

#[test]
fn diff_notices_an_index_kept_wrong() {
    let left = small();
    let indexes = [
        Tampered {
            pool_index: Some(Vec::new()),
            ..Tampered::default()
        },
        Tampered {
            position_index: Some(Vec::new()),
            ..Tampered::default()
        },
        Tampered {
            transfer_index: Some(Vec::new()),
            ..Tampered::default()
        },
    ];
    for tampered in indexes {
        let tampered = Tampered {
            inner: small(),
            ..tampered
        };
        let found = diff(&left, &tampered);
        assert!(found.indexes);
        assert_eq!(
            found,
            StateDiff {
                indexes: true,
                ..StateDiff::default()
            }
        );
    }
}

/// A store that returns a balance row twice must not look equal to a state that holds it
/// once, on either side of the diff.
#[test]
fn diff_reports_a_balance_row_that_comes_twice() {
    let mut rebuilt = MemStore::default();
    rebuilt.write_balance(account(0), TokenId(0), 5);
    let mut stored = Snapshot::of(&rebuilt);
    stored.balances = vec![(account(0), TokenId(0), 999), (account(0), TokenId(0), 5)];
    let balance = |left, right| BalanceDiff {
        account: account(0),
        token: TokenId(0),
        left,
        right,
    };
    assert_eq!(
        diff(&stored, &rebuilt),
        StateDiff {
            balances: vec![balance(999, 5)],
            left_unordered: vec![Scan::Balances],
            ..StateDiff::default()
        }
    );
    assert_eq!(
        diff(&rebuilt, &stored),
        StateDiff {
            balances: vec![balance(5, 999)],
            right_unordered: vec![Scan::Balances],
            ..StateDiff::default()
        }
    );
    // The same row twice differs as well: the amounts match, the number of rows does not.
    stored.balances = vec![(account(0), TokenId(0), 5), (account(0), TokenId(0), 5)];
    assert_eq!(
        diff(&rebuilt, &stored),
        StateDiff {
            balances: vec![balance(5, 5)],
            right_unordered: vec![Scan::Balances],
            ..StateDiff::default()
        }
    );
}

/// Every scan, on either side, with a row repeated or two rows swapped: the diff names the
/// scan and the side, and a repeated row is a difference of its own as well.
#[test]
fn diff_reports_each_scan_out_of_order_or_repeated() {
    let store = testing::two_of_each();
    assert!(diff(&store, &Snapshot::of(&store)).is_empty());
    for scan in Scan::ALL {
        for how in [Spoil::Repeat, Spoil::Swap] {
            let spoiled = testing::spoiled(&store, scan, how);
            let found = diff(&spoiled, &store);
            assert_eq!(found.left_unordered, vec![scan], "{scan:?} {how:?}");
            assert_eq!(found.right_unordered, Vec::new(), "{scan:?} {how:?}");
            let mirrored = diff(&store, &spoiled);
            assert_eq!(mirrored.left_unordered, Vec::new(), "{scan:?} {how:?}");
            assert_eq!(mirrored.right_unordered, vec![scan], "{scan:?} {how:?}");
            if how == Spoil::Repeat {
                let rows = StateDiff {
                    left_unordered: Vec::new(),
                    ..found
                };
                assert!(!rows.is_empty(), "{scan:?}");
                let rows = StateDiff {
                    right_unordered: Vec::new(),
                    ..mirrored
                };
                assert!(!rows.is_empty(), "{scan:?}");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn random_operations_rebuild_to_the_live_state(ops in testing::ops(40)) {
        let (live, blocks, tip) = run(&ops);
        prop_assert_eq!(verify_chain(&blocks, GENESIS_PARENT, tip), Ok(()));
        let rebuilt = rebuild(decoded(&blocks)).unwrap();
        prop_assert!(diff(&rebuilt, &live).is_empty());
        prop_assert_eq!(&rebuilt, &live);
        prop_assert_eq!(invariants::check(&rebuilt), Vec::new());
    }
}

#[test]
fn every_kind_is_used_by_the_sample_log() {
    let (_, blocks, _) = run(&sample_ops());
    let numbers: Vec<u8> = decoded(&blocks)
        .iter()
        .map(|event| event.kind.number())
        .collect();
    // The sample kinds in order; number 11 is retired, so it is skipped.
    let expected: Vec<u8> = sample_kinds()
        .iter()
        .take(blocks.len())
        .map(EventKind::number)
        .collect();
    assert_eq!(numbers, expected);
    assert!(matches!(
        decoded(&blocks)[0].kind,
        EventKind::Installed { .. }
    ));
}
