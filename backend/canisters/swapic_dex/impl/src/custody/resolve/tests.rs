use candid::Nat;
use swapic_dex_api_canister::{Args, UpgradeArgs};
use swapic_dex_core::events::{Delivery, RefundReason};
use swapic_dex_core::journal::{
    deposit_memo, DepositCall, ErrorText, LedgerReply, Owner, Purpose, RecordStart, TransferKind,
    WithdrawalAmounts,
};
use swapic_dex_core::ops::{self, Commit, WithdrawStart};
use swapic_dex_core::store::Overlay;
use swapic_dex_core::types::{Account, EventId, TokenId};

use super::*;
use crate::custody::testkit::*;
use crate::lifecycle::{upgrade, UpgradeError, Upgraded};
use crate::state::{mutate_state, read_state};
use crate::testing::{LedgerCall, DEX, START};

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
    let too_many: Vec<_> = (0..=100)
        .map(|_| resolution(stuck_id, false, None))
        .collect();
    let huge = TransferResolution {
        block_index: Some(Nat::from(u128::MAX) + Nat::from(1u8)),
        ..resolution(stuck_id, true, None)
    };
    let cases = [
        (too_many, ResolveError::TooMany { count: 101 }),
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
    assert_eq!(MAX_RESOLUTIONS, 100);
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
