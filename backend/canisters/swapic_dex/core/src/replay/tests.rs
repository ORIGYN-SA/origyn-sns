use alloy_primitives::U256;
use proptest::prelude::*;

use super::rerun::rerun_with;
use super::*;
use crate::events::tests::sample_kinds;
use crate::events::{
    encode, hash, DepositReceipt, DesiredAmounts, EventKind, Source, GENESIS_PARENT,
};
use crate::events::{PauseBy, TokenFeeBy};
use crate::governance::{self, ActionError, Approval, Change, LedgerFacts, REQUIRED_STANDARDS};
use crate::invariants;
use crate::journal::{
    deposit_memo, DepositCall, DepositFee, ErrorText, FailCause, LedgerError, LedgerReply, Owner,
    Purpose, RecipientError, RetryReason, TransferRecord, WithdrawalAmounts,
};
use crate::ops::{
    self, CollectFeesArgs, Commit, CreatePoolArgs, Destination, LiquidityAmounts, LiquidityFailure,
    OpenPositionArgs, RemoveLiquidityArgs, SwapArgs, Unexpected, WithdrawStart,
    WithdrawStartFailure,
};
use crate::route::{self, PathKey, RouteRequest};
use crate::store::testing::{self, account, ledger, tick_info, token_info, Op, Spoil, Tampered};
use crate::store::{Overlay, OverlayError, Snapshot, Store, StoreMut};
use crate::types::{
    BuildVersion, Config, FeeTier, IdCounters, IdKind, Limits, PauseState, PauseSwitch, PoolState,
    TokenInfo, TokenPauseBy,
};
use candid::Principal;

/// The sample kinds whose events store every row they write: all but `Swapped`, whose event
/// leaves out the tick rows only a real swap's re-run writes again.
fn whole_kinds() -> Vec<EventKind> {
    sample_kinds()
        .into_iter()
        .filter(|kind| !matches!(kind, EventKind::Swapped(_)))
        .collect()
}

/// Commits `ops` one by one as the canister does: apply, then append an event that holds
/// the changes and the hash of the event before. Returns the live state and the log.
fn run(ops: &[Op]) -> (MemStore, Vec<Vec<u8>>, [u8; 32]) {
    let mut live = MemStore::default();
    let mut blocks = Vec::new();
    let mut tip = GENESIS_PARENT;
    let kinds = whole_kinds();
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
            withdrawal: true,
        },
        Op::StartTransfer {
            owner: Some(3),
            token: 1,
            amount: 70,
            withdrawal: false,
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
            withdrawal: false,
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
    // The sample kinds in order; number 11 is retired, and a swap's event cannot hold the
    // rows of another operation, so both are skipped.
    let expected: Vec<u8> = whole_kinds()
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

/// A log of engine operations, recorded as the canister records them.
struct Log {
    live: MemStore,
    events: Vec<Event>,
    tip: [u8; 32],
    /// The sender and the time of the message being recorded, if any: every event of one
    /// message has both.
    message: Option<(Principal, u64)>,
}

impl Log {
    /// Records the event `op` writes, sent by the principal its kind needs: SNS governance as
    /// the install names it for the settings, the token rows and the protocol fees; account
    /// 0, which owns accounts 0 and 1, for everything else.
    fn record<T>(
        &mut self,
        op: impl FnOnce(&mut Overlay<'_, MemStore>, Commit) -> (EventKind, T),
    ) -> T {
        self.record_by(None, op)
    }

    /// Records the events `write` records as one message sent by `caller`: each has the time
    /// of the first, as the IC gives one time to every commit of a message.
    fn message<T>(&mut self, caller: Principal, write: impl FnOnce(&mut Self) -> T) -> T {
        let number = u64::try_from(self.events.len()).unwrap();
        self.message = Some((caller, testing::NOW + number));
        let out = write(self);
        self.message = None;
        out
    }

    /// `record`, sent by `caller`.
    fn record_as<T>(
        &mut self,
        caller: Principal,
        op: impl FnOnce(&mut Overlay<'_, MemStore>, Commit) -> (EventKind, T),
    ) -> T {
        self.record_by(Some(caller), op)
    }

    fn record_by<T>(
        &mut self,
        caller: Option<Principal>,
        op: impl FnOnce(&mut Overlay<'_, MemStore>, Commit) -> (EventKind, T),
    ) -> T {
        let number = u64::try_from(self.events.len()).unwrap();
        let (now, sender) = match self.message {
            Some((sender, now)) => (now, Some(sender)),
            None => (testing::NOW + number, None),
        };
        let commit = Commit {
            now,
            event: EventId(number),
        };
        let mut ov = Overlay::new(&self.live);
        let (kind, out) = op(&mut ov, commit);
        let caller = caller.or(sender).unwrap_or_else(|| {
            if governs(&kind) {
                self.live.config().sns_governance
            } else {
                account(0).owner
            }
        });
        let event = Event {
            time: commit.now,
            caller,
            kind,
            changes: ov.into_changes(),
            parent_hash: self.tip,
        };
        let bytes = encode(&event).unwrap();
        apply(&mut self.live, &event.changes).unwrap();
        self.tip = hash(&bytes);
        // The log keeps the stored form: a swap's crossed tick rows are left out.
        self.events.push(events::decode(&bytes).unwrap());
        out
    }
}

/// Whether only SNS governance may send an event of `kind`.
fn governs(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::TokenApproved { .. }
            | EventKind::FeeTierAdded { .. }
            | EventKind::LimitsSet { .. }
            | EventKind::GuardiansChanged { .. }
            | EventKind::ProtocolFeeSet { .. }
            | EventKind::ProtocolFeesCollected { .. }
            | EventKind::PauseChanged {
                by: PauseBy::Sns,
                ..
            }
            | EventKind::TokenPauseChanged {
                by: TokenPauseBy::Sns,
                ..
            }
            | EventKind::TokenFeeUpdated {
                by: TokenFeeBy::Sns,
                ..
            }
    )
}

/// Install, two tokens, a deposit of each, a pool, a position and a swap.
fn engine_log() -> Vec<Event> {
    engine_run().events
}

/// `engine_log` as a log that can record more.
fn engine_run() -> Log {
    let mut log = Log {
        live: MemStore::default(),
        events: Vec::new(),
        tip: GENESIS_PARENT,
        message: None,
    };
    let config = Config {
        fee_tiers: vec![FeeTier {
            fee: testing::fee(3_000),
            tick_spacing: testing::spacing(60),
        }],
        limits: Limits {
            max_swap_steps: 1_000,
            ..Limits::default()
        },
        ..Config::default()
    };
    log.record(|ov, _| {
        ov.set_config(config.clone());
        (EventKind::Installed { config }, ())
    });
    for index in 1..=2 {
        govern(&mut log, &approval(&token_info(ledger(index))));
    }
    let owner = account(1);
    for (token, attempt) in [(TokenId(0), 1), (TokenId(1), 2)] {
        let deposit = DepositReceipt {
            token,
            from: owner,
            amount: 1_000_000,
            memo: deposit_memo(attempt),
            block_index: 7,
        };
        log.record(|ov, _| (ops::deposit(ov, &deposit).unwrap(), ()));
    }
    let pool = log.record(|ov, commit| {
        let args = CreatePoolArgs {
            token0: ledger(1),
            token1: ledger(2),
            fee: 3_000,
            sqrt_price_x96: U256::from(1u8) << 96,
        };
        let created = ops::create_pool(ov, &args, commit).unwrap();
        (created.kind(), created.pool)
    });
    log.record(|ov, commit| {
        let amounts = LiquidityAmounts {
            amount0_desired: 500_000,
            amount1_desired: 500_000,
            amount0_min: 0,
            amount1_min: 0,
        };
        let args = OpenPositionArgs {
            owner,
            source: Source::DexBalance,
            pool,
            tick_lower: -600,
            tick_upper: 600,
            amounts,
            deadline: None,
            deposits: [None, None],
        };
        let added = ops::open_position(ov, &args, commit).unwrap();
        (EventKind::LiquidityAdded(Box::new(added)), ())
    });
    record_swap(&mut log, 10_000);
    log
}

/// Account 1 swaps `amount` of token 0 for token 1, from and to its DEX balance.
fn record_swap(log: &mut Log, amount: u128) {
    let owner = account(1);
    log.record(|ov, commit| {
        let request = RouteRequest::ExactInput {
            token_in: ledger(1),
            path: vec![PathKey {
                intermediary_token: ledger(2),
                fee: 3_000,
            }],
        };
        let route = route::validate(&request, &*ov).unwrap();
        let args = SwapArgs {
            from: owner,
            source: Source::DexBalance,
            to: Destination::DexBalance(owner),
            amount,
            limit: 0,
            deadline: None,
            deposit: None,
        };
        let swapped = ops::swap(ov, &route, &args, commit).unwrap();
        (EventKind::Swapped(Box::new(swapped)), ())
    });
}

/// The SNS approval of the ledger `info` describes, the ledger answering what the proposal
/// states.
fn approval(info: &TokenInfo) -> Change {
    let facts = LedgerFacts {
        symbol: info.symbol.clone(),
        decimals: info.decimals,
        fee: info.fee,
        minting_account: info.minting_account,
        standards: REQUIRED_STANDARDS.map(String::from).to_vec(),
        controllers: info.ledger_controllers.clone(),
        module_hash: info.ledger_module_hash,
    };
    Change::ApproveToken {
        approval: Approval {
            ledger: info.ledger,
            symbol: info.symbol.clone(),
            decimals: info.decimals,
            fee: info.fee,
            ledger_kind: info.ledger_kind,
        },
        facts: Box::new(facts),
    }
}

/// Records `change` as the canister applies it.
fn govern(log: &mut Log, change: &Change) {
    log.record(|ov, commit| {
        let kind = governance::apply_change(ov, change, commit.event).unwrap();
        (kind, ())
    });
}

/// `engine_log`, then a swap's deposit of 5,000 of token 0 whose answer was lost, saved as its
/// journal record, and its settlement after the swap ended: sent back by `settle_deposit` with
/// the reason `LateSettle`.
fn late_refund_log() -> Vec<Event> {
    let mut log = engine_run();
    let owner = account(1);
    let transfer = log.record(|ov, commit| {
        let call = DepositCall {
            token: TokenId(0),
            from: owner,
            amount: 5_000,
            purpose: Purpose::Swap,
            memo: deposit_memo(3),
            created_at_time: commit.now,
        };
        let id = ov.alloc_transfer_id().unwrap();
        ov.set_transfer(id, Some(call.record(id, commit.event)));
        let kind = EventKind::DepositStarted {
            transfer: id,
            token: call.token,
            from: owner,
            amount: call.amount,
            purpose: call.purpose,
            memo: call.memo,
            created_at_time: call.created_at_time,
            reply: LedgerReply::Unknown {
                message: ErrorText::new("lost"),
            },
        };
        (kind, id)
    });
    log.record(|ov, commit| {
        let settled = ops::settle_deposit(ov, transfer, 99, false, commit).unwrap();
        let ops::SettledDeposit::Refunded(refund) = &settled else {
            panic!("a late swap deposit is sent back");
        };
        assert_eq!(refund.withdrawals().count(), 1);
        (settled.kind(), ())
    });
    log.events
}

fn last_event(events: &[Event]) -> EventId {
    EventId(u64::try_from(events.len() - 1).unwrap())
}

/// `engine_log` up to its pool, then an open whose payload and changes agree with each other
/// but took the liquidity of 600,000 of each token, while it records a request of 500,000 of
/// each.
fn forged_open_log() -> Vec<Event> {
    let before: Vec<Event> = engine_log().into_iter().take(6).collect();
    let mut log = Log {
        live: rebuild(before.iter().cloned()).unwrap(),
        events: before,
        tip: GENESIS_PARENT,
        message: None,
    };
    log.record(|ov, commit| {
        let args = OpenPositionArgs {
            owner: account(1),
            source: Source::DexBalance,
            pool: PoolId(0),
            tick_lower: -600,
            tick_upper: 600,
            amounts: LiquidityAmounts {
                amount0_desired: 600_000,
                amount1_desired: 600_000,
                amount0_min: 0,
                amount1_min: 0,
            },
            deadline: None,
            deposits: [None, None],
        };
        let mut added = ops::open_position(ov, &args, commit).unwrap();
        added.desired = DesiredAmounts {
            amount0: 500_000,
            amount1: 500_000,
        };
        (EventKind::LiquidityAdded(Box::new(added)), ())
    });
    log.events
}

#[test]
fn a_rerun_of_an_engine_log_matches_it() {
    let events = engine_log();
    let report = rerun(&events).unwrap();
    let expected = RerunReport {
        events: events.len(),
        // Two deposits, the pool, the position and the swap.
        rerun: 5,
        checked: 0,
        divergences: Vec::new(),
    };
    assert_eq!(report, expected);
}

/// An add re-runs from its recorded request: a liquidity the desired amounts do not give at
/// the price before the event is a divergence, even when the recorded rows agree with it.
#[test]
fn a_recorded_liquidity_its_request_does_not_give_diverges() {
    let events = forged_open_log();
    let last = last_event(&events);
    let report = rerun(&events).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence: {report:?}");
    };
    assert_eq!((divergence.event, &divergence.refused), (last, &None));
    let Some((EventKind::LiquidityAdded(recorded), EventKind::LiquidityAdded(again))) =
        &divergence.payload
    else {
        panic!("the add's payloads differ");
    };
    assert!(again.liquidity_added < recorded.liquidity_added);
    assert_eq!(again.desired, recorded.desired);
    assert!(!divergence.state.positions.is_empty());
}

/// Pool review finding 1: a late deposit's refund re-runs from its journal record alone, with
/// no divergence. One recorded with deposits, which no commit writes, diverges at that event
/// on its payload alone.
#[test]
fn a_late_settle_refund_reruns_from_its_record() {
    let events = late_refund_log();
    let report = rerun(&events).unwrap();
    assert_eq!(report.divergences, Vec::new());
    // Two deposits, the pool, the position, the swap and the late refund.
    assert_eq!(report.rerun, 6);
    let mut forged = events;
    let last = last_event(&forged);
    let Some(EventKind::DepositRefunded { deposits, .. }) =
        forged.last_mut().map(|event| &mut event.kind)
    else {
        panic!("the late refund");
    };
    deposits.push(DepositReceipt {
        token: TokenId(0),
        from: account(1),
        amount: 5_000,
        memo: deposit_memo(3),
        block_index: 99,
    });
    let report = rerun(&forged).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence");
    };
    assert_eq!((divergence.event, &divergence.refused), (last, &None));
    assert!(divergence.payload.is_some());
    assert!(divergence.state.is_empty());
}

/// One more unit in one balance row of one re-run: exactly one divergence, at that event,
/// naming that balance.
#[test]
fn a_changed_row_gives_exactly_that_divergence() {
    let events = engine_log();
    let last = last_event(&events);
    let owner = account(1);
    let report = rerun_with(&events, None, &mut |id, rerun| {
        if id != last {
            return;
        }
        for (account, token, amount) in &mut rerun.changes.balances {
            if *account == owner && *token == TokenId(1) {
                *amount += 1;
            }
        }
    })
    .unwrap();
    let recorded = rebuild(events.iter().cloned())
        .unwrap()
        .balance(&owner, TokenId(1));
    let balance = BalanceDiff {
        account: owner,
        token: TokenId(1),
        left: recorded,
        right: recorded + 1,
    };
    let expected = Divergence {
        event: last,
        refused: None,
        payload: None,
        state: StateDiff {
            balances: vec![balance],
            ..StateDiff::default()
        },
    };
    assert_eq!(report.divergences, vec![expected]);
}

#[test]
fn a_changed_payload_gives_exactly_that_divergence() {
    let events = engine_log();
    let last = last_event(&events);
    let report = rerun_with(&events, None, &mut |id, rerun| {
        if let (true, EventKind::Swapped(swapped)) = (id == last, &mut rerun.kind) {
            swapped.amount_out += 1;
        }
    })
    .unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence");
    };
    assert_eq!((divergence.event, &divergence.refused), (last, &None));
    assert!(divergence.state.is_empty());
    let Some((recorded, again)) = &divergence.payload else {
        panic!("a payload divergence");
    };
    assert_eq!(Some(recorded), events.last().map(|event| &event.kind));
    let (EventKind::Swapped(recorded), EventKind::Swapped(again)) = (recorded, again) else {
        panic!("two swaps");
    };
    assert_eq!(again.amount_out, recorded.amount_out + 1);
}

#[test]
fn changes_that_do_not_apply_are_a_refused_divergence() {
    let events = engine_log();
    let last = last_event(&events);
    let report = rerun_with(&events, None, &mut |id, rerun| {
        if id == last {
            rerun.changes.counters = Some(IdCounters::default());
        }
    })
    .unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence");
    };
    assert_eq!(divergence.event, last);
    assert!(matches!(
        divergence.refused,
        Some(RerunFailure::Apply(ApplyError::CounterDecreased(_)))
    ));
}

/// Rows written in another order, or twice with the same value, end in the same state: no
/// divergence.
#[test]
fn changes_that_end_in_the_same_state_are_no_divergence() {
    let events = engine_log();
    let last = last_event(&events);
    let report = rerun_with(&events, None, &mut |id, rerun| {
        if id == last {
            rerun.changes.balances.reverse();
            let first = rerun.changes.balances[0];
            rerun.changes.balances.push(first);
        }
    })
    .unwrap();
    assert_eq!(report.divergences, Vec::new());
}

/// Recorded changes that do not apply stop the re-run at their event, whether or not the
/// event is one the engine runs again.
#[test]
fn recorded_changes_that_do_not_apply_stop_the_rerun() {
    let mut events = engine_log();
    events[2].changes.counters = Some(IdCounters::default());
    assert!(matches!(
        rerun(&events),
        Err(ReplayError::Apply {
            event: EventId(2),
            error: ApplyError::CounterDecreased(_)
        })
    ));
}

/// The DEX canister whose log the re-runs below check.
fn dex() -> Principal {
    Principal::from_slice(&[0xDE; 10])
}

/// The version an upgrade of these logs installs.
const NEXT: BuildVersion = BuildVersion {
    major: 0,
    minor: 2,
    patch: 0,
};

/// The kinds the re-run runs by their rule, never through the engine (a settled withdrawal
/// is a `TransferSettled` too).
const RULE_KINDS: [u8; 19] = [
    0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 16, 17, 18, 19, 20, 21, 22, 23, 24,
];

fn lost() -> LedgerReply {
    LedgerReply::Unknown {
        message: ErrorText::new("lost"),
    }
}

fn refusal() -> FailCause {
    FailCause::Reply(LedgerReply::Refused(LedgerError::InsufficientFunds {
        balance: 0,
    }))
}

/// Account 1 withdraws `amount` of token 0 to account 2, as `withdraw` commits it.
fn record_withdraw(log: &mut Log, amount: u128) -> TransferRecord {
    let start = WithdrawStart {
        token: TokenId(0),
        from: account(1),
        to: account(2),
        amount,
    };
    log.record(|ov, commit| {
        let started = ops::start_withdrawal(ov, &start, &dex(), commit).unwrap();
        (started.kind(), started.record)
    })
}

/// A `WithdrawStarted` of `start` with a fee of 10 whose rows write only its record: nothing
/// is debited and nothing is checked.
fn record_free_withdrawal(log: &mut Log, start: &WithdrawStart) {
    log.record(|ov, commit| {
        let amounts = WithdrawalAmounts {
            amount: start.amount,
            fee: 10,
        };
        let owner = (start.token, start.to, Owner::Account(start.from));
        let record =
            ops::add_withdrawal_record(ov, owner, amounts, Purpose::Withdraw, commit).unwrap();
        let kind = EventKind::WithdrawStarted {
            transfer: record.id,
            token: start.token,
            from: start.from,
            to: start.to,
            amount: start.amount,
            fee: 10,
        };
        (kind, ())
    });
}

/// Writes `record` back as `answer` changes it at the event's time, in the event `answer`
/// names, as custody keeps a record after an answer.
fn record_answer(
    log: &mut Log,
    record: &TransferRecord,
    answer: impl FnOnce(&TransferRecord, u64) -> (TransferRecord, EventKind),
) -> TransferRecord {
    log.record(|ov, commit| {
        let (after, kind) = answer(record, commit.now);
        ov.set_transfer(after.id, Some(after.clone()));
        (kind, after)
    })
}

/// An answer to a record at a time: the record after it, and the event that writes it.
type Answer = fn(&TransferRecord, u64) -> (TransferRecord, EventKind);

/// `record` after a lost answer, and the `TransferPending` event custody writes for it.
fn pending(record: &TransferRecord, now: u64) -> (TransferRecord, EventKind) {
    let after = record.after_unknown(&lost(), now);
    let kind = EventKind::TransferPending {
        transfer: after.id,
        attempt: after.attempts,
        reply: lost(),
    };
    (after, kind)
}

/// `record` made Stuck by a lost answer, as custody keeps it.
fn record_stuck(log: &mut Log, record: &TransferRecord) -> TransferRecord {
    record_answer(log, record, |record, now| {
        let kind = EventKind::TransferStuck {
            transfer: record.id,
        };
        (record.after_stuck(Some(&lost()), now), kind)
    })
}

/// Deletes `record` in an event of `kind` and gives `back` to its owner, as custody closes a
/// record.
fn record_closed(log: &mut Log, record: &TransferRecord, back: u128, kind: EventKind) {
    log.record(|ov, _| {
        ov.set_transfer(record.id, None);
        if back > 0 {
            match record.owner {
                Owner::Account(account) => ov.add_balance(&account, record.token, back).unwrap(),
                Owner::Protocol => ov.add_protocol_fees(record.token, back).unwrap(),
            }
        }
        (kind, ())
    });
}

/// The SNS collects protocol fees of token 0 for account 2 as the canister does: `amount`, or
/// all of them less the ledger fee.
fn record_collection(log: &mut Log, amount: Option<u128>) -> TransferRecord {
    let to = account(2);
    log.record(|ov, commit| {
        let amounts = governance::take_protocol_fees(ov, TokenId(0), amount, &to, &dex()).unwrap();
        let owner = (TokenId(0), to, Owner::Protocol);
        let record =
            ops::add_withdrawal_record(ov, owner, amounts, Purpose::ProtocolFees, commit).unwrap();
        let kind = EventKind::ProtocolFeesCollected {
            token: TokenId(0),
            amount: amounts.amount,
            to,
            transfer: record.id,
            fee: amounts.fee,
        };
        (kind, record)
    })
}

/// Account 1's deposit call of `amount` of token 1 as attempt `attempt`, sent at `now`.
fn deposit_call(attempt: u64, amount: u128, now: u64) -> DepositCall {
    DepositCall {
        token: TokenId(1),
        from: account(1),
        amount,
        purpose: Purpose::Deposit,
        memo: deposit_memo(attempt),
        created_at_time: now,
    }
}

/// The `DepositStarted` event that saves the record `id` of `call` after a lost answer.
fn deposit_started(call: &DepositCall, id: TransferId) -> EventKind {
    EventKind::DepositStarted {
        transfer: id,
        token: call.token,
        from: call.from,
        amount: call.amount,
        purpose: call.purpose,
        memo: call.memo,
        created_at_time: call.created_at_time,
        reply: lost(),
    }
}

/// A deposit whose answer was lost, saved Unknown, or Stuck when `stuck`, as custody's
/// `save_deposit` writes it.
fn record_lost_deposit(log: &mut Log, attempt: u64, amount: u128, stuck: bool) -> TransferRecord {
    log.record(|ov, commit| {
        let call = deposit_call(attempt, amount, commit.now);
        let id = ov.alloc_transfer_id().unwrap();
        let fresh = call.record_with(id, commit.event, Some(DepositFee(10)));
        let saved = if stuck {
            fresh.after_stuck(Some(&lost()), commit.now)
        } else {
            fresh.after_unknown(&lost(), commit.now)
        };
        ov.set_transfer(id, Some(saved.clone()));
        (deposit_started(&call, id), saved)
    })
}

/// The `TransferResolved` event of an upgrade to `NEXT` that settles `record`, executed in
/// `block_index` or not executed.
fn resolution(record: &TransferRecord, block_index: Option<u128>) -> EventKind {
    EventKind::TransferResolved {
        transfer: record.id,
        executed: block_index.is_some(),
        block_index,
        version: NEXT,
    }
}

/// `engine_log`, then events of every kind the re-run runs by its rule, written as the
/// canister writes them: an upgrade, protocol fees collected twice (the first refused and
/// given back to the fees), a token fee update, a withdrawal answered Unknown, rebuilt and
/// refused, two Stuck withdrawals and two lost deposits settled by an upgrade, and then the
/// settings.
fn every_kind_log() -> Vec<Event> {
    let mut log = engine_run();
    log.record(|ov, _| {
        let commit_hash = "next".to_owned();
        let config = Config {
            version: NEXT,
            commit_hash: commit_hash.clone(),
            ..ov.config()
        };
        ov.set_config(config);
        let kind = EventKind::Upgraded {
            version: NEXT,
            commit_hash,
        };
        (kind, ())
    });
    govern(&mut log, &Change::SetProtocolFee { divisor: 4 });
    record_swap(&mut log, 100_000);
    record_collections(&mut log);
    let fee = Change::UpdateTokenFee {
        token: TokenId(0),
        fee: 12,
        by: TokenFeeBy::Dex,
    };
    govern(&mut log, &fee);
    record_refused_withdrawal(&mut log);
    record_resolutions(&mut log);
    let tier = FeeTier {
        fee: testing::fee(500),
        tick_spacing: testing::spacing(10),
    };
    govern(&mut log, &Change::AddFeeTier(tier));
    let limits = Limits {
        max_swap_steps: 500,
        ..log.live.config().limits
    };
    govern(&mut log, &Change::SetLimits(limits));
    let guardians = vec![Principal::from_slice(&[7; 10])];
    govern(&mut log, &Change::SetGuardians(guardians));
    let token = Change::SetTokenPaused {
        token: TokenId(1),
        paused: true,
        by: TokenPauseBy::Sns,
    };
    govern(&mut log, &token);
    let paused = PauseState {
        swaps: true,
        ..PauseState::default()
    };
    govern(
        &mut log,
        &Change::SetPaused {
            paused,
            by: PauseBy::Sns,
        },
    );
    log.events
}

/// Two collections of protocol fees: 20 that the ledger refuses, so its 30 go back to the
/// fees, then all of them, settled.
fn record_collections(log: &mut Log) {
    let refused = record_collection(log, Some(20));
    let failed = EventKind::TransferFailed {
        transfer: refused.id,
        cause: refusal(),
    };
    record_closed(log, &refused, 30, failed);
    let collected = record_collection(log, None);
    let settled = EventKind::TransferSettled {
        transfer: collected.id,
        block_index: 20,
        duplicate: false,
    };
    record_closed(log, &collected, 0, settled);
}

/// A withdrawal of 1,000 (fee 12) whose answer is lost, then refused as too old and rebuilt,
/// then refused for sure: its 1,012 go back to account 1.
fn record_refused_withdrawal(log: &mut Log) {
    let withdrawal = record_withdraw(log, 1_000);
    let lost = record_answer(log, &withdrawal, pending);
    let too_old = LedgerReply::Refused(LedgerError::TooOld);
    let rebuilt = record_answer(log, &lost, |record, now| {
        let kind = EventKind::TransferRetried {
            transfer: record.id,
            reason: RetryReason::TooOld,
            created_at_time: now,
        };
        (record.rebuilt(&too_old, now), kind)
    });
    let failed = EventKind::TransferFailed {
        transfer: rebuilt.id,
        cause: refusal(),
    };
    record_closed(log, &rebuilt, 1_012, failed);
}

/// Two Stuck withdrawals and two Stuck deposits, which an upgrade settles: one of each
/// executed and one not.
fn record_resolutions(log: &mut Log) {
    let paid = record_withdraw(log, 2_000);
    let paid = record_stuck(log, &paid);
    let unpaid = record_withdraw(log, 3_000);
    let unpaid = record_stuck(log, &unpaid);
    let landed = record_lost_deposit(log, 4, 5_000, true);
    // Custody marks a deposit it saved Stuck with an event that writes no row.
    let marker = EventKind::TransferStuck {
        transfer: landed.id,
    };
    log.record(|_, _| (marker, ()));
    let missed = record_lost_deposit(log, 5, 6_000, false);
    let missed = record_stuck(log, &missed);
    log.message(root(), |log| {
        record_upgrade(log);
        record_closed(log, &paid, 0, resolution(&paid, Some(30)));
        record_closed(log, &unpaid, 3_012, resolution(&unpaid, None));
        // An executed deposit's resolution writes no row; the core rule settles it next.
        log.record(|_, _| (resolution(&landed, Some(31)), ()));
        log.record(|ov, commit| {
            let settled = ops::settle_deposit(ov, landed.id, 31, false, commit).unwrap();
            (settled.kind(), ())
        });
        record_closed(log, &missed, 0, resolution(&missed, None));
    });
}

/// The SNS root canister, which upgrades the DEX: post_upgrade runs as its message.
fn root() -> Principal {
    Principal::from_slice(&[0x52; 10])
}

/// An upgrade to `NEXT`, as post_upgrade records it before it resolves any transfer.
fn record_upgrade(log: &mut Log) {
    log.record(|ov, _| {
        let commit_hash = "next".to_owned();
        ov.set_config(Config {
            version: NEXT,
            commit_hash: commit_hash.clone(),
            ..ov.config()
        });
        let kind = EventKind::Upgraded {
            version: NEXT,
            commit_hash,
        };
        (kind, ())
    });
}

/// Every event of a log the canister's rules wrote runs again with no divergence: the engine
/// events through the engine and every other kind by its rule. The engine re-run runs only
/// its own kinds.
#[test]
fn a_rerun_of_every_kind_matches_the_log() {
    let events = every_kind_log();
    let kinds: BTreeSet<u8> = events.iter().map(|event| event.kind.number()).collect();
    for number in RULE_KINDS {
        assert!(kinds.contains(&number), "no event of kind {number}");
    }
    let report = rerun_all(&events, &dex()).unwrap();
    assert_eq!(report.divergences, Vec::new());
    assert_eq!(report.events, events.len());
    // Two deposits, the pool, the position, two swaps and the settled deposit.
    assert_eq!((report.rerun, report.checked), (7, events.len() - 7));
    let engine = rerun(&events).unwrap();
    assert_eq!(engine.divergences, Vec::new());
    assert_eq!((engine.rerun, engine.checked), (7, 0));
}

/// `rerun_all` of `events`, whose only divergence is a refusal at the last event: that
/// refusal.
fn refused_last(events: &[Event]) -> RerunFailure {
    let report = rerun_all(events, &dex()).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence: {report:?}");
    };
    assert_eq!(divergence.event, last_event(events));
    assert_eq!(
        (&divergence.payload, divergence.state.is_empty()),
        (&None, true)
    );
    divergence.refused.clone().unwrap()
}

/// FR08: the re-run starts each recorded withdrawal again through `ops::start_withdrawal`,
/// the code `withdraw` commits with. Withdrawals written by it re-run with no divergence, and
/// a recorded fee other than the token row's is a payload divergence.
#[test]
fn fix_rerun_repeats_withdraw_started() {
    let mut log = engine_run();
    record_withdraw(&mut log, 1_000);
    record_withdraw(&mut log, 2_000);
    let events = log.events;
    let report = rerun_all(&events, &dex()).unwrap();
    assert_eq!(report.divergences, Vec::new());
    // The install, the two approvals and the two withdrawals ran by their rule.
    assert_eq!((report.rerun, report.checked), (5, 5));
    let mut forged = events;
    let last = last_event(&forged);
    let Some(event) = forged.last_mut() else {
        panic!("the second withdrawal");
    };
    let recorded = event.kind.clone();
    if let EventKind::WithdrawStarted { fee, .. } = &mut event.kind {
        *fee = 9;
    }
    let report = rerun_all(&forged, &dex()).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence");
    };
    assert_eq!((divergence.event, &divergence.refused), (last, &None));
    let forged_kind = forged.last().map(|event| event.kind.clone());
    assert_eq!(divergence.payload, forged_kind.zip(Some(recorded)));
    assert!(divergence.state.is_empty());
}

/// What `withdraw` refuses, the re-run refuses: a withdrawal of more than the balance, to the
/// DEX itself, or while withdrawals are paused. Each one here writes its record and debits
/// nothing.
#[test]
fn fix_rerun_repeats_withdraw_started_and_refuses_what_withdraw_refuses() {
    let start = WithdrawStart {
        token: TokenId(0),
        from: account(1),
        to: account(2),
        amount: 10_000_000,
    };
    let to_dex = WithdrawStart {
        to: Account::new(dex(), None),
        amount: 1_000,
        ..start
    };
    let withdrawals = Change::SetPaused {
        paused: PauseState {
            withdrawals: true,
            ..PauseState::default()
        },
        by: PauseBy::Sns,
    };
    let balance = rebuild(engine_log())
        .unwrap()
        .balance(&account(1), TokenId(0));
    let short = WithdrawStartFailure::InsufficientDexBalance {
        balance,
        required: 10_000_010,
    };
    let cases = [
        (start, None, short),
        (
            to_dex,
            None,
            WithdrawStartFailure::RecipientNotAllowed(RecipientError::Dex),
        ),
        (
            WithdrawStart {
                amount: 1_000,
                ..start
            },
            Some(withdrawals),
            WithdrawStartFailure::Paused(PauseSwitch::Withdrawals),
        ),
    ];
    for (start, change, failure) in cases {
        let mut log = engine_run();
        if let Some(change) = &change {
            govern(&mut log, change);
        }
        record_free_withdrawal(&mut log, &start);
        assert_eq!(refused_last(&log.events), RerunFailure::Withdraw(failure));
    }
}

/// FR08: a `WithdrawStarted` whose payload names account 1 while its rows debit account 2
/// diverges: the re-run debits account 1, and each balance shows the difference.
#[test]
fn fix_rerun_refuses_withdraw_rows_of_another_account() {
    let mut log = engine_run();
    let victim = account(2);
    let deposit = DepositReceipt {
        token: TokenId(0),
        from: victim,
        amount: 50_000,
        memo: deposit_memo(3),
        block_index: 8,
    };
    log.record(|ov, _| (ops::deposit(ov, &deposit).unwrap(), ()));
    let thief = account(1);
    let held = log.live.balance(&thief, TokenId(0));
    let start = WithdrawStart {
        token: TokenId(0),
        from: thief,
        to: thief,
        amount: 49_990,
    };
    // The thief's own withdrawal, with the debit moved to the victim's balance.
    log.record(|ov, commit| {
        let started = ops::start_withdrawal(ov, &start, &dex(), commit).unwrap();
        ov.add_balance(&thief, TokenId(0), 50_000).unwrap();
        ov.sub_balance(&victim, TokenId(0), 50_000).unwrap();
        (started.kind(), ())
    });
    let events = log.events;
    let report = rerun_all(&events, &dex()).unwrap();
    let balances = vec![
        BalanceDiff {
            account: thief,
            token: TokenId(0),
            left: held,
            right: held - 50_000,
        },
        BalanceDiff {
            account: victim,
            token: TokenId(0),
            left: 0,
            right: 50_000,
        },
    ];
    let expected = Divergence {
        event: last_event(&events),
        refused: None,
        payload: None,
        state: StateDiff {
            balances,
            ..StateDiff::default()
        },
    };
    assert_eq!(report.divergences, vec![expected]);
}

/// A settings event the governance rules refuse diverges: one that changes nothing, a second
/// install, a second approval of a ledger, and a collection of fees the DEX does not hold.
#[test]
fn settings_the_rules_refuse_diverge() {
    let limits = engine_run().live.config().limits;
    let collected = EventKind::ProtocolFeesCollected {
        token: TokenId(0),
        amount: 5,
        to: account(2),
        transfer: TransferId(0),
        fee: 10,
    };
    let cases = [
        (
            EventKind::LimitsSet { limits },
            RerunFailure::Change(ActionError::ChangesNothing),
        ),
        (
            EventKind::Installed {
                config: Config::default(),
            },
            RerunFailure::InstalledAgain,
        ),
        (
            engine_log()[1].kind.clone(),
            RerunFailure::Change(ActionError::AlreadyApproved { ledger: ledger(1) }),
        ),
    ];
    for (kind, failure) in cases {
        let mut log = engine_run();
        log.record(|_, _| (kind, ()));
        assert_eq!(refused_last(&log.events), failure);
    }
    let mut log = engine_run();
    log.record(|_, _| (collected, ()));
    assert!(matches!(
        refused_last(&log.events),
        RerunFailure::Change(ActionError::Overlay(_))
    ));
}

/// A rule whose rows cannot be written is a refused divergence, as the canister's commit of
/// them would fail: here a collection of protocol fees after a forged swap used every
/// transfer id. The forged swap diverges in the counters alone.
#[test]
fn a_rule_whose_rows_cannot_be_written_is_refused() {
    let mut log = engine_run();
    govern(&mut log, &Change::SetProtocolFee { divisor: 4 });
    record_swap(&mut log, 100_000);
    record_collection(&mut log, None);
    let mut events = log.events;
    let collection = events.len() - 1;
    let Some(counters) = events[collection].changes.counters else {
        panic!("a collection takes a transfer id");
    };
    let exhausted = IdCounters {
        next_transfer_id: TransferId(u64::MAX),
        ..counters
    };
    // The swap records every transfer id as used; the collection then writes no record.
    events[collection - 1].changes.counters = Some(exhausted);
    events[collection].changes.counters = Some(exhausted);
    events[collection].changes.transfers.clear();
    let report = rerun_all(&events, &dex()).unwrap();
    let last = last_event(&events);
    let swap = Divergence {
        event: EventId(last.0 - 1),
        refused: None,
        payload: None,
        state: StateDiff {
            counters: true,
            ..StateDiff::default()
        },
    };
    let exhausted = Unexpected::Overlay(OverlayError::IdsExhausted(IdKind::Transfer));
    let refused = Divergence {
        event: last,
        refused: Some(RerunFailure::from(exhausted)),
        payload: None,
        state: StateDiff::default(),
    };
    assert_eq!(report.divergences, vec![swap, refused]);
}

/// Every transfer event but `DepositStarted` names a record the state before it holds.
#[test]
fn transfer_events_need_their_record() {
    let missing = TransferId(9);
    let kinds = [
        EventKind::TransferSettled {
            transfer: missing,
            block_index: 1,
            duplicate: false,
        },
        EventKind::TransferFailed {
            transfer: missing,
            cause: refusal(),
        },
        EventKind::TransferPending {
            transfer: missing,
            attempt: 1,
            reply: lost(),
        },
        EventKind::TransferRetried {
            transfer: missing,
            reason: RetryReason::TooOld,
            created_at_time: 1,
        },
        EventKind::TransferStuck { transfer: missing },
        EventKind::TransferResolved {
            transfer: missing,
            executed: false,
            block_index: None,
            version: NEXT,
        },
    ];
    for kind in kinds {
        let mut log = engine_run();
        // Only an upgrade's message resolves a transfer.
        log.message(root(), |log| {
            if matches!(kind, EventKind::TransferResolved { .. }) {
                record_upgrade(log);
            }
            log.record(|_, _| (kind, ()));
        });
        assert_eq!(
            refused_last(&log.events),
            RerunFailure::MissingTransfer(missing)
        );
    }
}

/// An upgrade resolves only a Stuck record, with a block exactly when it executed.
#[test]
fn a_resolution_needs_a_stuck_record_and_a_block_exactly_when_executed() {
    let mut log = engine_run();
    let open = record_withdraw(&mut log, 1_000);
    log.message(root(), |log| {
        record_upgrade(log);
        log.record(|_, _| (resolution(&open, None), ()));
    });
    assert_eq!(refused_last(&log.events), RerunFailure::NotStuck(open.id));
    for (executed, block_index) in [(true, None), (false, Some(3))] {
        let mut log = engine_run();
        let record = record_withdraw(&mut log, 1_000);
        let stuck = record_stuck(&mut log, &record);
        let kind = EventKind::TransferResolved {
            transfer: stuck.id,
            executed,
            block_index,
            version: NEXT,
        };
        log.message(root(), |log| {
            record_upgrade(log);
            log.record(|_, _| (kind, ()));
        });
        assert_eq!(refused_last(&log.events), RerunFailure::Record(stuck.id));
    }
}

/// A journal event that writes more than an answer, or what its payload does not allow,
/// diverges: a saved deposit unlike its call, under another number or not written, and an
/// answer that changes the amount, names another attempt, a time other than the rebuilt
/// one's, or leaves a record it calls Stuck running.
#[test]
fn journal_events_that_change_more_than_the_answer_diverge() {
    // (the saved amount, numbers taken, whether the record is written)
    let deposits = [(6_000, 1, true), (5_000, 2, true), (5_000, 1, false)];
    for (amount, numbers, write) in deposits {
        let mut log = engine_run();
        let id = log.record(|ov, commit| {
            let call = deposit_call(4, 5_000, commit.now);
            let mut id = ov.alloc_transfer_id().unwrap();
            for _ in 1..numbers {
                id = ov.alloc_transfer_id().unwrap();
            }
            let saved = TransferRecord {
                amount,
                ..call.record(id, commit.event)
            };
            if write {
                ov.set_transfer(id, Some(saved));
            }
            (deposit_started(&call, id), id)
        });
        assert_eq!(refused_last(&log.events), RerunFailure::Record(id));
    }
    let answers: [Answer; 4] = [
        |record, now| {
            let (after, kind) = pending(record, now);
            (TransferRecord { amount: 1, ..after }, kind)
        },
        |record, now| {
            let (after, _) = pending(record, now);
            let kind = EventKind::TransferPending {
                transfer: after.id,
                attempt: after.attempts + 1,
                reply: lost(),
            };
            (after, kind)
        },
        |record, now| {
            let kind = EventKind::TransferRetried {
                transfer: record.id,
                reason: RetryReason::TooOld,
                created_at_time: now + 1,
            };
            (
                record.rebuilt(&LedgerReply::Refused(LedgerError::TooOld), now),
                kind,
            )
        },
        |record, now| {
            let kind = EventKind::TransferStuck {
                transfer: record.id,
            };
            (record.after_unknown(&lost(), now), kind)
        },
    ];
    for answer in answers {
        let mut log = engine_run();
        let record = record_withdraw(&mut log, 1_000);
        record_answer(&mut log, &record, answer);
        assert_eq!(refused_last(&log.events), RerunFailure::Record(record.id));
    }
    // An answer event that writes no row of its record.
    let mut log = engine_run();
    let record = record_withdraw(&mut log, 1_000);
    let (_, kind) = pending(&record, 0);
    log.record(|_, _| (kind, ()));
    assert_eq!(refused_last(&log.events), RerunFailure::Record(record.id));
}

/// The guardian of `authority_log`.
fn guardian() -> Principal {
    Principal::from_slice(&[0x47; 10])
}

/// `engine_run`, then the kinds `every_kind_log` leaves out: a guardian pauses swaps and
/// token 0, SNS governance stores a fee and lifts both pauses, and account 1's position pays
/// its fees and all its liquidity back to its DEX balance.
fn authority_log() -> Vec<Event> {
    let mut log = engine_run();
    govern(&mut log, &Change::SetGuardians(vec![guardian()]));
    let swaps = PauseState {
        swaps: true,
        ..PauseState::default()
    };
    let changes = [
        Change::SetPaused {
            paused: swaps,
            by: PauseBy::Guardian,
        },
        Change::SetTokenPaused {
            token: TokenId(0),
            paused: true,
            by: TokenPauseBy::Guardian,
        },
    ];
    for change in changes {
        log.record_as(guardian(), |ov, commit| {
            (
                governance::apply_change(ov, &change, commit.event).unwrap(),
                (),
            )
        });
    }
    let fee = Change::UpdateTokenFee {
        token: TokenId(0),
        fee: 12,
        by: TokenFeeBy::Sns,
    };
    govern(&mut log, &fee);
    let resume = Change::SetTokenPaused {
        token: TokenId(0),
        paused: false,
        by: TokenPauseBy::Sns,
    };
    govern(&mut log, &resume);
    let resume = Change::SetPaused {
        paused: PauseState::default(),
        by: PauseBy::Sns,
    };
    govern(&mut log, &resume);
    let to = Destination::DexBalance(account(1));
    log.record(|ov, commit| {
        let args = CollectFeesArgs {
            caller: account(1).owner,
            position: PositionId(0),
            to,
        };
        let collected = ops::collect_fees(ov, &args, commit).unwrap();
        (EventKind::FeesCollected(Box::new(collected)), ())
    });
    log.record(|ov, commit| {
        let args = RemoveLiquidityArgs {
            caller: account(1).owner,
            position: PositionId(0),
            liquidity: None,
            amount0_min: 0,
            amount1_min: 0,
            to,
            deadline: None,
        };
        let removed = ops::remove_liquidity(ov, &args, commit).unwrap();
        (EventKind::LiquidityRemoved(Box::new(removed)), ())
    });
    log.events
}

/// The divergences of `events` in both re-runs, which must agree on them.
fn divergences_of(events: &[Event]) -> Vec<(EventId, Option<RerunFailure>)> {
    let report = rerun_all(events, &dex()).unwrap();
    let engine = rerun(events).unwrap();
    let found: Vec<(EventId, Option<RerunFailure>)> = report
        .divergences
        .iter()
        .map(|divergence| (divergence.event, divergence.refused.clone()))
        .collect();
    let engine_found: Vec<(EventId, Option<RerunFailure>)> = engine
        .divergences
        .iter()
        .map(|divergence| (divergence.event, divergence.refused.clone()))
        .collect();
    assert_eq!(found, engine_found);
    found
}

/// FR31: an event whose recorded caller lacks the authority its kind needs, under the config
/// before it, is a divergence in both re-runs, for every kind that needs one. The settings,
/// the token rows and the protocol fees need SNS governance; a withdrawal and a swap need the
/// owner of the account they spend from; an add needs the owner of the account it spends from
/// and of the position; a remove and a collect run through the engine's owner check with the
/// recorded caller. The logs as recorded have no divergence.
#[test]
fn every_kind_that_needs_an_authority_diverges_without_it() {
    let outsider = Principal::from_slice(&[0x0B; 10]);
    let mut kinds = BTreeSet::new();
    for events in [every_kind_log(), authority_log()] {
        assert_eq!(divergences_of(&events), Vec::new());
        for (index, event) in events.iter().enumerate() {
            let owner_checked = matches!(
                event.kind,
                EventKind::LiquidityRemoved(_) | EventKind::FeesCollected(_)
            );
            let needs = governs(&event.kind)
                || owner_checked
                || matches!(
                    event.kind,
                    EventKind::PauseChanged {
                        by: PauseBy::Guardian,
                        ..
                    } | EventKind::TokenPauseChanged {
                        by: TokenPauseBy::Guardian,
                        ..
                    } | EventKind::WithdrawStarted { .. }
                        | EventKind::Swapped(_)
                        | EventKind::LiquidityAdded(_)
                );
            if !needs {
                continue;
            }
            let mut forged = events.clone();
            forged[index].caller = outsider;
            let id = EventId(u64::try_from(index).unwrap());
            let found = divergences_of(&forged);
            if owner_checked {
                assert!(
                    matches!(
                        &found[..],
                        [(event, Some(RerunFailure::Liquidity(LiquidityFailure::NotOwner { .. })))]
                            if *event == id
                    ),
                    "{found:?}"
                );
            } else {
                let unauthorized = RerunFailure::Unauthorized { caller: outsider };
                assert_eq!(found, vec![(id, Some(unauthorized))], "{:?}", event.kind);
            }
            kinds.insert(event.kind.number());
        }
    }
    // The nine governance kinds (the two guardian pauses share their numbers), a
    // withdrawal, a swap, an add, a remove and a collect.
    assert_eq!(kinds.len(), 14, "{kinds:?}");
}

/// The SNS governance that `engine_run`'s install names.
fn governance_of_engine_log() -> Principal {
    engine_run().live.config().sns_governance
}

/// FR31: a guardian may pause, never resume, and a principal that is not a guardian may do
/// neither; SNS governance may do both.
#[test]
fn a_guardian_may_pause_but_never_resume() {
    let swaps = PauseState {
        swaps: true,
        ..PauseState::default()
    };
    let both = PauseState {
        add_liquidity: true,
        ..swaps
    };
    let cases = [
        (guardian(), PauseBy::Guardian, both, true),
        (guardian(), PauseBy::Guardian, PauseState::default(), false),
        (dex(), PauseBy::Guardian, both, false),
        (
            governance_of_engine_log(),
            PauseBy::Sns,
            PauseState::default(),
            true,
        ),
    ];
    for (caller, by, paused, allowed) in cases {
        let mut log = engine_run();
        govern(&mut log, &Change::SetGuardians(vec![guardian()]));
        log.record_as(guardian(), |ov, commit| {
            let change = Change::SetPaused {
                paused: swaps,
                by: PauseBy::Guardian,
            };
            (
                governance::apply_change(ov, &change, commit.event).unwrap(),
                (),
            )
        });
        log.record_as(caller, |ov, commit| {
            let change = Change::SetPaused { paused, by };
            (
                governance::apply_change(ov, &change, commit.event).unwrap(),
                (),
            )
        });
        let found = divergences_of(&log.events);
        let expected = (!allowed).then(|| {
            (
                last_event(&log.events),
                Some(RerunFailure::Unauthorized { caller }),
            )
        });
        assert_eq!(found, Vec::from_iter(expected), "{caller} {paused:?}");
    }
    // A token: a guardian may pause it, never resume it.
    for (paused, allowed) in [(true, true), (false, false)] {
        let mut log = engine_run();
        govern(&mut log, &Change::SetGuardians(vec![guardian()]));
        if !paused {
            let pause = Change::SetTokenPaused {
                token: TokenId(0),
                paused: true,
                by: TokenPauseBy::Sns,
            };
            govern(&mut log, &pause);
        }
        log.record_as(guardian(), |ov, commit| {
            let change = Change::SetTokenPaused {
                token: TokenId(0),
                paused,
                by: TokenPauseBy::Guardian,
            };
            (
                governance::apply_change(ov, &change, commit.event).unwrap(),
                (),
            )
        });
        let expected = (!allowed).then(|| {
            (
                last_event(&log.events),
                Some(RerunFailure::Unauthorized { caller: guardian() }),
            )
        });
        assert_eq!(
            divergences_of(&log.events),
            Vec::from_iter(expected),
            "token paused {paused}"
        );
    }
}

/// The DEX pauses `token` itself after the withdrawal `transfer` failed: the event as
/// custody commits it (`by` the DEX, naming the transfer).
fn record_dex_pause(log: &mut Log, token: TokenId, transfer: TransferId, paused: bool) {
    log.record(|ov, commit| {
        let change = Change::SetTokenPaused {
            token,
            paused,
            by: TokenPauseBy::Dex { transfer },
        };
        (
            governance::apply_change(ov, &change, commit.event).unwrap(),
            (),
        )
    });
}

/// A withdrawal of 1,000 that the ledger refuses for lack of funds, with the DEX's pause of
/// `token` naming `transfer` (the refused one when `None`) in the same message, then a
/// Stuck withdrawal resolved by an upgrade; and the index of the pause and of the
/// resolution.
fn caused_log(token: TokenId, transfer: Option<TransferId>) -> (Vec<Event>, usize, usize) {
    let mut log = engine_run();
    let refused = record_withdraw(&mut log, 1_000);
    let pause = log.message(dex(), |log| {
        let failed = EventKind::TransferFailed {
            transfer: refused.id,
            cause: refusal(),
        };
        record_closed(log, &refused, 1_010, failed);
        record_dex_pause(log, token, transfer.unwrap_or(refused.id), true);
        log.events.len() - 1
    });
    // SNS governance resumes the token, so the next withdrawal starts.
    govern(
        &mut log,
        &Change::SetTokenPaused {
            token,
            paused: false,
            by: TokenPauseBy::Sns,
        },
    );
    let lost = record_withdraw(&mut log, 2_000);
    let lost = record_stuck(&mut log, &lost);
    let resolved = log.message(root(), |log| {
        record_upgrade(log);
        record_closed(log, &lost, 2_010, resolution(&lost, None));
        log.events.len() - 1
    });
    (log.events, pause, resolved)
}

/// The divergence of an event at `index` of `events` sent without the authority its kind
/// needs.
fn unauthorized_at(events: &[Event], index: usize) -> Vec<(EventId, Option<RerunFailure>)> {
    vec![(
        EventId(u64::try_from(index).unwrap()),
        Some(RerunFailure::Unauthorized {
            caller: events[index].caller,
        }),
    )]
}

/// Review of FR31: the DEX pauses a token itself only right after it failed a withdrawal of
/// that token for lack of funds, in the same message, and never resumes one; only an
/// upgrade's message resolves a transfer, with the version it installs. Each, moved to
/// another message, sent by another caller, or naming another transfer, token or version,
/// is a divergence; as the canister wrote them, none is.
#[test]
fn review_a_dex_pause_and_a_resolution_need_the_event_that_causes_them() {
    let (events, pause, resolved) = caused_log(TokenId(0), None);
    assert_eq!(divergences_of(&events), Vec::new());

    // The pause of another token, or naming another transfer, than the failed withdrawal.
    for (token, transfer) in [(TokenId(1), None), (TokenId(0), Some(TransferId(99)))] {
        let (forged, pause, _) = caused_log(token, transfer);
        assert_eq!(divergences_of(&forged), unauthorized_at(&forged, pause));
    }

    // Each forgery: the event it changes, the event that then diverges, and the change.
    type Forgery = (usize, usize, fn(&mut Event));
    let forgeries: [Forgery; 6] = [
        // The pause in a later message, or sent by another caller.
        (pause, pause, |event| event.time += 1),
        (pause, pause, |event| event.caller = guardian()),
        // The resolution in a later message, sent by another caller, or naming another
        // version than the upgrade installs.
        (resolved, resolved, |event| event.time += 1),
        (resolved, resolved, |event| event.caller = account(0).owner),
        (resolved, resolved, |event| {
            if let EventKind::TransferResolved { version, .. } = &mut event.kind {
                version.patch += 1;
            }
        }),
        // The upgrade in an earlier message than the resolution.
        (resolved - 1, resolved, |event| event.time -= 1),
    ];
    for (index, diverges, forge) in forgeries {
        let mut forged = events.clone();
        forge(&mut forged[index]);
        assert_eq!(
            divergences_of(&forged),
            unauthorized_at(&forged, diverges),
            "{index}"
        );
    }

    // The review's case: a guardian pauses token 0, then an event that says the DEX resumes
    // it, from any caller, with no failed withdrawal before it.
    let mut log = engine_run();
    govern(&mut log, &Change::SetGuardians(vec![guardian()]));
    log.record_as(guardian(), |ov, commit| {
        let change = Change::SetTokenPaused {
            token: TokenId(0),
            paused: true,
            by: TokenPauseBy::Guardian,
        };
        (
            governance::apply_change(ov, &change, commit.event).unwrap(),
            (),
        )
    });
    for caller in [dex(), guardian(), account(9).owner] {
        let mut resumed = Log {
            live: log.live.clone(),
            events: log.events.clone(),
            tip: log.tip,
            message: None,
        };
        resumed.message(caller, |log| {
            record_dex_pause(log, TokenId(0), TransferId(0), false);
        });
        let index = resumed.events.len() - 1;
        assert_eq!(
            divergences_of(&resumed.events),
            unauthorized_at(&resumed.events, index)
        );
    }
}
