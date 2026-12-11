use std::time::Duration;

use ic_stable_structures::Memory;
use icrc_ledger_types::icrc1::account::Account as IcrcAccount;
use icrc_ledger_types::icrc1::transfer::TransferError;
use swapic_dex_api_canister::withdraw::WithdrawError;
use swapic_dex_api_canister::{
    Account as WireAccount, PauseSwitch as WirePauseSwitch, WithdrawalStatus,
};
use swapic_dex_core::events::TokenFeeBy;
use swapic_dex_core::journal::{
    deposit_memo, ErrorText, FailCause, LedgerError, TransferKind, DEDUP_WINDOW_NANOS,
};
use swapic_dex_core::types::{LedgerKind, PauseState, TokenId};

use super::*;
use crate::custody::fail_commits;
use crate::custody::heap;
use crate::custody::testkit::*;
use crate::flows::testkit::error_lines;
use crate::guards::in_flight;
use crate::ledger::{CallTimeout, LedgerOutcome};
use crate::memory::{self, WAITING_DEPOSITS};
use crate::state::CommitError;
use crate::testing::{ledger, token_info, user, LedgerCall, TestEnv, TestLedger, DEX, START};

const TIMEOUT: CallTimeout = CallTimeout { seconds: 50 };

fn wire(account: Account) -> WireAccount {
    account_to_wire(&account)
}

/// A deposit call on the DFINITY ledger `ledger(1)`, naming the token's fee, 10.
fn transfer_from_call(
    from: Account,
    amount: u128,
    attempt: u64,
    created_at_time: u64,
) -> LedgerCall {
    LedgerCall::TransferFrom {
        ledger: ledger(1),
        arg: TransferFromArgs {
            spender_subaccount: None,
            from: IcrcAccount {
                owner: from.owner,
                subaccount: from.wire_subaccount(),
            },
            to: IcrcAccount {
                owner: DEX,
                subaccount: None,
            },
            amount: Nat::from(amount),
            fee: Some(Nat::from(10u8)),
            memo: Some(Memo::from(deposit_memo(attempt).to_vec())),
            created_at_time: Some(created_at_time),
        },
        timeout: TIMEOUT,
    }
}

fn on_ledger(kind: LedgerKind) -> (TestCustody, TestEnv, TestLedger, TokenId) {
    let (custody, env, icrc) = setup();
    let token = approve_kind(&env, 1, kind);
    (custody, env, icrc, token)
}

fn start_deposit(custody: &TestCustody, amount: u128) -> Running<DepositResponse> {
    let custody = custody.clone();
    start(async move { custody.deposit(deposit_args(ledger(1), amount)).await })
}

fn waiting_pages() -> u64 {
    memory::with_manager(|manager| manager.get(WAITING_DEPOSITS).size())
}

fn request(token: TokenId, amount: u128, purpose: Purpose) -> DepositRequest {
    DepositRequest {
        token,
        from: alice(),
        amount: NonZeroU128::new(amount).unwrap(),
        purpose,
    }
}

#[test]
fn a_landed_deposit_credits_exactly_the_amount_in_one_commit() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(12));
    let start = log_len();
    let reply = run(custody.deposit(deposit_args(ledger(1), 300))).unwrap();
    let expected = DepositOk {
        credit: Credit {
            account: wire(alice()),
            token: ledger(1),
            amount: Nat::from(300u16),
            balance_after: Nat::from(300u16),
        },
        block_index: Nat::from(12u8),
        event_id: start,
    };
    assert_eq!(reply, expected);
    let deposited = EventKind::Deposited {
        token,
        from: alice(),
        amount: 300,
        memo: deposit_memo(0),
        block_index: 12,
    };
    assert_eq!(events_since(start), vec![deposited]);
    assert_eq!(changes_of(start).balances, vec![(alice(), token, 300)]);
    assert_eq!(
        icrc.calls(),
        vec![transfer_from_call(alice(), 300, 0, START)]
    );
    assert!(waiting().is_empty() && records().is_empty());
    assert!(heap::open_counts().is_empty());
    assert_eq!(in_flight(&user(1)), (0, 0));
    assert_log_reruns();
}

#[test]
fn a_deposit_from_a_subaccount_credits_that_subaccount() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let from = Account::new(user(1), Some([3; 32]));
    fund(&env, from, token, 5);
    icrc.reply_transfer_from(executed_at(1));
    let args = DepositArgs {
        subaccount: Some(vec![3; 32]),
        ..deposit_args(ledger(1), 300)
    };
    let reply = run(custody.deposit(args)).unwrap();
    assert_eq!(reply.credit.account, wire(from));
    assert_eq!(reply.credit.balance_after, Nat::from(305u16));
    assert_eq!(icrc.calls(), vec![transfer_from_call(from, 300, 0, START)]);
    assert_eq!(balance(alice(), token), 0);
}

/// Runs `args` after `prepare`, checks that nothing was saved, not even a waiting call, and
/// that no ledger was called, and returns the error.
fn refused_deposit(prepare: Prepare, args: DepositArgs) -> DepositError {
    fresh(move || {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        prepare(&env, token);
        let before = (dump(), log_len(), in_flight(&user(1)));
        let error = run(custody.deposit(args)).unwrap_err();
        assert_eq!((dump(), log_len(), in_flight(&user(1))), before);
        assert!(icrc.calls().is_empty());
        assert_eq!(with_waiting(|waiting| waiting.next_attempt()), 0);
        error
    })
}

/// What a case does to the canister before its call.
type Prepare = fn(&TestEnv, TokenId);

fn nothing(_: &TestEnv, _: TokenId) {}

fn rejected(error: CommonError) -> DepositError {
    DepositError::Rejected(error)
}

#[test]
fn the_deposit_checks_refuse_before_anything_is_sent() {
    let args = |amount: u128| deposit_args(ledger(1), amount);
    let pause_deposits: Prepare = |env, _| {
        let paused = PauseState {
            deposits: true,
            ..PauseState::default()
        };
        set_paused(env, paused);
    };
    let cases: Vec<(Prepare, DepositArgs, DepositError)> = vec![
        (
            |env, _| env.set_caller(Principal::anonymous()),
            args(1),
            rejected(CommonError::AnonymousCaller),
        ),
        (
            pause_deposits,
            args(1),
            rejected(CommonError::Paused(WirePauseSwitch::Deposits)),
        ),
        (
            nothing,
            deposit_args(ledger(9), 1),
            rejected(CommonError::TokenNotApproved { token: ledger(9) }),
        ),
        (
            |env, token| pause_token(env, token, true),
            args(1),
            rejected(CommonError::TokenPaused { token: ledger(1) }),
        ),
        (
            nothing,
            DepositArgs {
                amount: Nat::from(u128::MAX) + Nat::from(1u8),
                ..args(0)
            },
            rejected(CommonError::AmountTooLarge),
        ),
        (nothing, args(0), rejected(CommonError::AmountZero)),
        (
            nothing,
            DepositArgs {
                subaccount: Some(vec![0; 33]),
                ..args(1)
            },
            rejected(CommonError::InvalidSubaccount),
        ),
        (
            |env, token| fund(env, alice(), token, u128::MAX - 5),
            args(6),
            rejected(CommonError::AmountTooLarge),
        ),
        (
            |env, token| {
                set_limits(env, |limits| limits.max_open_transfers_per_token = 2);
                heap::opened(token);
                heap::opened(token);
            },
            args(1),
            rejected(CommonError::TokenBusy { token: ledger(1) }),
        ),
        (
            |env, _| {
                set_limits(env, |limits| limits.max_in_flight_total = 1);
                let limits = config().limits;
                std::mem::forget(InFlightGuard::new(user(9), &limits).unwrap());
            },
            args(1),
            rejected(CommonError::TooManyInFlight),
        ),
        // The order: the switch, the token, the amount, the subaccount, the credit, the caps.
        (
            pause_deposits,
            deposit_args(ledger(9), 0),
            rejected(CommonError::Paused(WirePauseSwitch::Deposits)),
        ),
        (
            nothing,
            DepositArgs {
                subaccount: Some(vec![0; 2]),
                ..deposit_args(ledger(9), 0)
            },
            rejected(CommonError::TokenNotApproved { token: ledger(9) }),
        ),
        (
            nothing,
            DepositArgs {
                subaccount: Some(vec![0; 2]),
                ..args(0)
            },
            rejected(CommonError::AmountZero),
        ),
        (
            |env, token| {
                fund(env, alice(), token, u128::MAX);
                set_limits(env, |limits| limits.max_open_transfers_per_token = 1);
                heap::opened(token);
            },
            DepositArgs {
                subaccount: Some(vec![0; 2]),
                ..args(1)
            },
            rejected(CommonError::InvalidSubaccount),
        ),
        (
            |env, token| {
                fund(env, alice(), token, u128::MAX);
                set_limits(env, |limits| limits.max_open_transfers_per_token = 1);
                heap::opened(token);
            },
            args(1),
            rejected(CommonError::AmountTooLarge),
        ),
    ];
    for (prepare, args, expected) in cases {
        let shown = format!("{args:?}");
        assert_eq!(refused_deposit(prepare, args), expected, "{shown}");
    }
}

#[test]
fn a_refused_deposit_leaves_no_trace() {
    let (custody, _, icrc, _) = on_ledger(LedgerKind::Dfinity);
    let before = (dump(), log_len());
    let error = TransferFromError::InsufficientAllowance {
        allowance: Nat::from(0u8),
    };
    icrc.reply_transfer_from(refusal(error.clone()));
    let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
    assert_eq!(reply, Err(DepositError::DepositFailed(error)));
    assert_eq!((dump(), log_len()), before, "byte for byte");
    assert!(waiting().is_empty());
    assert!(heap::open_counts().is_empty());
    // Only the attempt number moved on, so the next call has a new memo.
    assert_eq!(with_waiting(|waiting| waiting.next_attempt()), 1);
}

#[test]
fn a_thousand_refused_deposits_grow_nothing() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let refusals = [
        TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        },
        TransferFromError::InsufficientFunds {
            balance: Nat::from(1u8),
        },
        TransferFromError::BadFee {
            expected_fee: Nat::from(3u8),
        },
        TransferFromError::GenericError {
            error_code: Nat::from(1u8),
            message: "x".repeat(5_000),
        },
    ];
    // The first BadFee stores the fee it names; the refusals after it store nothing more.
    icrc.reply_transfer_from(refusal(refusals[2].clone()));
    assert!(run(custody.deposit(deposit_args(ledger(1), 300))).is_err());
    assert_eq!(token_row(token).fee, 3);
    let before = (dump(), log_len(), waiting_pages());
    for round in 0..1_000 {
        let error = refusals[round % refusals.len()].clone();
        icrc.reply_transfer_from(refusal(error));
        let amount = 1 + u128::try_from(round).unwrap();
        let reply = run(custody.deposit(deposit_args(ledger(1), amount)));
        assert!(matches!(reply, Err(DepositError::DepositFailed(_))));
    }
    assert_eq!((dump(), log_len(), waiting_pages()), before);
    assert!(waiting().is_empty());
    assert_eq!(with_waiting(|waiting| waiting.next_attempt()), 1_001);
}

#[test]
fn a_call_that_executed_nothing_saves_nothing() {
    for (kind, outcome) in [
        (LedgerKind::Dfinity, not_run()),
        (LedgerKind::Other, not_run()),
        (LedgerKind::Dfinity, callee_failed()),
    ] {
        fresh(move || {
            let (custody, _, icrc, _) = on_ledger(kind);
            let before = (dump(), log_len());
            icrc.reply_transfer_from(outcome);
            let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
            let Err(DepositError::LedgerCallFailed { message }) = reply else {
                panic!("a call that never ran fails: {reply:?}");
            };
            assert!(!message.is_empty());
            assert_eq!((dump(), log_len()), before);
            assert!(waiting().is_empty());
        });
    }
}

#[test]
fn a_lost_answer_saves_one_journal_record_for_the_timer() {
    for outcome in [lost(), garbled()] {
        fresh(move || {
            let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
            icrc.reply_transfer_from(outcome);
            let start = log_len();
            let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
            assert_eq!(reply, Err(DepositError::DepositPending { transfer_id: 0 }));
            let record = only_record();
            assert_eq!(record.kind, TransferKind::Deposit { from: alice() });
            assert_eq!(
                (record.amount, record.fee, record.memo),
                (300, Some(10), deposit_memo(0))
            );
            assert_eq!(record.state, TransferState::Unknown { since: START });
            assert_eq!((record.attempts, record.any_unknown), (1, true));
            assert_eq!(record.event, EventId(start));
            let events = events_since(start);
            let [EventKind::DepositStarted {
                transfer,
                created_at_time,
                purpose,
                ..
            }] = &events[..]
            else {
                panic!("one DepositStarted event: {events:?}");
            };
            assert_eq!(
                (*transfer, *created_at_time, *purpose),
                (record.id, START, Purpose::Deposit)
            );
            assert!(waiting().is_empty());
            assert_eq!(heap::open_count(token), 1);
            assert_eq!(env.timer_times().len(), 1);
            assert_eq!(balance(alice(), token), 0);
        });
    }
}

#[test]
fn on_other_ledgers_a_lost_deposit_answer_is_saved_stuck() {
    for outcome in [lost(), callee_failed()] {
        fresh(move || {
            let (custody, _, icrc, token) = on_ledger(LedgerKind::Other);
            icrc.reply_transfer_from(outcome);
            let start = log_len();
            let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
            assert_eq!(reply, Err(DepositError::DepositPending { transfer_id: 0 }));
            let record = only_record();
            assert!(matches!(record.state, TransferState::Stuck { .. }));
            assert_eq!(record.fee, Some(10), "the call named the token's fee");
            let events = events_since(start);
            assert_eq!(events.len(), 2);
            assert_eq!(
                events[1],
                EventKind::TransferStuck {
                    transfer: TransferId(0)
                }
            );
            assert_eq!(balance(alice(), token), 0);
        });
    }
    // The marker event is optional: the record is saved either way.
    fresh(|| {
        let (custody, _, icrc, _) = on_ledger(LedgerKind::Other);
        icrc.reply_transfer_from(lost());
        fail_commits(1, 1);
        let start = log_len();
        let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
        assert_eq!(reply, Err(DepositError::DepositPending { transfer_id: 0 }));
        assert_eq!(events_since(start).len(), 1);
        assert!(matches!(only_record().state, TransferState::Stuck { .. }));
    });
}

/// The `icrc2_transfer_from` arguments the ledger received, in order.
fn deposit_args_sent(icrc: &TestLedger) -> Vec<TransferFromArgs> {
    icrc.calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::TransferFrom { arg, .. } => Some(arg),
            _ => None,
        })
        .collect()
}

/// Alice, who holds 1,000 in the DEX, deposits 300 and the answer is lost; then the ledger's
/// fee goes from 10 to 20, which the DEX stores after a withdrawal's BadFee. Returns the
/// deposit's record.
fn lost_deposit_then_fee_change(
    custody: &TestCustody,
    env: &TestEnv,
    icrc: &TestLedger,
    token: TokenId,
) -> TransferRecord {
    fund(env, alice(), token, 1_000);
    icrc.reply_transfer_from(lost());
    run(custody.deposit(deposit_args(ledger(1), 300))).unwrap_err();
    let record = only_record();
    assert_eq!(record.fee, Some(10), "the call named the token's fee");
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(20u8)));
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 100)));
    assert!(matches!(reply, Err(WithdrawError::FeeChanged { .. })));
    assert_eq!(token_row(token).fee, 20);
    record
}

#[test]
fn fix_deposit_resend_after_fee_change_is_never_charged_twice() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let record = lost_deposit_then_fee_change(&custody, &env, &icrc, token);
    // The settle timer's resend names the first call's fee, 10, so it is the identical call.
    // The ledger refuses it with BadFee instead of charging alice a second time, and BadFee
    // after a lost answer proves nothing: the record waits.
    icrc.reply_transfer_from(refusal(TransferFromError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    let sent = deposit_args_sent(&icrc);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert_eq!(sent[1].fee, Some(Nat::from(10u8)));
    let waiting = only_record();
    assert_eq!((waiting.attempts, waiting.fee), (2, Some(10)));
    assert!(matches!(waiting.state, TransferState::Unknown { .. }));
    assert_eq!(balance(alice(), token), 1_000);
    // The first call had executed: once the fee is back, the resend is its Duplicate and
    // alice is credited once.
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(4u8),
    }));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 1_300);
    assert_eq!(deposit_args_sent(&icrc)[2], sent[0]);
    assert_eq!(record.id, waiting.id);
    // A fee that never comes back: after the ledger's 24 hour window the record goes Stuck,
    // for an SNS upgrade to settle, and is never closed without a credit.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        lost_deposit_then_fee_change(&custody, &env, &icrc, token);
        icrc.reply_transfer_from(refusal(TransferFromError::BadFee {
            expected_fee: Nat::from(20u8),
        }));
        env.advance(Duration::from_nanos(DEDUP_WINDOW_NANOS));
        env.run_due_timers();
        assert!(matches!(only_record().state, TransferState::Stuck { .. }));
        assert_eq!(balance(alice(), token), 1_000);
    });
    // A deposit on a ledger of another kind names the token's fee too. Such a ledger is never
    // sent the call twice: a lost answer goes Stuck at once.
    fresh(|| {
        let (custody, _, icrc, _) = on_ledger(LedgerKind::Other);
        icrc.reply_transfer_from(executed_at(1));
        assert!(run(custody.deposit(deposit_args(ledger(1), 300))).is_ok());
        assert_eq!(deposit_args_sent(&icrc)[0].fee, Some(Nat::from(10u8)));
    });
}

/// A deposit refused with BadFee.
fn bad_fee(expected_fee: Nat) -> LedgerOutcome<Nat, TransferFromError> {
    refusal(TransferFromError::BadFee { expected_fee })
}

/// A deposit refused with BadFee stores the fee the ledger names, with no fee read, so the
/// payer's next deposit names it and lands, on every ledger kind. A waiting deposit keeps
/// naming its first fee.
#[test]
fn fix_deposit_bad_fee_stores_the_ledgers_fee() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(lost());
    run(custody.deposit(deposit_args(ledger(1), 300))).unwrap_err();
    assert_eq!(only_record().fee, Some(10));
    // The ledger's fee is now 20: the next deposit, naming 10, is refused and moves nothing.
    icrc.reply_transfer_from(bad_fee(Nat::from(20u8)));
    let start = log_len();
    let reply = run(custody.deposit(deposit_args(ledger(1), 500)));
    let refused = DepositError::DepositFailed(TransferFromError::BadFee {
        expected_fee: Nat::from(20u8),
    });
    assert_eq!(reply, Err(refused));
    let stored = EventKind::TokenFeeUpdated {
        token,
        old_fee: 10,
        new_fee: 20,
        by: TokenFeeBy::Dex,
    };
    assert_eq!(events_since(start), [stored]);
    assert_eq!(token_row(token).fee, 20);
    assert_eq!(balance(alice(), token), 0);
    icrc.reply_transfer_from(executed_at(7));
    assert!(run(custody.deposit(deposit_args(ledger(1), 500))).is_ok());
    assert_eq!(balance(alice(), token), 500);
    // The waiting deposit's resend is its first call again, fee 10, and gets Duplicate.
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(4u8),
    }));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 800);
    let sent = deposit_args_sent(&icrc);
    let fees: Vec<Option<Nat>> = sent.iter().map(|arg| arg.fee.clone()).collect();
    let fee = |fee: u8| Some(Nat::from(fee));
    assert_eq!(fees, [fee(10), fee(10), fee(20), fee(10)]);
    assert_eq!(sent[3], sent[0]);
    assert_eq!(icrc.calls().len(), 4, "no fee read");
    assert_log_reruns();
    // On a ledger of another kind too, as a withdrawal's BadFee refreshes its fee there.
    fresh(|| {
        let (custody, _, icrc, token) = on_ledger(LedgerKind::Other);
        icrc.reply_transfer_from(bad_fee(Nat::from(20u8)));
        let start = log_len();
        let reply = run(custody.deposit(deposit_args(ledger(1), 500)));
        let refused = DepositError::DepositFailed(TransferFromError::BadFee {
            expected_fee: Nat::from(20u8),
        });
        assert_eq!(reply, Err(refused));
        let stored = EventKind::TokenFeeUpdated {
            token,
            old_fee: 10,
            new_fee: 20,
            by: TokenFeeBy::Dex,
        };
        assert_eq!(events_since(start), [stored]);
        icrc.reply_transfer_from(executed_at(7));
        assert!(run(custody.deposit(deposit_args(ledger(1), 500))).is_ok());
        assert_eq!(balance(alice(), token), 500);
        let fees: Vec<Option<Nat>> = deposit_args_sent(&icrc)
            .iter()
            .map(|arg| arg.fee.clone())
            .collect();
        assert_eq!(fees, [Some(Nat::from(10u8)), Some(Nat::from(20u8))]);
        assert_log_reruns();
    });
}

/// A deposit's BadFee stores nothing for a deposit from the token's minting account (a mint,
/// whose fee is not the token's), on either ledger kind. A fee beyond 128 bits makes no
/// answer the DEX can use, as after a fee read: the deposit counts as lost.
#[test]
fn a_deposit_bad_fee_stores_no_fee_for_a_mint_nor_one_beyond_128_bits() {
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        fresh(move || {
            let (custody, env, icrc) = setup();
            let info = TokenInfo {
                minting_account: Some(alice()),
                ledger_kind: kind,
                ..token_info(ledger(1))
            };
            let token = approve_info(&env, info);
            icrc.reply_transfer_from(bad_fee(Nat::from(0u8)));
            let reply = run(custody.deposit(deposit_args(ledger(1), 500)));
            assert!(matches!(reply, Err(DepositError::DepositFailed(_))));
            assert_eq!(token_row(token).fee, 10);
        });
        fresh(move || {
            let (custody, _, icrc, token) = on_ledger(kind);
            icrc.reply_transfer_from(bad_fee(Nat::from(u128::MAX) + Nat::from(1u8)));
            let reply = run(custody.deposit(deposit_args(ledger(1), 500)));
            assert!(matches!(reply, Err(DepositError::DepositPending { .. })));
            assert_eq!(token_row(token).fee, 10);
        });
    }
}

#[test]
fn fix_unsaved_lost_deposit_answer_is_an_internal_error() {
    // The DEX failed to save the answer, a failure of its own, logged. The ledger may have
    // taken the tokens, so the reply is never LedgerCallFailed or Rejected ("nothing moved"):
    // it is DepositNotSaved with no block, and the call waits in the list for the timer.
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(lost());
    fail_commits(0, 1);
    let start = log_len();
    let (reply, lines) = error_lines(|| run(custody.deposit(deposit_args(ledger(1), 300))));
    // The reply carries a stable text only; the log line holds the details.
    let not_saved = DepositError::DepositNotSaved {
        token: ledger(1),
        block_index: None,
        message: "the ledger's answer was lost and could not be saved yet; the settle timer \
                  settles the deposit later"
            .to_string(),
    };
    assert_eq!(reply, Err(not_saved));
    let detail = "the answer of deposit attempt 0 of TokenId(0) was lost and could not be \
                  saved (Commit(LogFull)); the settle timer finds the call later";
    assert_eq!(lines, [detail]);
    assert_eq!(log_len(), start);
    assert!(records().is_empty());
    assert_eq!(waiting().len(), 1);
    assert_eq!(heap::open_count(token), 1);
    // The deposit had landed: the settle timer saves the call and credits it once.
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(3u8),
    }));
    env.advance(Duration::from_secs(120));
    env.run_due_timers();
    assert!(records().is_empty() && waiting().is_empty());
    assert_eq!(balance(alice(), token), 300);
}

#[test]
fn a_duplicate_answer_is_a_landed_deposit() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Other);
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(3u8),
    }));
    let reply = run(custody.deposit(deposit_args(ledger(1), 300))).unwrap();
    assert_eq!(reply.block_index, Nat::from(3u8));
    assert_eq!(balance(alice(), token), 300);
}

#[test]
fn a_refused_time_sends_the_identical_deposit_again_with_a_new_time() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let first = icrc.hold_transfer_from();
    let second = icrc.hold_transfer_from();
    let mut call = start_deposit(&custody, 300);
    env.advance(Duration::from_secs(3));
    let later = env.now();
    first
        .send(refusal(TransferFromError::CreatedInFuture {
            ledger_time: 1,
        }))
        .unwrap();
    assert!(call.poll().is_none());
    let (attempt, entry) = waiting().pop().unwrap();
    assert_eq!(attempt, 0);
    assert_eq!((entry.call.created_at_time, entry.sent_at), (later, later));
    second.send(executed_at(6)).unwrap();
    let reply = call.poll().unwrap().unwrap();
    assert_eq!(reply.block_index, Nat::from(6u8));
    assert_eq!(
        icrc.calls(),
        vec![
            transfer_from_call(alice(), 300, 0, START),
            transfer_from_call(alice(), 300, 0, later)
        ]
    );
    assert_eq!(balance(alice(), token), 300);
    assert!(waiting().is_empty());
}

#[test]
fn hardening_36_every_deposit_carries_its_time_and_its_own_memo() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(1));
    icrc.reply_transfer_from(executed_at(2));
    assert!(run(custody.deposit(deposit_args(ledger(1), 300))).is_ok());
    env.advance(Duration::from_secs(1));
    assert!(run(custody.deposit(deposit_args(ledger(1), 300))).is_ok());
    assert_eq!(
        icrc.calls(),
        vec![
            transfer_from_call(alice(), 300, 0, START),
            transfer_from_call(alice(), 300, 1, START + 1_000_000_000)
        ]
    );
}

#[test]
fn hardening_37_a_landed_deposit_whose_credit_no_longer_fits_is_saved_stuck() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let release = icrc.hold_transfer_from();
    let mut call = start_deposit(&custody, 300);
    // Another credit filled the balance while the call waited.
    fund(&env, alice(), token, u128::MAX - 100);
    let start = log_len();
    release.send(executed_at(21)).unwrap();
    let reply = call.poll().unwrap();
    assert_eq!(reply, Err(DepositError::DepositPending { transfer_id: 0 }));
    let record = only_record();
    assert!(matches!(record.state, TransferState::Stuck { .. }));
    assert_eq!(
        record.last_error,
        Some(LedgerReply::Executed { block_index: 21 }.describe())
    );
    let events = events_since(start);
    assert!(matches!(
        events[0],
        EventKind::DepositStarted {
            reply: LedgerReply::Executed { block_index: 21 },
            ..
        }
    ));
    assert_eq!(
        events[1],
        EventKind::TransferStuck {
            transfer: record.id
        }
    );
    assert_eq!(balance(alice(), token), u128::MAX - 100);
    assert!(waiting().is_empty());
    // A Stuck record that cannot be saved leaves the call waiting.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        let release = icrc.hold_transfer_from();
        let mut call = start_deposit(&custody, 300);
        fund(&env, alice(), token, u128::MAX - 100);
        fail_commits(0, 1);
        release.send(executed_at(21)).unwrap();
        let reply = call.poll().unwrap();
        assert!(matches!(
            reply,
            Err(DepositError::DepositNotSaved { token, block_index, .. })
                if token == ledger(1) && block_index == Some(Nat::from(21u8))
        ));
        assert_eq!(waiting().len(), 1);
    });
    // The settle timer took the call over before its answer came: the reply names the timer's
    // record, which settles the deposit, and the call saves nothing.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        let late = icrc.hold_transfer_from();
        let mut call = start_deposit(&custody, 300);
        let _resend = icrc.hold_transfer_from();
        env.advance(Duration::from_secs(181));
        env.run_due_timers();
        let [record] = &records()[..] else {
            panic!("the timer saved the call as a record");
        };
        fund(&env, alice(), token, u128::MAX - 100);
        let start = log_len();
        late.send(executed_at(21)).unwrap();
        let pending = DepositError::DepositPending {
            transfer_id: record.id.0,
        };
        assert_eq!(call.poll(), Some(Err(pending)));
        assert_eq!(log_len(), start);
        assert_eq!(records().len(), 1);
        assert!(waiting().is_empty());
        assert_eq!(balance(alice(), token), u128::MAX - 100);
    });
}

#[test]
fn a_landed_deposit_that_cannot_be_saved_is_credited_by_the_timer() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(12));
    fail_commits(0, 1);
    let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
    let Err(DepositError::DepositNotSaved {
        token: named,
        block_index,
        message,
    }) = reply
    else {
        panic!("the landed deposit is not saved yet: {reply:?}");
    };
    assert_eq!((named, block_index), (ledger(1), Some(Nat::from(12u8))));
    assert!(message.contains("block 12"), "{message}");
    assert_eq!(waiting().len(), 1);
    assert_eq!(balance(alice(), token), 0);
    // The settle timer finds the call once its answer counts as lost, and its identical
    // resend proves it landed.
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(12u8),
    }));
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    assert_eq!(balance(alice(), token), 300);
    assert!(waiting().is_empty() && records().is_empty());
    let calls = icrc.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1], "the resend is the identical call");
}

#[test]
fn a_trap_after_the_deposit_call_is_recovered_by_the_timer() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let release = icrc.hold_transfer_from();
    let call = start_deposit(&custody, 300);
    assert_eq!(in_flight(&user(1)), (1, 1));
    // The callback traps: ic-cdk drops the call's future, so its guards end.
    drop(call);
    drop(release);
    assert_eq!(in_flight(&user(1)), (0, 0));
    assert_eq!(waiting().len(), 1);
    assert_eq!(heap::open_count(token), 1);
    icrc.reply_transfer_from(executed_at(30));
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    assert_eq!(balance(alice(), token), 300);
    assert!(waiting().is_empty() && records().is_empty());
    assert!(heap::open_counts().is_empty());
}

#[test]
fn deposits_of_one_call_go_out_together_and_are_credited_by_its_commit() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let other = approve(&env, 2);
    let first = icrc.hold_transfer_from();
    icrc.reply_transfer_from(executed_at(5));
    let requests = vec![
        request(token, 300, Purpose::AddLiquidity),
        request(other, 200, Purpose::AddLiquidity),
    ];
    let mut sending = {
        let custody = custody.clone();
        start(async move { custody.deposit_all(requests).await })
    };
    assert_eq!(icrc.calls().len(), 2);
    first.send(executed_at(4)).unwrap();
    let outcomes = sending.poll().unwrap();
    let landed: Vec<LandedDeposit> = outcomes
        .into_iter()
        .map(|outcome| match outcome {
            DepositOutcome::Landed(landed) => landed,
            other => panic!("both landed: {other:?}"),
        })
        .collect();
    assert_eq!(landed[0].block_index(), 4);
    assert_eq!(landed[1].call().amount, 200);
    assert_eq!(landed[1].receipt().memo, deposit_memo(1));
    // Nothing is saved until the operation commits.
    let start = log_len();
    assert_eq!(waiting().len(), 2);
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        for deposit in &landed {
            ops::deposit(&mut overlay, &deposit.receipt()).unwrap();
        }
        overlay.into_changes()
    });
    let kind = EventKind::TransferStuck {
        transfer: TransferId(0),
    };
    custody.commit_operation(kind, changes, landed).unwrap();
    assert_eq!(log_len(), start + 1);
    assert!(waiting().is_empty());
    assert!(heap::open_counts().is_empty());
    assert_eq!(
        (balance(alice(), token), balance(alice(), other)),
        (300, 200)
    );
}

/// Credits every deposit of `landed` in one set of changes by the core credit, as an
/// operation's commit does.
fn credits(landed: &[LandedDeposit]) -> Changes {
    read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        for deposit in landed {
            ops::deposit(&mut overlay, &deposit.receipt()).unwrap();
        }
        overlay.into_changes()
    })
}

fn landed_only(outcomes: Vec<DepositOutcome>) -> Vec<LandedDeposit> {
    outcomes
        .into_iter()
        .map(|outcome| match outcome {
            DepositOutcome::Landed(landed) => landed,
            other => panic!("landed: {other:?}"),
        })
        .collect()
}

fn operation() -> EventKind {
    EventKind::TransferStuck {
        transfer: TransferId(99),
    }
}

/// A second value for the same landed deposit, holding nothing. Only code inside custody can
/// build one: `LandedDeposit` is not `Clone`.
fn twin(landed: &LandedDeposit) -> LandedDeposit {
    LandedDeposit {
        attempt: landed.attempt,
        call: landed.call,
        fee: landed.fee,
        block_index: landed.block_index,
        duplicate: landed.duplicate,
        hold: None,
    }
}

#[test]
fn a_slow_deposit_of_the_same_call_keeps_the_one_that_landed_from_the_timer() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let other = approve(&env, 2);
    // The first deposit lands at once. The second is refused for its time after 120
    // seconds, and its resend is answered 120 seconds later.
    icrc.reply_transfer_from(executed_at(4));
    let slow = icrc.hold_transfer_from();
    let requests = vec![
        request(token, 300, Purpose::Deposit),
        request(other, 200, Purpose::Deposit),
    ];
    let mut sending = {
        let custody = custody.clone();
        start(async move { custody.deposit_all(requests).await })
    };
    env.advance(Duration::from_secs(120));
    let resend = icrc.hold_transfer_from();
    slow.send(refusal(TransferFromError::TooOld)).unwrap();
    assert!(sending.poll().is_none());
    // At 190 seconds the first deposit's call is older than the call timeout plus 60
    // seconds, and its answer is not saved yet. The settle timer must leave it alone.
    env.advance(Duration::from_secs(70));
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(4u8),
    }));
    env.run_due_timers();
    assert_eq!(waiting().len(), 2);
    assert!(records().is_empty());
    resend.send(executed_at(5)).unwrap();
    let landed = landed_only(sending.poll().unwrap());
    custody
        .commit_operation(operation(), credits(&landed), landed)
        .unwrap();
    assert_eq!(
        (balance(alice(), token), balance(alice(), other)),
        (300, 200)
    );
    assert!(waiting().is_empty() && records().is_empty());
    let calls = icrc.calls();
    assert_eq!(calls.len(), 3, "the timer sent nothing: {calls:?}");
}

#[test]
fn a_commit_never_credits_a_deposit_the_timer_took() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let landed = landed_only(run(custody.deposit_all(vec![request(
        token,
        300,
        Purpose::Deposit,
    )])));
    // The call keeps its landed deposit unsaved past the hold's backstop: the settle timer
    // takes the call over and sends it again.
    let resend = icrc.hold_transfer_from();
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    assert_eq!((waiting().len(), records().len()), (0, 1));
    let start = log_len();
    let attempt = landed[0].attempt;
    let unsaved = custody
        .commit_operation(operation(), credits(&landed), landed)
        .unwrap_err();
    assert_eq!(unsaved.error, SaveError::NotWaiting(attempt));
    assert_eq!(
        unsaved.landed.len(),
        1,
        "the deposit comes back to the call"
    );
    assert_eq!(log_len(), start);
    assert_eq!(balance(alice(), token), 0);
    // The resend proves the deposit: the timer credits it, once.
    resend
        .send(refusal(TransferFromError::Duplicate {
            duplicate_of: Nat::from(4u8),
        }))
        .unwrap();
    env.run_started();
    assert_eq!(balance(alice(), token), 300);
    assert!(waiting().is_empty() && records().is_empty());
}

#[test]
fn an_answer_after_the_timer_took_the_call_is_left_to_the_timer() {
    for case in 0..3 {
        fresh(move || {
            let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
            let late = icrc.hold_transfer_from();
            let mut call = start_deposit(&custody, 300);
            // The answer comes after the hold ran out: the settle timer took the call over
            // and sent it again.
            let resend = icrc.hold_transfer_from();
            env.advance(Duration::from_secs(181));
            env.run_due_timers();
            let [record] = &records()[..] else {
                panic!("the timer saved the call as a record");
            };
            let answer = match case {
                0 => executed_at(4),
                1 => refusal(TransferFromError::TooOld),
                _ => refusal(TransferFromError::InsufficientAllowance {
                    allowance: Nat::from(0u8),
                }),
            };
            late.send(answer).unwrap();
            let pending = DepositError::DepositPending {
                transfer_id: record.id.0,
            };
            assert_eq!(call.poll(), Some(Err(pending)), "case {case}");
            assert!(
                waiting().is_empty(),
                "case {case}: no entry is written back"
            );
            assert_eq!(
                icrc.calls().len(),
                2,
                "case {case}: the call sent nothing again"
            );
            assert_eq!(balance(alice(), token), 0);
            if case == 0 {
                resend
                    .send(refusal(TransferFromError::Duplicate {
                        duplicate_of: Nat::from(4u8),
                    }))
                    .unwrap();
                env.run_started();
                assert_eq!(balance(alice(), token), 300);
                assert!(records().is_empty());
            }
        });
    }
}

/// The journal record the deposit call was saved as in the events from `start` on.
fn started_transfer(start: u64) -> TransferId {
    events_since(start)
        .into_iter()
        .find_map(|kind| match kind {
            EventKind::DepositStarted { transfer, .. } => Some(transfer),
            _ => None,
        })
        .expect("a DepositStarted event")
}

#[test]
fn a_deposit_the_timer_settled_already_names_the_timers_transfer() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let late = icrc.hold_transfer_from();
    let start = log_len();
    let mut call = start_deposit(&custody, 300);
    icrc.reply_transfer_from(refusal(TransferFromError::Duplicate {
        duplicate_of: Nat::from(4u8),
    }));
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    assert_eq!(balance(alice(), token), 300);
    assert!(records().is_empty());
    // The call's own answer comes last. The deposit moved, so the reply must not say that
    // nothing did: it names the transfer the timer saved and credited it under.
    late.send(executed_at(4)).unwrap();
    let pending = DepositError::DepositPending {
        transfer_id: started_transfer(start).0,
    };
    assert_eq!(call.poll(), Some(Err(pending)));
    assert_eq!(balance(alice(), token), 300, "credited once");
}

#[test]
fn a_call_saves_its_own_damaged_entry_after_the_timer_ran() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let late = icrc.hold_transfer_from();
    let mut call = start_deposit(&custody, 300);
    let [(attempt, _)] = waiting()[..] else {
        panic!("one call waits");
    };
    with_waiting(|waiting| waiting.put_damaged(attempt));
    // The answer comes after the hold ran out. The timer cannot read the entry, so it
    // leaves it in place for the call, which still has the deposit in memory.
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    assert!(with_waiting(|waiting| waiting.contains(attempt)));
    assert!(records().is_empty());
    late.send(executed_at(4)).unwrap();
    let Some(Ok(saved)) = call.poll() else {
        panic!("the call credits its own deposit");
    };
    assert_eq!(saved.block_index, Nat::from(4u8));
    assert_eq!(balance(alice(), token), 300);
    assert!(with_waiting(|waiting| waiting.is_empty()));
    assert!(heap::open_counts().is_empty());
    assert_log_reruns();
}

#[test]
fn a_refund_sends_back_a_deposit_whose_entry_is_damaged() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let landed = landed_only(run(custody.deposit_all(vec![request(
        token,
        300,
        Purpose::Swap,
    )])));
    with_waiting(|waiting| waiting.put_damaged(landed[0].attempt));
    // Past the hold's backstop the settle timer runs. It cannot read the entry, so it leaves
    // it to the call, which still has the deposit in memory.
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    icrc.reply_transfer(executed_at(5));
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("no"),
    };
    let refunds = run(custody.refund_deposits(Purpose::Swap, reason, landed)).unwrap();
    assert!(refunds.taken.is_empty(), "never named as settled elsewhere");
    assert_eq!(refunds.deliveries.len(), 1);
    assert!(with_waiting(|waiting| waiting.is_empty()));
    assert!(records().is_empty());
    assert!(heap::open_counts().is_empty());
    assert_eq!(balance(alice(), token), 0);
    assert_log_reruns();
}

#[test]
fn a_refusal_after_the_timer_took_the_call_closes_its_unsent_record() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Other);
    let late = icrc.hold_transfer_from();
    let mut call = start_deposit(&custody, 300);
    // The answer comes after the hold ran out: the settle timer took the call over. On this
    // ledger it never sends a call twice, so its record is Stuck at once.
    env.advance(Duration::from_secs(181));
    env.run_due_timers();
    let [record] = &records()[..] else {
        panic!("the timer saved the call as a record");
    };
    assert!(matches!(record.state, TransferState::Stuck { .. }));
    // The refusal answers the only call ever sent with this memo: nothing executed, so the
    // record closes as failed and the caller gets the ledger's own error.
    let start = log_len();
    late.send(refusal(TransferFromError::TemporarilyUnavailable))
        .unwrap();
    assert_eq!(
        call.poll(),
        Some(Err(DepositError::DepositFailed(
            TransferFromError::TemporarilyUnavailable
        )))
    );
    let failed = EventKind::TransferFailed {
        transfer: record.id,
        cause: FailCause::Reply(LedgerReply::Refused(LedgerError::TemporarilyUnavailable)),
    };
    assert_eq!(events_since(start), vec![failed]);
    assert!(records().is_empty() && waiting().is_empty());
    assert!(heap::open_counts().is_empty());
    assert_eq!(icrc.calls().len(), 1, "nothing was sent again");
    assert_log_reruns();
}

#[test]
fn the_same_landed_deposit_is_never_credited_or_refunded_twice() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let mut landed = landed_only(run(custody.deposit_all(vec![request(
        token,
        300,
        Purpose::Swap,
    )])));
    let landed = landed.remove(0);
    let attempt = landed.attempt;
    // `LandedDeposit` is not `Clone`: outside custody no code can copy a landed deposit, as
    // `landed.clone()` does not compile, so each one moves into one save, one refund or a
    // drop. Only code inside custody can build a second value for the same call (`twin`);
    // the runtime check refuses it before anything is written.
    let start = (log_len(), dump());
    let repeated = SaveError::RepeatedDeposit(attempt);
    assert_eq!(
        custody.commit_saving(operation(), Changes::default(), &[attempt, attempt]),
        Err(repeated.clone())
    );
    let both = || vec![twin(&landed), twin(&landed)];
    let unsaved = custody
        .commit_operation(operation(), credits(&both()), both())
        .unwrap_err();
    assert_eq!(unsaved.error, repeated);
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("no"),
    };
    let refused = run(custody.refund_deposits(Purpose::Swap, reason.clone(), both()));
    assert_eq!(refused, Err(repeated));
    assert_eq!((log_len(), dump()), start);
    assert_eq!(waiting().len(), 1);
    // The deposit itself still goes back, once.
    icrc.reply_transfer(executed_at(5));
    let refunds = run(custody.refund_deposits(Purpose::Swap, reason, vec![landed])).unwrap();
    assert_eq!(refunds.deliveries.len(), 1);
    assert!(waiting().is_empty() && records().is_empty());
    assert_eq!(balance(alice(), token), 0);
    assert_log_reruns();
}

#[test]
fn a_refund_leaves_a_deposit_the_timer_took_to_the_timer() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let mut landed = landed_only(run(custody.deposit_all(vec![request(
        token,
        300,
        Purpose::Swap,
    )])));
    env.advance(Duration::from_secs(100));
    icrc.reply_transfer_from(executed_at(5));
    landed.extend(landed_only(run(custody.deposit_all(vec![request(
        token,
        200,
        Purpose::Swap,
    )]))));
    // At 181 seconds only the first deposit's hold has run out: the timer takes it over.
    let _resend = icrc.hold_transfer_from();
    env.advance(Duration::from_secs(81));
    env.run_due_timers();
    let [record] = &records()[..] else {
        panic!("the timer took one call over");
    };
    let taken = record.id;
    icrc.reply_transfer(executed_at(6));
    let start = log_len();
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("the price moved"),
    };
    let receipts: Vec<DepositReceipt> = landed.iter().map(LandedDeposit::receipt).collect();
    let again = twin(&landed[0]);
    let refunds = run(custody.refund_deposits(Purpose::Swap, reason, landed)).unwrap();
    let expected = TakenDeposit {
        deposit: receipts[0],
        transfer: Some(taken),
    };
    assert_eq!(refunds.taken, vec![expected]);
    assert_eq!(refunds.deliveries.len(), 1);
    let EventKind::DepositRefunded { deposits, .. } = &events_since(start)[0] else {
        panic!("one refund event");
    };
    assert_eq!(deposits, &vec![receipts[1]]);
    let sent: Vec<LedgerCall> = icrc
        .calls()
        .into_iter()
        .filter(|call| matches!(call, LedgerCall::Transfer { .. }))
        .collect();
    assert_eq!(sent.len(), 1, "only the second deposit goes back");
    // With every deposit taken, nothing is committed.
    let start = log_len();
    let refunds = run(custody.refund_deposits(
        Purpose::Swap,
        RefundReason::OperationFailed {
            error: ErrorText::new("no"),
        },
        vec![again],
    ))
    .unwrap();
    assert_eq!((refunds.taken.len(), refunds.deliveries.len()), (1, 0));
    assert_eq!(log_len(), start);
}

#[test]
fn landed_deposits_a_call_cannot_use_go_back_to_their_wallets() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    icrc.reply_transfer_from(executed_at(5));
    let requests = vec![
        request(token, 300, Purpose::Swap),
        request(token, 10, Purpose::Swap),
    ];
    let landed: Vec<LandedDeposit> = run(custody.deposit_all(requests))
        .into_iter()
        .filter_map(|outcome| match outcome {
            DepositOutcome::Landed(landed) => Some(landed),
            _ => None,
        })
        .collect();
    icrc.reply_transfer(executed_at(6));
    let start = log_len();
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("the price moved"),
    };
    let receipts: Vec<DepositReceipt> = landed.iter().map(LandedDeposit::receipt).collect();
    let refunds = run(custody.refund_deposits(Purpose::Swap, reason.clone(), landed));
    let Refunds { deliveries, taken } = refunds.unwrap();
    assert!(taken.is_empty());
    let WireDelivery::Wallet(sent) = &deliveries[0] else {
        panic!("the first deposit goes back to its wallet");
    };
    assert_eq!(
        (sent.amount.clone(), sent.fee.clone()),
        (Nat::from(290u16), Nat::from(10u8))
    );
    assert_eq!(
        sent.status,
        WithdrawalStatus::Completed {
            block_index: Nat::from(6u8)
        }
    );
    let expected_credit = credit_view(&alice(), ledger(1), 10, 10);
    assert_eq!(deliveries[1], WireDelivery::DexBalance(expected_credit));
    let refunded = EventKind::DepositRefunded {
        purpose: Purpose::Swap,
        reason,
        refunds: vec![
            Delivery::Wallet {
                transfer: TransferId(0),
                to: alice(),
                token,
                amount: 290,
                fee: 10,
            },
            Delivery::DexBalance {
                account: alice(),
                token,
                amount: 10,
            },
        ],
        deposits: receipts,
    };
    assert_eq!(events_since(start)[0], refunded);
    assert!(waiting().is_empty() && records().is_empty());
    assert_eq!(balance(alice(), token), 10);
    assert_log_reruns();
}

#[test]
fn deposits_stay_in_the_dex_balance_while_withdrawals_are_paused() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let landed = match run(custody.deposit_all(vec![request(token, 300, Purpose::Swap)])).pop() {
        Some(DepositOutcome::Landed(landed)) => landed,
        other => panic!("landed: {other:?}"),
    };
    let paused = PauseState {
        withdrawals: true,
        ..PauseState::default()
    };
    set_paused(&env, paused);
    let reason = RefundReason::OtherDepositFailed {
        token,
        transfer: None,
    };
    let deliveries = run(custody.refund_deposits(Purpose::Swap, reason, vec![landed]))
        .unwrap()
        .deliveries;
    let credit = credit_view(&alice(), ledger(1), 300, 300);
    assert_eq!(deliveries, vec![WireDelivery::DexBalance(credit)]);
    assert_eq!(balance(alice(), token), 300);
    assert!(icrc
        .calls()
        .iter()
        .all(|call| !matches!(call, LedgerCall::Transfer { .. })));
    assert_log_reruns();
}

#[test]
fn a_refund_that_cannot_be_saved_leaves_the_deposits_waiting() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    let outcomes = run(custody.deposit_all(vec![request(token, 300, Purpose::Swap)]));
    let Some(DepositOutcome::Landed(landed)) = outcomes.into_iter().next() else {
        panic!("landed");
    };
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("no"),
    };
    fail_commits(0, 1);
    let refused = run(custody.refund_deposits(Purpose::Swap, reason.clone(), vec![twin(&landed)]));
    assert_eq!(refused, Err(SaveError::Commit(CommitError::LogFull)));
    assert_eq!(waiting().len(), 1);
    let unknown = LandedDeposit {
        call: DepositCall {
            token: TokenId(42),
            ..landed.call
        },
        ..landed
    };
    let refused = run(custody.refund_deposits(Purpose::Swap, reason, vec![unknown]));
    let missing = DepositFailure::Unexpected(Box::new(ops::Unexpected::TokenMissing(TokenId(42))));
    assert_eq!(refused, Err(SaveError::Deposit(missing)));
}

#[test]
fn a_deposit_call_needs_a_token_row_and_an_attempt_number() {
    // Neither is the ledger's failure: both are failures of the DEX itself.
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let outcome = run(custody.deposit_all(vec![request(TokenId(42), 1, Purpose::Deposit)]));
    let no_row = DepositOutcome::Internal {
        message: "the deposit's token TokenId(42) has no row".to_string(),
    };
    assert_eq!(outcome, vec![no_row]);
    with_waiting(|waiting| waiting.set_next_attempt(u64::MAX));
    let outcome = run(custody.deposit_all(vec![request(token, 1, Purpose::Deposit)]));
    let [DepositOutcome::Internal { message }] = &outcome[..] else {
        panic!("no attempt number is left");
    };
    assert_eq!(message, "every deposit attempt number is used");
    let (reply, lines) = error_lines(|| run(custody.deposit(deposit_args(ledger(1), 1))));
    let internal = DepositError::Rejected(CommonError::InternalError {
        message: "internal error".to_string(),
    });
    assert_eq!(reply, Err(internal));
    assert_eq!(
        lines,
        ["internal error: every deposit attempt number is used"]
    );
    assert!(icrc.calls().is_empty());
    assert!(heap::open_counts().is_empty());
}

#[test]
fn fix_reply_balance_after_is_the_committed_balance_of_a_refund() {
    // One deposit goes back to the wallet, the other is at or below the fee and stays. While
    // the withdrawal waits for its ledger another call credits the payer: the credit shows
    // the balance the refund's commit left.
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(executed_at(4));
    icrc.reply_transfer_from(executed_at(5));
    let landed = landed_only(run(custody.deposit_all(vec![
        request(token, 300, Purpose::Swap),
        request(token, 10, Purpose::Swap),
    ])));
    let held = icrc.hold_transfer();
    let reason = RefundReason::OperationFailed {
        error: ErrorText::new("no"),
    };
    let mut call = {
        let custody = custody.clone();
        start(async move { custody.refund_deposits(Purpose::Swap, reason, landed).await })
    };
    assert_eq!(balance(alice(), token), 10);
    fund(&env, alice(), token, 100);
    held.send(executed_at(6)).unwrap();
    let refunds = call.poll().unwrap().unwrap();
    let [WireDelivery::Wallet(_), WireDelivery::DexBalance(credit)] = &refunds.deliveries[..]
    else {
        panic!("a withdrawal and a credit: {:?}", refunds.deliveries);
    };
    assert_eq!(credit, &credit_view(&alice(), ledger(1), 10, 10));
    assert_eq!(balance(alice(), token), 110);
    assert_log_reruns();
}

#[test]
fn a_refund_credit_needs_its_token_row_and_a_delivery_needs_its_view() {
    let (_, _, _, token) = on_ledger(LedgerKind::Dfinity);
    let credit = |token| Delivery::DexBalance {
        account: alice(),
        token,
        amount: 1,
    };
    let refund = |refunds| DepositRefund {
        purpose: Purpose::Swap,
        reason: RefundReason::OtherDepositFailed {
            token,
            transfer: None,
        },
        refunds,
        deposits: Vec::new(),
    };
    let credits = |refund: &DepositRefund| {
        read_state(|state| refund_credits(&Overlay::new(&state.store), refund))
    };
    let unknown = refund(vec![credit(token), credit(TokenId(42))]);
    assert_eq!(credits(&unknown), Err(SaveError::UnknownToken(TokenId(42))));
    let known = refund(vec![credit(token)]);
    let view = credit_view(&alice(), ledger(1), 1, 0);
    assert_eq!(credits(&known), Ok(vec![view]));
    let wallet = Delivery::Wallet {
        transfer: TransferId(0),
        to: alice(),
        token,
        amount: 1,
        fee: 1,
    };
    for delivery in [credit(token), wallet] {
        let view = delivery_view(&delivery, &mut std::iter::empty(), &mut std::iter::empty());
        assert_eq!(view, None);
    }
}

#[test]
fn the_deposit_reply_follows_the_answer_kind() {
    let refused_answer = Answer::Refused {
        error: swapic_dex_core::journal::LedgerError::TooOld,
        original: TransferFromError::TooOld,
    };
    assert_eq!(
        refused(refused_answer),
        DepositOutcome::Refused(TransferFromError::TooOld)
    );
    let unknown = Answer::<TransferFromError>::Unknown {
        message: ErrorText::new("gone"),
    };
    assert_eq!(
        refused(unknown),
        DepositOutcome::CallFailed {
            message: "gone".to_string()
        }
    );
    let landed = LandedDeposit {
        attempt: 0,
        call: DepositCall {
            token: TokenId(0),
            from: bob(),
            amount: 1,
            purpose: Purpose::Deposit,
            memo: deposit_memo(0),
            created_at_time: START,
        },
        fee: None,
        block_index: 77,
        duplicate: false,
        hold: None,
    };
    let DepositError::DepositNotSaved {
        token,
        block_index,
        message,
    } = not_saved(&landed, ledger(3))
    else {
        panic!("a landed deposit not saved yet");
    };
    assert_eq!((token, block_index), (ledger(3), Some(Nat::from(77u8))));
    assert!(message.contains("block 77"));
}
