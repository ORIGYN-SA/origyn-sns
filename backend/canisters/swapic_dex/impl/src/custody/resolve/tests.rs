use candid::{Nat, Principal};
use ic_stable_structures::memory_manager::MemoryManager;
use swapic_dex_api_canister::{Args, UpgradeArgs};
use swapic_dex_core::events::{self, Delivery, Event, RefundReason};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{
    deposit_memo, DepositCall, ErrorText, LedgerReply, Owner, Purpose, RecordStart, TransferKind,
    WithdrawalAmounts,
};
use swapic_dex_core::ops::{self, Commit, WithdrawStart};
use swapic_dex_core::store::{Overlay, Snapshot, StoreScan};
use swapic_dex_core::types::{
    Account, Config, EventId, Fee, FeeTier, IdCounters, Limits, PoolId, PositionId, TickSpacing,
    TokenId, TokenInfo,
};

use super::*;
use crate::custody::testkit::*;
use crate::event_log::UPGRADE_ROOM_BYTES;
use crate::lifecycle::{install, upgrade, UpgradeError, Upgraded};
use crate::state::config::{MAX_COMMIT_HASH_BYTES, MAX_FEE_TIERS, MAX_GUARDIANS};
use crate::state::{mutate_state, read_state};
use crate::testing::{
    add_token_info, cheap_event, fill_log, init_args, installed_state, ledger, token_info, user,
    LedgerCall, SparseMemory, TestEnv, DEX, START,
};

const VERSION: BuildVersion = BuildVersion {
    major: 0,
    minor: 2,
    patch: 0,
};

fn resolution(transfer_id: u64, executed: bool, block_index: Option<u128>) -> TransferResolution {
    TransferResolution {
        transfer_id,
        executed,
        block_index: block_index.map(Nat::from),
    }
}

/// Writes `record` as the canister does: its start (a withdrawal through the core rule, which
/// takes `amount + fee` from alice, or a lost deposit's record), then the answer that made it
/// Stuck or Unknown. Returns the record as stored.
fn save(custody: &TestCustody, record: TransferRecord) -> TransferRecord {
    let commit = Commit {
        now: START,
        event: custody.next_event(),
    };
    let (changes, kind, saved) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let (kind, saved) = match record.kind {
            TransferKind::Withdrawal { to } => {
                let start = WithdrawStart {
                    token: record.token,
                    from: alice(),
                    to,
                    amount: record.amount,
                };
                let started = ops::start_withdrawal(&mut overlay, &start, &DEX, commit).unwrap();
                (started.kind(), started.record)
            }
            TransferKind::Deposit { from } => {
                let id = overlay.alloc_transfer_id().unwrap();
                let saved = TransferRecord {
                    id,
                    event: commit.event,
                    ..record.clone()
                };
                overlay.set_transfer(id, Some(saved.clone()));
                (deposit_started(&saved, from), saved)
            }
        };
        (overlay.into_changes(), kind, saved)
    });
    custody.commit(kind, changes).unwrap();
    let answered = TransferRecord {
        state: record.state,
        attempts: record.attempts,
        any_unknown: record.any_unknown,
        last_error: record.last_error.clone(),
        ..saved
    };
    let kind = match answered.state {
        TransferState::Stuck { .. } => EventKind::TransferStuck {
            transfer: answered.id,
        },
        _ => EventKind::TransferPending {
            transfer: answered.id,
            attempt: answered.attempts,
            reply: LedgerReply::Unknown {
                message: ErrorText::new("lost"),
            },
        },
    };
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.set_transfer(answered.id, Some(answered.clone()));
        overlay.into_changes()
    });
    custody.commit(kind, changes).unwrap();
    answered
}

/// The `DepositStarted` event that saves the deposit record `saved` of `from`.
fn deposit_started(saved: &TransferRecord, from: Account) -> EventKind {
    EventKind::DepositStarted {
        transfer: saved.id,
        token: saved.token,
        from,
        amount: saved.amount,
        purpose: saved.purpose,
        memo: saved.memo,
        created_at_time: saved.created_at_time,
        reply: LedgerReply::Unknown {
            message: ErrorText::new("lost"),
        },
    }
}

fn withdrawal(token: TokenId) -> TransferRecord {
    let start = RecordStart {
        purpose: Purpose::Withdraw,
        event: EventId(0),
        now: START,
    };
    let amounts = WithdrawalAmounts {
        amount: 500,
        fee: 10,
    };
    let to = bob();
    TransferRecord::withdrawal(
        TransferId(0),
        token,
        to,
        Owner::Account(alice()),
        amounts,
        start,
    )
    .unwrap()
}

fn deposit(token: TokenId, amount: u128) -> TransferRecord {
    let call = DepositCall {
        token,
        from: alice(),
        amount,
        purpose: Purpose::Deposit,
        memo: deposit_memo(0),
        created_at_time: START,
    };
    call.record(TransferId(0), EventId(0))
}

/// Alice's deposit of `amount` that paid for `purpose`.
fn deposit_for(token: TokenId, amount: u128, purpose: Purpose) -> TransferRecord {
    TransferRecord {
        purpose,
        ..deposit(token, amount)
    }
}

fn stuck(record: TransferRecord) -> TransferRecord {
    record.after_stuck(None, START)
}

/// An upgrade to `VERSION` that settles `resolutions`.
fn resolving(resolutions: Vec<TransferResolution>) -> Args {
    Args::Upgrade(UpgradeArgs {
        version: bity_ic_types::BuildVersion {
            major: 0,
            minor: 2,
            patch: 0,
        },
        commit_hash: "next".to_string(),
        resolve_transfers: Some(resolutions),
    })
}

fn check(resolutions: &[TransferResolution]) -> Result<Vec<Resolved>, ResolveError> {
    read_state(|state| check_resolutions(&state.store, resolutions))
}

#[test]
fn only_stuck_records_named_once_with_a_block_exactly_when_executed_pass() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    fund(&env, alice(), token, 2_000);
    let stuck_id = save(&custody, stuck(withdrawal(token))).id.0;
    let lost = LedgerReply::Unknown {
        message: ErrorText::new("lost"),
    };
    let pending_id = save(&custody, withdrawal(token).after_unknown(&lost, START))
        .id
        .0;
    let too_many: Vec<_> = (0..=MAX_RESOLUTIONS)
        .map(|_| resolution(stuck_id, false, None))
        .collect();
    let huge = TransferResolution {
        block_index: Some(Nat::from(u128::MAX) + Nat::from(1u8)),
        ..resolution(stuck_id, true, None)
    };
    let cases = [
        (too_many, ResolveError::TooMany { count: 98 }),
        (
            vec![resolution(77, false, None)],
            ResolveError::NotFound { transfer_id: 77 },
        ),
        (
            vec![resolution(pending_id, false, None)],
            ResolveError::NotStuck {
                transfer_id: pending_id,
            },
        ),
        (
            vec![
                resolution(stuck_id, false, None),
                resolution(stuck_id, false, None),
            ],
            ResolveError::Repeated {
                transfer_id: stuck_id,
            },
        ),
        (
            vec![resolution(stuck_id, true, None)],
            ResolveError::BlockIndexRequired {
                transfer_id: stuck_id,
            },
        ),
        (
            vec![resolution(stuck_id, false, Some(3))],
            ResolveError::BlockIndexWithoutExecution {
                transfer_id: stuck_id,
            },
        ),
        (
            vec![huge],
            ResolveError::BlockIndexTooLarge {
                transfer_id: stuck_id,
            },
        ),
    ];
    for (resolutions, expected) in cases {
        assert_eq!(check(&resolutions), Err(expected));
    }
    let resolved = check(&[resolution(stuck_id, true, Some(u128::MAX))]).unwrap();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].block_index, Some(u128::MAX));
    assert!(check(&[]).unwrap().is_empty());
    assert_eq!(MAX_RESOLUTIONS, 97);
}

#[test]
fn each_resolution_settles_its_record_by_whether_it_executed() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    fund(&env, alice(), token, 2_000);
    let paid = save(&custody, stuck(withdrawal(token)));
    let unpaid = save(&custody, stuck(withdrawal(token)));
    let landed = save(&custody, stuck(deposit(token, 300)));
    let missed = save(&custody, stuck(deposit(token, 400)));
    assert_eq!(balance(alice(), token), 2_000 - 1_020);
    let resolutions = [
        resolution(paid.id.0, true, Some(11)),
        resolution(unpaid.id.0, false, None),
        resolution(landed.id.0, true, Some(12)),
        resolution(missed.id.0, false, None),
    ];
    let resolved = check(&resolutions).unwrap();
    // Only an upgrade's message resolves a transfer: post_upgrade records the upgrade first,
    // in the same message.
    let upgraded = mutate_state(|state| upgrade(state, &env, resolving(Vec::new())));
    assert!(upgraded.is_ok());
    let start = log_len();
    let refunds = mutate_state(|state| resolve_transfers(state, &env, resolved, VERSION));
    assert_eq!(refunds, Ok(Vec::new()));
    assert!(records().is_empty());
    // The unpaid withdrawal gives 510 back and the landed deposit credits 300.
    assert_eq!(balance(alice(), token), 2_000 - 1_020 + 510 + 300);
    let resolved =
        |record: &TransferRecord, block_index: Option<u128>| EventKind::TransferResolved {
            transfer: record.id,
            executed: block_index.is_some(),
            block_index,
            version: VERSION,
        };
    // The landed deposit is credited by the core rule, with the settle timer's event.
    let expected = vec![
        resolved(&paid, Some(11)),
        resolved(&unpaid, None),
        resolved(&landed, Some(12)),
        EventKind::TransferSettled {
            transfer: landed.id,
            block_index: 12,
            duplicate: false,
        },
        resolved(&missed, None),
    ];
    assert_eq!(events_since(start), expected);
    assert_log_reruns();
    assert_invariants();
}

#[test]
fn a_resolution_whose_credit_does_not_fit_is_refused() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    let landed = save(&custody, stuck(deposit(token, 300)));
    fund(&env, alice(), token, u128::MAX - 1);
    let resolved = check(&[resolution(landed.id.0, true, Some(1))]).unwrap();
    let start = log_len();
    let refused = mutate_state(|state| resolve_transfers(state, &env, resolved, VERSION));
    assert_eq!(
        refused,
        Err(ResolveError::CreditOverflow {
            transfer_id: landed.id.0
        })
    );
    assert_eq!(records().len(), 1);
    assert_eq!(log_len(), start, "nothing is written for it");
}

#[test]
fn an_upgrade_settles_stuck_records_after_it_records_its_version() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    fund(&env, alice(), token, 2_000);
    let paid = save(&custody, stuck(withdrawal(token)));
    let pending = LedgerReply::Unknown {
        message: ErrorText::new("lost"),
    };
    let open = save(&custody, withdrawal(token).after_unknown(&pending, START));
    // A resolution of a record that is not Stuck refuses the whole upgrade.
    let before = (dump(), log_len());
    let refused = mutate_state(|state| {
        upgrade(
            state,
            &env,
            resolving(vec![
                resolution(paid.id.0, true, Some(4)),
                resolution(open.id.0, false, None),
            ]),
        )
    });
    assert_eq!(
        refused,
        Err(UpgradeError::Resolution(ResolveError::NotStuck {
            transfer_id: open.id.0
        }))
    );
    assert_eq!((dump(), log_len()), before);
    let start = log_len();
    let upgraded = mutate_state(|state| {
        upgrade(
            state,
            &env,
            resolving(vec![resolution(paid.id.0, true, Some(4))]),
        )
    });
    let nothing_to_send = Upgraded {
        event: EventId(start),
        refunds: Vec::new(),
    };
    assert_eq!(upgraded, Ok(nothing_to_send));
    let events = events_since(start);
    assert!(matches!(events[0], EventKind::Upgraded { .. }));
    let resolved = EventKind::TransferResolved {
        transfer: paid.id,
        executed: true,
        block_index: Some(4),
        version: VERSION,
    };
    assert_eq!(events[1], resolved);
    assert_eq!(
        records(),
        vec![read_state(|state| state.store.transfer(open.id)).unwrap()]
    );
}

#[test]
fn an_upgrade_sends_a_late_swap_deposit_back_as_the_settle_timer_does() {
    let (custody, env, icrc) = setup();
    let token = approve_other(&env, 1);
    let swap = save(&custody, stuck(deposit_for(token, 300, Purpose::Swap)));
    let start = log_len();
    let upgraded = mutate_state(|state| {
        upgrade(
            state,
            &env,
            resolving(vec![resolution(swap.id.0, true, Some(12))]),
        )
    })
    .unwrap();
    // The swap ended long ago, so its deposit goes back to the wallet, less one fee, by the
    // same rule and with the same event as when the settle timer finds it executed.
    let refund = TransferId(swap.id.0 + 1);
    assert_eq!(upgraded.refunds, vec![refund]);
    let expected = vec![
        EventKind::TransferResolved {
            transfer: swap.id,
            executed: true,
            block_index: Some(12),
            version: VERSION,
        },
        EventKind::DepositRefunded {
            purpose: Purpose::Swap,
            reason: RefundReason::LateSettle {
                transfer: swap.id,
                block_index: 12,
                duplicate: false,
            },
            refunds: vec![Delivery::Wallet {
                transfer: refund,
                to: alice(),
                token,
                amount: 290,
                fee: 10,
            }],
            deposits: Vec::new(),
        },
    ];
    assert_eq!(events_since(start)[1..], expected);
    assert_eq!(
        balance(alice(), token),
        0,
        "nothing stays in the DEX balance"
    );
    // The upgrade cannot call the ledger: the refund goes out once it has finished. On this
    // ledger a withdrawal is never sent twice, so the settle timer would only mark it Stuck.
    custody.restore(upgraded.refunds);
    assert!(icrc.calls().is_empty());
    icrc.reply_transfer(executed_at(13));
    assert_eq!(env.run_due_timers(), 1);
    let [LedgerCall::Transfer { arg, .. }] = &icrc.calls()[..] else {
        panic!("one withdrawal goes out");
    };
    assert_eq!(
        (arg.amount.clone(), arg.fee.clone()),
        (Nat::from(290u16), Some(Nat::from(10u8)))
    );
    assert_eq!(arg.to.owner, alice().owner);
    assert!(records().is_empty());
    assert!(matches!(
        events_since(start).last(),
        Some(EventKind::TransferSettled {
            block_index: 13,
            ..
        })
    ));
    assert_log_reruns();
    assert_invariants();
}

/// A token fee in the widest form of a u128: tag 2 and 16 bytes.
const WIDEST_FEE: u128 = 1 << 120;

/// A deposit amount as wide as `WIDEST_FEE`, so that its refund, less that fee, is as wide
/// too. A hundred of them still fit 128 bits.
const WIDEST_AMOUNT: u128 = 1 << 121;

/// A version whose every number takes the widest form of a u32.
const WIDEST_VERSION: BuildVersion = BuildVersion {
    major: u32::MAX,
    minor: u32::MAX,
    patch: u32::MAX,
};

/// A 29-byte principal, the longest.
const WIDEST_CALLER: Principal = user(0xC0);

/// An account at its widest: a 29-byte owner and a subaccount.
fn widest_account() -> Account {
    Account::new(user(0xC1), Some([0xFF; 32]))
}

/// Writes the widest config and id counters straight to `state`, wider than any call writes:
/// every list at its cap, every principal 29 bytes, every number in its widest form. So the
/// `Upgraded` event, and every id a later event names, is as wide as it can be. The version
/// and commit hash differ from `widest_upgrade`'s, so the upgrade writes the config row.
fn widen<M: Memory>(state: &mut State<M>, env: &TestEnv) {
    let widest = u32::MAX;
    let config = Config {
        version: BuildVersion {
            patch: u32::MAX - 1,
            ..WIDEST_VERSION
        },
        commit_hash: "e".repeat(MAX_COMMIT_HASH_BYTES),
        sns_governance: user(0xC2),
        guardians: (0..MAX_GUARDIANS)
            .map(|n| user(0xC3 + u8::try_from(n).unwrap()))
            .collect(),
        protocol_fee_divisor: u8::MAX,
        fee_tiers: (0..MAX_FEE_TIERS)
            .map(|n| FeeTier {
                fee: Fee::new(Fee::DENOMINATOR - 1 - u32::try_from(n).unwrap()).unwrap(),
                tick_spacing: TickSpacing::new(TickSpacing::MAX).unwrap(),
            })
            .collect(),
        limits: Limits {
            max_swap_steps: widest,
            max_quote_routes: widest,
            max_quote_steps: widest,
            max_page_size: widest,
            max_events_per_page: widest,
            max_in_flight_per_caller: widest,
            max_in_flight_total: widest,
            max_open_transfers_per_token: widest,
            ledger_call_timeout_seconds: widest,
            settle_interval_seconds: widest,
            settle_batch: widest,
        },
        ..state.store.config()
    };
    let counters = IdCounters {
        next_token_id: TokenId(u32::MAX - 1),
        next_pool_id: PoolId(u32::MAX),
        next_position_id: PositionId(u64::MAX),
        next_transfer_id: TransferId(u64::MAX - 1_000),
    };
    let changes = Changes {
        config: Some(config),
        counters: Some(counters),
        ..Changes::default()
    };
    let kind = EventKind::ProtocolFeeSet { divisor: u8::MAX };
    state.commit(env, kind, changes).unwrap();
}

/// Approves a token whose fee is `WIDEST_FEE`.
fn approve_widest<M: Memory>(state: &mut State<M>, env: &TestEnv) -> TokenId {
    let info = TokenInfo {
        fee: WIDEST_FEE,
        ..token_info(ledger(9))
    };
    add_token_info(state, env, info)
}

/// Writes a lost swap deposit of `WIDEST_AMOUNT` from `widest_account()` to `state` as the
/// canister does, then marks it Stuck. Resolved as executed, it is the largest kind of
/// resolution: two events, and the second holds a whole new refund withdrawal and the id
/// counters. Every other kind writes one event, or two with one balance row.
fn save_stuck_swap_deposit<M: Memory>(
    state: &mut State<M>,
    env: &TestEnv,
    token: TokenId,
) -> TransferRecord {
    let mut overlay = Overlay::new(&state.store);
    let id = overlay.alloc_transfer_id().unwrap();
    let call = DepositCall {
        token,
        from: widest_account(),
        amount: WIDEST_AMOUNT,
        purpose: Purpose::Swap,
        memo: deposit_memo(id.0),
        created_at_time: START,
    };
    let saved = call.record(id, EventId(state.log.len()));
    overlay.set_transfer(id, Some(saved.clone()));
    let kind = deposit_started(&saved, call.from);
    state.commit(env, kind, overlay.into_changes()).unwrap();
    let stuck = stuck(saved);
    let mut overlay = Overlay::new(&state.store);
    overlay.set_transfer(id, Some(stuck.clone()));
    let kind = EventKind::TransferStuck { transfer: id };
    state.commit(env, kind, overlay.into_changes()).unwrap();
    stuck
}

/// The widest upgrade: the widest version and the longest commit hash.
fn widest_upgrade(resolutions: Option<Vec<TransferResolution>>) -> Args {
    Args::Upgrade(UpgradeArgs {
        version: bity_ic_types::BuildVersion {
            major: u32::MAX,
            minor: u32::MAX,
            patch: u32::MAX,
        },
        commit_hash: "f".repeat(MAX_COMMIT_HASH_BYTES),
        resolve_transfers: resolutions,
    })
}

/// The stored bytes of an event of `kind` and `changes` at its widest: the latest time and a
/// 29-byte caller.
fn widest_event_bytes(kind: EventKind, changes: Changes) -> u64 {
    let event = Event {
        time: u64::MAX,
        caller: WIDEST_CALLER,
        kind,
        changes,
        parent_hash: [0xFF; 32],
    };
    u64::try_from(events::encode(&event).unwrap().len()).unwrap()
}

/// The largest upgrade fits the room the log keeps for upgrades: its `Upgraded` event, then
/// `MAX_RESOLUTIONS` resolutions of the largest kind, each event with every field at its
/// widest (the time and the event ids of 64 bits, a 29-byte caller, the widest config, ids,
/// amounts and block index). Each event also takes 8 bytes of the log's index.
#[test]
fn the_largest_upgrade_fits_the_room_the_log_keeps_for_upgrades() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    widen(&mut state, &env);
    let token = approve_widest(&mut state, &env);
    let deposit = save_stuck_swap_deposit(&mut state, &env, token);

    // The two events `resolve_transfers` commits for the deposit: TransferResolved, then the
    // settlement by the core rule, here at the latest time and event id.
    let landed = [resolution(deposit.id.0, true, Some(u128::MAX))];
    let [checked] = &check_resolutions(&state.store, &landed).unwrap()[..] else {
        panic!("one resolution");
    };
    let widest = Commit {
        now: u64::MAX,
        event: EventId(u64::MAX),
    };
    let settled = settle_changes(&state.store, &checked.record, u128::MAX, false, widest)
        .unwrap()
        .unwrap();
    assert!(matches!(settled.kind, EventKind::DepositRefunded { .. }));
    assert!(
        settled.refund.is_some(),
        "the deposit goes back to its wallet"
    );
    let resolved = EventKind::TransferResolved {
        transfer: deposit.id,
        executed: true,
        block_index: Some(u128::MAX),
        version: WIDEST_VERSION,
    };
    let resolution_bytes = widest_event_bytes(resolved, Changes::default())
        + widest_event_bytes(settled.kind, settled.changes);

    // The `Upgraded` event the upgrade itself commits, from a 29-byte caller.
    env.set_caller(WIDEST_CALLER);
    let upgraded = upgrade(&mut state, &env, widest_upgrade(None)).unwrap();
    let upgraded_bytes = u64::try_from(state.log.get(upgraded.event).unwrap().len()).unwrap();

    // (65,536 - 588) / 666 = 97: the 98th resolution would need 65,856 bytes in all.
    let fit = (UPGRADE_ROOM_BYTES - upgraded_bytes) / resolution_bytes;
    assert_eq!((upgraded_bytes, resolution_bytes, fit), (588, 666, 97));
    assert_eq!(u64::try_from(MAX_RESOLUTIONS).unwrap(), fit);
    assert!(8 * (1 + 2 * fit) <= UPGRADE_ROOM_BYTES);
}

/// Fix of the review finding on a full log: the events of an upgrade's resolutions use the
/// room the log keeps for upgrades, as its `Upgraded` event does. `MAX_RESOLUTIONS` executed
/// swap deposits, the largest kind, with the widest ids, amounts and accounts, settle in one
/// upgrade on a full log, and the books owe exactly what landed. One resolution more is
/// refused before anything is written.
#[test]
fn fix_an_upgrade_that_settles_the_most_transfers_lands_on_a_full_log() {
    let env = TestEnv::new();
    let manager = MemoryManager::init(SparseMemory::default());
    let mut state = State::init(&manager);
    install(&mut state, &env, Args::Init(init_args())).unwrap();
    widen(&mut state, &env);
    let token = approve_widest(&mut state, &env);
    let deposits: Vec<TransferRecord> = (0..MAX_RESOLUTIONS)
        .map(|_| save_stuck_swap_deposit(&mut state, &env, token))
        .collect();
    assert!(fill_log(&mut state, &env, &manager) > 1_000);
    assert_eq!(
        state.commit(&env, cheap_event(), Changes::default()),
        Err(CommitError::LogFull)
    );
    env.set_caller(WIDEST_CALLER);
    let landed = |deposit: &TransferRecord| resolution(deposit.id.0, true, Some(u128::MAX));
    let resolutions: Vec<TransferResolution> = deposits.iter().map(landed).collect();

    let full = state.log.len();
    let before = Snapshot::of(&state.store).encode();
    let one_more = [resolutions.clone(), vec![landed(&deposits[0])]].concat();
    assert_eq!(
        upgrade(&mut state, &env, widest_upgrade(Some(one_more))),
        Err(UpgradeError::Resolution(ResolveError::TooMany {
            count: MAX_RESOLUTIONS + 1
        }))
    );
    assert_eq!(state.log.len(), full);
    assert_eq!(Snapshot::of(&state.store).encode(), before);

    let upgraded = upgrade(&mut state, &env, widest_upgrade(Some(resolutions))).unwrap();
    assert_eq!(upgraded.event, EventId(full));
    let settled = u64::try_from(MAX_RESOLUTIONS).unwrap();
    assert_eq!(state.log.len(), full + 1 + 2 * settled);
    // Each deposit went back to its wallet as one refund withdrawal that holds all of it, and
    // no balance changed: the books owe exactly what landed.
    let open = state.store.scan_transfers();
    let open_ids: Vec<TransferId> = open.iter().map(|(id, _)| *id).collect();
    assert_eq!(open_ids, upgraded.refunds);
    for (_, record) in &open {
        assert_eq!(record.purpose, Purpose::Refund);
        assert_eq!(
            record.kind,
            TransferKind::Withdrawal {
                to: widest_account()
            }
        );
        assert_eq!(record.in_transit(), Some(WIDEST_AMOUNT));
    }
    assert_eq!(state.store.balance(&widest_account(), token), 0);
    assert_eq!(invariants::check(&state.store), Vec::new());
    // Every event outside an upgrade is still refused.
    assert_eq!(
        state.commit(&env, cheap_event(), Changes::default()),
        Err(CommitError::LogFull)
    );
}
