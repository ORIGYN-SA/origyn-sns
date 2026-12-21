use std::time::Duration;

use icrc_ledger_types::icrc1::account::Account as IcrcAccount;
use icrc_ledger_types::icrc1::transfer::TransferError;
use swapic_dex_api_canister::{Account as WireAccount, PauseSwitch as WirePauseSwitch};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::{
    deposit_memo, memo, DepositCall, ErrorText, Owner, Purpose, TransferKind, TransferRecord,
    TransferState,
};
use swapic_dex_core::store::StoreMut;
use swapic_dex_core::types::{PauseState, TransferId};

use super::*;
use crate::custody::testkit::*;
use crate::custody::{fail_commits, MAX_STUCK_PER_TOKEN, MAX_STUCK_PER_USER};
use crate::flows::testkit::error_lines;
use crate::guards::in_flight;
use crate::ledger::{CallTimeout, LedgerOutcome};
use crate::state::mutate_state;
use crate::testing::{
    ledger, token_info, user, LedgerCall, TestEnv, TestLedger, DEX, GOVERNANCE, START,
};
use swapic_dex_api_canister::deposit::DepositError;

const TIMEOUT: CallTimeout = CallTimeout { seconds: 50 };

/// Alice with 1,000 of the DFINITY token of `ledger(1)`, fee 10, in her DEX balance.
fn funded() -> (TestCustody, TestEnv, TestLedger, TokenId) {
    let (custody, env, icrc) = setup();
    let token = approve(&env, 1);
    fund(&env, alice(), token, 1_000);
    (custody, env, icrc, token)
}

fn wire(account: Account) -> WireAccount {
    account_to_wire(&account)
}

fn transfer_call(to: Account, amount: u128, id: u64, created_at_time: u64) -> LedgerCall {
    LedgerCall::Transfer {
        ledger: ledger(1),
        arg: TransferArg {
            from_subaccount: None,
            to: IcrcAccount {
                owner: to.owner,
                subaccount: to.wire_subaccount(),
            },
            fee: Some(Nat::from(10u8)),
            created_at_time: Some(created_at_time),
            memo: Some(Memo::from(memo(TransferId(id)).to_vec())),
            amount: Nat::from(amount),
        },
        timeout: TIMEOUT,
    }
}

/// Starts alice's withdrawal of `amount` to her own account, run until it waits.
fn start_withdraw(custody: &TestCustody, amount: u128) -> Running<WithdrawResponse> {
    let custody = custody.clone();
    start(async move { custody.withdraw(withdraw_args(ledger(1), amount)).await })
}

#[test]
fn a_withdrawal_lands_exactly_the_amount_and_costs_amount_plus_fee() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(executed_at(77));
    let start = log_len();
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap();
    let expected = WithdrawOk {
        withdrawal: Withdrawal {
            transfer_id: 0,
            to: wire(alice()),
            token: ledger(1),
            amount: Nat::from(500u16),
            fee: Nat::from(10u8),
            status: WithdrawalStatus::Completed {
                block_index: Nat::from(77u8),
            },
        },
        balance_after: Nat::from(490u16),
        event_id: start,
    };
    assert_eq!(reply, expected);
    assert_eq!(balance(alice(), token), 490);
    assert!(records().is_empty());
    assert_eq!(icrc.calls(), vec![transfer_call(alice(), 500, 0, START)]);
    let events = vec![
        EventKind::WithdrawStarted {
            transfer: TransferId(0),
            token,
            from: alice(),
            to: alice(),
            amount: 500,
            fee: 10,
        },
        EventKind::TransferSettled {
            transfer: TransferId(0),
            block_index: 77,
            duplicate: false,
        },
    ];
    assert_eq!(events_since(start), events);
    assert_eq!(changes_of(start).balances, vec![(alice(), token, 490)]);
    assert_eq!(in_flight(&user(1)), (0, 0));
}

#[test]
fn a_withdrawal_pays_from_the_given_subaccount_to_the_given_account() {
    let (custody, env, icrc) = setup();
    let token = approve(&env, 1);
    let from = Account::new(user(1), Some([4; 32]));
    fund(&env, from, token, 1_000);
    let to = Account::new(user(2), Some([5; 32]));
    icrc.reply_transfer(executed_at(1));
    icrc.reply_transfer(executed_at(2));
    let args = WithdrawArgs {
        subaccount: Some(vec![4; 32]),
        to: Some(wire(to)),
        ..withdraw_args(ledger(1), 100)
    };
    let reply = run(custody.withdraw(args)).unwrap();
    assert_eq!(reply.withdrawal.to, wire(to));
    assert_eq!(reply.balance_after, Nat::from(890u16));
    // Without a recipient the tokens go to the paying subaccount itself.
    let own = WithdrawArgs {
        subaccount: Some(vec![4; 32]),
        ..withdraw_args(ledger(1), 100)
    };
    let reply = run(custody.withdraw(own)).unwrap();
    assert_eq!(reply.withdrawal.to, wire(from));
    let calls = icrc.calls();
    assert_eq!(calls[0], transfer_call(to, 100, 0, START));
    assert_eq!(calls[1], transfer_call(from, 100, 1, START));
    assert_eq!(balance(from, token), 780);
    assert_eq!(balance(alice(), token), 0);
}

/// Runs `args` on a funded alice after `prepare`, checks that nothing moved and no ledger
/// was called, and returns the error.
fn refused_withdrawal(prepare: Prepare, args: WithdrawArgs) -> WithdrawError {
    fresh(move || {
        let (custody, env, icrc, token) = funded();
        prepare(&env, token);
        let before = (dump(), log_len(), in_flight(&user(1)));
        let error = run(custody.withdraw(args)).unwrap_err();
        assert_eq!(
            (dump(), log_len(), in_flight(&user(1))),
            before,
            "nothing moved"
        );
        assert!(icrc.calls().is_empty(), "no ledger was called");
        error
    })
}

/// What a case does to the canister before its call.
type Prepare = fn(&TestEnv, TokenId);

fn nothing(_: &TestEnv, _: TokenId) {}

fn rejected(error: CommonError) -> WithdrawError {
    WithdrawError::Rejected(error)
}

#[test]
fn the_withdraw_checks_refuse_before_anything_moves() {
    let args = |amount: u128| withdraw_args(ledger(1), amount);
    let to = |account: Account| WithdrawArgs {
        to: Some(wire(account)),
        ..args(100)
    };
    let anonymous = Account::new(Principal::anonymous(), None);
    let cases: Vec<(Prepare, WithdrawArgs, WithdrawError)> = vec![
        (
            |env, _| env.set_caller(Principal::anonymous()),
            args(100),
            rejected(CommonError::AnonymousCaller),
        ),
        (
            |env, _| {
                let paused = PauseState {
                    withdrawals: true,
                    ..PauseState::default()
                };
                set_paused(env, paused);
            },
            args(100),
            rejected(CommonError::Paused(WirePauseSwitch::Withdrawals)),
        ),
        (
            nothing,
            withdraw_args(ledger(9), 100),
            rejected(CommonError::TokenNotApproved { token: ledger(9) }),
        ),
        (
            |env, token| pause_token(env, token, true),
            args(100),
            rejected(CommonError::TokenPaused { token: ledger(1) }),
        ),
        (
            nothing,
            WithdrawArgs {
                amount: Nat::from(u128::MAX) + Nat::from(1u8),
                ..args(0)
            },
            rejected(CommonError::AmountTooLarge),
        ),
        (nothing, args(0), rejected(CommonError::AmountZero)),
        (
            nothing,
            WithdrawArgs {
                subaccount: Some(vec![1; 31]),
                ..args(100)
            },
            rejected(CommonError::InvalidSubaccount),
        ),
        (
            nothing,
            to(Account::new(user(2), None)).with_to_subaccount(vec![1; 33]),
            rejected(CommonError::InvalidSubaccount),
        ),
        (
            nothing,
            to(anonymous),
            rejected(CommonError::RecipientNotAllowed {
                recipient: wire(anonymous),
            }),
        ),
        (
            nothing,
            to(Account::new(DEX, Some([2; 32]))),
            rejected(CommonError::RecipientNotAllowed {
                recipient: wire(Account::new(DEX, Some([2; 32]))),
            }),
        ),
        (
            nothing,
            args(u128::MAX),
            rejected(CommonError::AmountTooLarge),
        ),
        (
            nothing,
            args(991),
            WithdrawError::InsufficientDexBalance {
                token: ledger(1),
                balance: Nat::from(1_000u16),
                required: Nat::from(1_001u16),
            },
        ),
        (
            |env, token| {
                set_limits(env, |limits| limits.max_open_transfers_per_token = 1);
                crate::custody::heap::opened(crate::custody::heap::Counted::withdrawal(token));
            },
            args(100),
            rejected(CommonError::TokenBusy { token: ledger(1) }),
        ),
        (
            |env, _| {
                set_limits(env, |limits| limits.max_in_flight_per_caller = 1);
                let limits = config().limits;
                std::mem::forget(InFlightGuard::new(user(1), &limits).unwrap());
            },
            args(100),
            rejected(CommonError::TooManyInFlight),
        ),
        // The order: the switch, the token, the amount, the accounts, the balance, the caps.
        (
            |env, _| {
                let paused = PauseState {
                    withdrawals: true,
                    ..PauseState::default()
                };
                set_paused(env, paused);
            },
            withdraw_args(ledger(9), 0),
            rejected(CommonError::Paused(WirePauseSwitch::Withdrawals)),
        ),
        (
            nothing,
            withdraw_args(ledger(9), 0),
            rejected(CommonError::TokenNotApproved { token: ledger(9) }),
        ),
        (
            nothing,
            WithdrawArgs {
                subaccount: Some(vec![1; 3]),
                ..args(0)
            },
            rejected(CommonError::AmountZero),
        ),
        (
            nothing,
            WithdrawArgs {
                subaccount: Some(vec![1; 3]),
                ..to(anonymous)
            },
            rejected(CommonError::InvalidSubaccount),
        ),
        (
            nothing,
            WithdrawArgs {
                amount: Nat::from(5_000u16),
                ..to(anonymous)
            },
            rejected(CommonError::RecipientNotAllowed {
                recipient: wire(anonymous),
            }),
        ),
        (
            |env, token| {
                set_limits(env, |limits| limits.max_open_transfers_per_token = 1);
                crate::custody::heap::opened(crate::custody::heap::Counted::withdrawal(token));
            },
            args(5_000),
            WithdrawError::InsufficientDexBalance {
                token: ledger(1),
                balance: Nat::from(1_000u16),
                required: Nat::from(5_010u16),
            },
        ),
    ];
    for (prepare, args, expected) in cases {
        let shown = format!("{args:?}");
        assert_eq!(refused_withdrawal(prepare, args), expected, "{shown}");
    }
}

trait WithToSubaccount {
    fn with_to_subaccount(self, subaccount: Vec<u8>) -> Self;
}

impl WithToSubaccount for WithdrawArgs {
    fn with_to_subaccount(mut self, subaccount: Vec<u8>) -> Self {
        if let Some(to) = self.to.as_mut() {
            to.subaccount = Some(subaccount);
        }
        self
    }
}

#[test]
fn finding_10_minting_account_refused_for_withdrawals_before_anything_moves() {
    let (custody, env, icrc) = setup();
    let minting = Account::new(user(7), None);
    let token = approve_info(
        &env,
        TokenInfo {
            minting_account: Some(minting),
            ..token_info(ledger(1))
        },
    );
    fund(&env, alice(), token, 1_000);
    let before = (dump(), log_len());
    let args = WithdrawArgs {
        to: Some(wire(minting)),
        ..withdraw_args(ledger(1), 100)
    };
    let error = run(custody.withdraw(args)).unwrap_err();
    let expected = rejected(CommonError::RecipientNotAllowed {
        recipient: wire(minting),
    });
    assert_eq!(error, expected);
    assert_eq!((dump(), log_len()), before);
    assert!(icrc.calls().is_empty());
    // Another subaccount of the minting principal is an ordinary wallet.
    icrc.reply_transfer(executed_at(3));
    let sibling = Account::new(user(7), Some([1; 32]));
    let args = WithdrawArgs {
        to: Some(wire(sibling)),
        ..withdraw_args(ledger(1), 100)
    };
    assert!(run(custody.withdraw(args)).is_ok());
}

#[test]
fn a_lost_answer_is_a_pending_withdrawal_and_the_balance_stays_paid() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(lost());
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    assert_eq!(reply.balance_after, Nat::from(490u16));
    let record = only_record();
    assert_eq!(record.state, TransferState::Unknown { since: START });
    assert_eq!(balance(alice(), token), 490);
}

/// Dustin's finding: a DFINITY ledger writes the block, then awaits the archiving of old
/// blocks before it replies, so a trap after that await rejects a transfer that happened. A
/// CanisterError used to read as "nothing ran" and gave `amount + fee` back, so the payer
/// could withdraw again out of other users' funds. Now it is a lost answer: the balance stays
/// paid and the record waits for the settle timer's identical resend.
#[test]
fn fix_review_a_trapped_dfinity_ledger_leaves_the_withdrawal_pending() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(callee_failed());
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    let record = only_record();
    assert_eq!(record.state, TransferState::Unknown { since: START });
    assert!(record.any_unknown);
    assert_eq!(balance(alice(), token), 490, "nothing credited back");
}

#[test]
fn finding_10_badfee_rereads_fee_and_the_withdraw_reply_names_both_fees() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(0u8),
    }));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(15u8)));
    let error = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap_err();
    let expected = WithdrawError::FeeChanged {
        old_fee: Nat::from(10u8),
        new_fee: Some(Nat::from(15u8)),
    };
    assert_eq!(error, expected);
    assert_eq!(balance(alice(), token), 1_000);
    assert_eq!(token_row(token).fee, 15);
    assert!(records().is_empty());
    // The next withdrawal pays the new fee.
    icrc.reply_transfer(executed_at(4));
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap();
    assert_eq!(reply.withdrawal.fee, Nat::from(15u8));
    assert_eq!(balance(alice(), token), 485);
    let LedgerCall::Transfer { arg, .. } = icrc.calls().pop().unwrap() else {
        panic!("the last call is the withdrawal");
    };
    assert_eq!(arg.fee, Some(Nat::from(15u8)));
}

#[test]
fn a_ledger_refusal_is_returned_unchanged_with_long_text_cut() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(refusal(TransferError::TemporarilyUnavailable));
    let error = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap_err();
    assert_eq!(
        error,
        WithdrawError::WithdrawFailed(TransferError::TemporarilyUnavailable)
    );
    let long = "z".repeat(10_000);
    icrc.reply_transfer(refusal(TransferError::GenericError {
        error_code: Nat::from(9u8),
        message: long,
    }));
    let error = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap_err();
    let WithdrawError::WithdrawFailed(TransferError::GenericError { message, .. }) = error else {
        panic!("the ledger's own error comes back");
    };
    assert_eq!(message.len(), ErrorText::MAX_BYTES);
    assert_eq!(balance(alice(), token), 1_000);
}

#[test]
fn a_call_the_ledger_never_ran_fails_with_the_reject_text() {
    let (custody, _, icrc, token) = funded();
    icrc.reply_transfer(not_run());
    let error = run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap_err();
    let expected = WithdrawError::LedgerCallFailed {
        message: "the ledger's queue is full".to_string(),
    };
    assert_eq!(error, expected);
    assert_eq!(balance(alice(), token), 1_000);
    assert!(records().is_empty());
}

#[test]
fn a_refused_time_sends_the_identical_withdrawal_again_with_a_new_time() {
    let (custody, env, icrc, token) = funded();
    let first = icrc.hold_transfer();
    icrc.reply_transfer(executed_at(5));
    let mut call = start_withdraw(&custody, 500);
    env.advance(Duration::from_secs(2));
    first.send(refusal(TransferError::TooOld)).unwrap();
    let reply = call.poll().unwrap().unwrap();
    assert_eq!(
        reply.withdrawal.status,
        WithdrawalStatus::Completed {
            block_index: Nat::from(5u8)
        }
    );
    let later = START + 2_000_000_000;
    assert_eq!(
        icrc.calls(),
        vec![
            transfer_call(alice(), 500, 0, START),
            transfer_call(alice(), 500, 0, later)
        ]
    );
    assert_eq!(balance(alice(), token), 490);
}

#[test]
fn fix_reply_balance_after_is_the_committed_balance() {
    // Another call credits the payer while the withdrawal waits for its ledger: the reply
    // shows the balance the withdrawal's own commit left, not the balance at reply time.
    let (custody, env, icrc, token) = funded();
    let held = icrc.hold_transfer();
    let mut call = start_withdraw(&custody, 500);
    assert_eq!(balance(alice(), token), 490);
    fund(&env, alice(), token, 300);
    held.send(executed_at(7)).unwrap();
    let ok = call.poll().unwrap().unwrap();
    assert_eq!(ok.balance_after, Nat::from(490u16));
    assert_eq!(balance(alice(), token), 790);
    assert_log_reruns();
}

#[test]
fn fix_withdraw_commit_failure_is_an_internal_error() {
    // No ledger call failed: the DEX could not save the withdrawal, so it calls nothing and
    // replies a logged InternalError.
    let (custody, _, icrc, token) = funded();
    fail_commits(0, 1);
    let (error, lines) =
        error_lines(|| run(custody.withdraw(withdraw_args(ledger(1), 500))).unwrap_err());
    // The reply carries the stable text only; the log line holds the details.
    let internal = WithdrawError::Rejected(CommonError::InternalError {
        message: "internal error".to_string(),
    });
    assert_eq!(error, internal);
    let detail = "the withdrawal could not be saved, nothing moved: Commit(LogFull)";
    assert_eq!(lines, [format!("internal error: {detail}")]);
    assert!(icrc.calls().is_empty());
    assert_eq!(balance(alice(), token), 1_000);
    assert!(records().is_empty());
    assert_eq!(in_flight(&user(1)), (0, 0));
}

#[test]
fn the_outstanding_call_cap_refuses_a_call_beyond_max_in_flight() {
    let (custody, env, icrc, token) = funded();
    fund(&env, bob(), token, 1_000);
    set_limits(&env, |limits| {
        limits.max_in_flight_per_caller = 2;
        limits.max_in_flight_total = 3;
    });
    let held: Vec<_> = (0..3).map(|_| icrc.hold_transfer()).collect();
    let mut first = start_withdraw(&custody, 100);
    let mut second = start_withdraw(&custody, 100);
    assert_eq!(in_flight(&user(1)), (2, 2));
    let third = run(custody.withdraw(withdraw_args(ledger(1), 100))).unwrap_err();
    assert_eq!(third, rejected(CommonError::TooManyInFlight));
    env.set_caller(user(2));
    let mut bobs = start_withdraw(&custody, 100);
    assert_eq!(in_flight(&user(2)), (1, 3));
    let over_total = run(custody.withdraw(withdraw_args(ledger(1), 100))).unwrap_err();
    assert_eq!(over_total, rejected(CommonError::TooManyInFlight));
    for release in held {
        release.send(executed_at(1)).unwrap();
    }
    assert!(first.poll().unwrap().is_ok());
    assert!(second.poll().unwrap().is_ok());
    assert!(bobs.poll().unwrap().is_ok());
    assert_eq!(in_flight(&user(1)), (0, 0));
    assert_eq!(balance(alice(), token), 1_000 - 220);
}

#[test]
fn a_token_with_too_many_open_transfers_is_busy_until_one_closes() {
    let (custody, env, icrc, token) = funded();
    set_limits(&env, |limits| limits.max_open_transfers_per_token = 1);
    let release = icrc.hold_transfer();
    let mut first = start_withdraw(&custody, 100);
    let busy = run(custody.withdraw(withdraw_args(ledger(1), 100))).unwrap_err();
    assert_eq!(busy, rejected(CommonError::TokenBusy { token: ledger(1) }));
    release.send(executed_at(1)).unwrap();
    assert!(first.poll().unwrap().is_ok());
    icrc.reply_transfer(executed_at(2));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    assert_eq!(balance(alice(), token), 780);
}

#[test]
fn hardening_36_every_withdrawal_carries_its_time_and_its_own_memo() {
    let (custody, env, icrc, _) = funded();
    icrc.reply_transfer(executed_at(1));
    icrc.reply_transfer(executed_at(2));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    env.advance(Duration::from_secs(1));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    let args: Vec<TransferArg> = icrc
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::Transfer { arg, .. } => Some(arg),
            _ => None,
        })
        .collect();
    assert_eq!(args.len(), 2);
    assert_eq!(args[0].created_at_time, Some(START));
    assert_eq!(args[1].created_at_time, Some(START + 1_000_000_000));
    assert_ne!(
        args[0].memo, args[1].memo,
        "two equal withdrawals differ by memo"
    );
    assert!(args
        .iter()
        .all(|arg| arg.memo.is_some() && arg.fee.is_some()));
}

#[test]
fn a_record_another_call_holds_or_that_is_no_withdrawal_is_left_pending() {
    let (custody, _, icrc, token) = funded();
    let release = icrc.hold_transfer();
    let mut running = start_withdraw(&custody, 100);
    let record = only_record();
    let status = run(custody.send_withdrawal(record, &token_row(token)));
    assert_eq!(status, WithdrawalStatus::Pending);
    assert_eq!(icrc.calls().len(), 1, "no second call for a held record");
    release.send(executed_at(1)).unwrap();
    assert!(running.poll().unwrap().is_ok());
    let call = DepositCall {
        token,
        from: alice(),
        amount: 5,
        purpose: Purpose::Deposit,
        memo: deposit_memo(0),
        created_at_time: START,
    };
    let deposit = call.record(TransferId(50), EventId(0));
    let status = run(custody.send_withdrawal(deposit.clone(), &token_row(token)));
    assert_eq!(status, WithdrawalStatus::Pending);
    assert_eq!(icrc.calls().len(), 1);
    let view = withdrawal_view(&deposit, ledger(1), WithdrawalStatus::Pending);
    assert_eq!(view.to, wire(alice()));
    assert_eq!(view.fee, Nat::from(0u8));
}

#[test]
fn committed_withdrawals_go_out_together_and_report_in_order() {
    let (custody, _, icrc, token) = funded();
    let event = custody.next_event();
    let withdrawal = |to: Account, amount: u128| NewWithdrawal {
        token,
        to,
        owner: Owner::Account(alice()),
        amounts: WithdrawalAmounts { amount, fee: 10 },
        purpose: Purpose::Withdraw,
    };
    let (changes, records) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.sub_balance(&alice(), token, 320).unwrap();
        let first = add_withdrawal(&mut overlay, &withdrawal(bob(), 100), event, START).unwrap();
        let second = add_withdrawal(&mut overlay, &withdrawal(alice(), 200), event, START).unwrap();
        (overlay.into_changes(), vec![first, second])
    });
    let kind = EventKind::TransferStuck {
        transfer: records[0].id,
    };
    custody.commit(kind, changes).unwrap();
    let first = icrc.hold_transfer();
    icrc.reply_transfer(refusal(TransferError::TemporarilyUnavailable));
    let sends = records
        .iter()
        .map(|record| (record.clone(), token_row(token)))
        .collect();
    let mut sending = {
        let custody = custody.clone();
        start(async move { custody.send_withdrawals(sends).await })
    };
    assert_eq!(icrc.calls().len(), 2, "both calls go out before any answer");
    first.send(executed_at(8)).unwrap();
    let views = sending.poll().unwrap();
    assert_eq!(views.len(), 2);
    assert_eq!(
        views[0].status,
        WithdrawalStatus::Completed {
            block_index: Nat::from(8u8)
        }
    );
    assert_eq!(views[0].to, wire(bob()));
    assert_eq!(
        views[1].status,
        WithdrawalStatus::Failed(TransferError::TemporarilyUnavailable)
    );
    assert_eq!(balance(alice(), token), 1_000 - 110);
}

#[test]
fn a_withdrawal_record_needs_an_amount_whose_total_fits() {
    let (_, env, _) = setup();
    let token = approve(&env, 1);
    let withdrawal = |amount: u128, fee: u128| NewWithdrawal {
        token,
        to: bob(),
        owner: Owner::Account(alice()),
        amounts: WithdrawalAmounts { amount, fee },
        purpose: Purpose::Withdraw,
    };
    read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        assert_eq!(
            add_withdrawal(&mut overlay, &withdrawal(0, 10), EventId(0), START),
            Err(SaveError::Journal(JournalError::ZeroAmount))
        );
        assert_eq!(
            add_withdrawal(&mut overlay, &withdrawal(u128::MAX, 1), EventId(0), START),
            Err(SaveError::Journal(JournalError::AmountTooLarge {
                amount: u128::MAX,
                fee: 1
            }))
        );
    });
}

/// A user has at most `MAX_STUCK_PER_USER`, 32, Stuck records of a token. Stuck records hold
/// no place in the token's room, so this cap is what bounds them: at 32, alice's new
/// transfers of the token are refused at once with nothing written, while bob's still start,
/// and so do alice's transfers of another token. An upgrade counts them again.
#[test]
fn fix_review_a_user_has_at_most_32_stuck_records_of_a_token() {
    let (custody, env, icrc) = setup();
    let token = approve_other(&env, 1);
    let other = approve(&env, 2);
    fund(&env, alice(), token, 1_000);
    fund(&env, alice(), other, 1_000);
    fund(&env, bob(), token, 1_000);
    assert_eq!(MAX_STUCK_PER_USER, 32);
    for count in 1..=32 {
        icrc.reply_transfer(lost());
        let reply = run(custody.withdraw(withdraw_args(ledger(1), 1))).unwrap();
        assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
        assert_eq!(heap::stuck(alice().owner, token), count);
        reopen(ledger(1));
    }
    assert_eq!(heap::used_room(token), 0);
    let capped = CommonError::TooManyStuckTransfers {
        token: ledger(1),
        max: 32,
    };
    let before = (dump(), log_len());
    let withdraw = |byte| run(custody.withdraw(withdraw_args(ledger(byte), 1)));
    assert_eq!(withdraw(1), Err(WithdrawError::Rejected(capped.clone())));
    let deposit = run(custody.deposit(deposit_args(ledger(1), 300)));
    assert_eq!(deposit, Err(DepositError::Rejected(capped.clone())));
    assert_eq!(
        (dump(), log_len()),
        before,
        "a refused call commits nothing"
    );
    assert_eq!(icrc.calls().len(), 32);
    heap::reset();
    custody.restore(Vec::new());
    assert_eq!(
        heap::stuck(alice().owner, token),
        32,
        "an upgrade counts them again"
    );
    assert_eq!(withdraw(1), Err(WithdrawError::Rejected(capped)));
    icrc.reply_transfer(executed_at(1));
    assert!(withdraw(2).is_ok(), "another token is not held back");
    env.set_caller(bob().owner);
    icrc.reply_transfer(executed_at(2));
    assert!(withdraw(1).is_ok(), "other users are not held back");
}

/// The first id of the records
/// `fix_review_a_token_at_10000_stuck_records_refuses_deposits_and_admits_withdrawals` writes,
/// far above any id a call of the test allocates.
const WRITTEN: u64 = 1_000_000;

/// A Stuck deposit of 5 of `token` by `payer`, saved as journal record `id`.
fn stuck_deposit(token: TokenId, id: u64, payer: Principal) -> TransferRecord {
    let call = DepositCall {
        token,
        from: Account::new(payer, None),
        amount: 5,
        purpose: Purpose::Deposit,
        memo: deposit_memo(id),
        created_at_time: START,
    };
    call.record(TransferId(id), EventId(0))
        .after_stuck(None, START)
}

/// A token's cap of `MAX_STUCK_PER_TOKEN`, 10,000, Stuck records in all, whoever's they are,
/// holds back only new deposits: principals cost nothing, so the cap per user alone does not
/// bound what free deposits leave, but a holder must always be able to take its tokens out.
/// The test writes 9,999 Stuck records straight into the journal, as an upgrade finds them:
/// 32 of carol's, a protocol fee collection and 9,966 of as many other users. An upgrade
/// counts them; Stuck records keep no settle run going. At 9,999 calls still start (carol, at
/// her own cap, excepted): dave's withdrawal starts and waits. Alice's withdrawal, whose
/// answer is lost, makes the 10,000th. From then on every user's new deposit of the token is
/// refused at once with nothing written and no ledger call, while their withdrawals still
/// start; carol is told her own cap first, on both. Dave's call makes the 10,001st and
/// nothing changes. Another token and the executors of SNS governance go on. An upgrade
/// counts all 10,001 again, and one settle run over them sends nothing and stops. Restore and
/// each run read each record at most once (see `counts` and `any_record_to_settle`).
#[test]
fn fix_review_a_token_at_10000_stuck_records_refuses_deposits_and_admits_withdrawals() {
    let (custody, env, icrc) = setup();
    let token = approve_other(&env, 1);
    let other = approve(&env, 2);
    assert_eq!(MAX_STUCK_PER_TOKEN, 10_000);
    let (carol, dave) = (user(3), user(4));
    for owner in [alice().owner, bob().owner, carol, dave, user(5)] {
        fund(&env, Account::new(owner, None), token, 1_000);
    }
    fund(&env, bob(), other, 1_000);
    mutate_state(|state| {
        for n in 0..9_999u64 {
            let id = WRITTEN + n;
            let record = match n {
                0..32 => stuck_deposit(token, id, carol),
                32 => TransferRecord {
                    kind: TransferKind::Withdrawal { to: alice() },
                    owner: Owner::Protocol,
                    ..stuck_deposit(token, id, carol)
                },
                _ => stuck_deposit(token, id, Principal::from_slice(&n.to_be_bytes())),
            };
            state.store.write_transfer(TransferId(id), Some(record));
        }
    });
    heap::reset();
    custody.restore(Vec::new());
    assert_eq!(heap::stuck_in_token(token), 9_999);
    assert_eq!(heap::stuck(carol, token), 32);
    assert!(
        env.timer_times().is_empty(),
        "Stuck records keep no run going"
    );
    let capped = |max| CommonError::TooManyStuckTransfers {
        token: ledger(1),
        max,
    };
    let withdraw = |caller, byte| {
        env.set_caller(caller);
        run(custody.withdraw(withdraw_args(ledger(byte), 1)))
    };
    let deposit = |caller| {
        env.set_caller(caller);
        run(custody.deposit(deposit_args(ledger(1), 300)))
    };
    assert_eq!(withdraw(carol, 1), Err(WithdrawError::Rejected(capped(32))));
    let dave_answer = icrc.hold_transfer();
    env.set_caller(dave);
    let mut dave_call = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 1)).await })
    };
    assert!(dave_call.poll().is_none(), "dave's call waits");
    icrc.reply_transfer(lost());
    let reply = withdraw(alice().owner, 1).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    reopen(ledger(1));
    assert_eq!(heap::stuck_in_token(token), 10_000);
    let calls = icrc.calls().len();
    let before = (dump(), log_len());
    for caller in [bob().owner, alice().owner, user(5)] {
        assert_eq!(deposit(caller), Err(DepositError::Rejected(capped(10_000))));
    }
    assert_eq!(
        deposit(carol),
        Err(DepositError::Rejected(capped(32))),
        "hers first"
    );
    assert_eq!(withdraw(carol, 1), Err(WithdrawError::Rejected(capped(32))));
    assert_eq!(
        (dump(), log_len()),
        before,
        "a refused call commits nothing"
    );
    assert_eq!(icrc.calls().len(), calls, "and calls no ledger");
    for (block, caller) in [bob().owner, alice().owner, user(5)]
        .into_iter()
        .enumerate()
    {
        icrc.reply_transfer(executed_at(block as u128 + 10));
        let reply = withdraw(caller, 1).unwrap();
        assert_eq!(
            reply.withdrawal.status,
            WithdrawalStatus::Completed {
                block_index: Nat::from(block + 10)
            },
            "a withdrawal still starts at the token's cap"
        );
    }
    dave_answer.send(lost()).unwrap();
    let reply = dave_call.poll().unwrap().unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    reopen(ledger(1));
    assert_eq!(heap::stuck_in_token(token), 10_001);
    assert_eq!(
        deposit(bob().owner),
        Err(DepositError::Rejected(capped(10_000)))
    );
    icrc.reply_transfer(executed_at(1));
    assert!(withdraw(bob().owner, 2).is_ok(), "another token goes on");
    assert!(custody.admit_sns(GOVERNANCE, &[(token, ledger(1))]).is_ok());
    heap::reset();
    custody.restore(Vec::new());
    assert_eq!(heap::stuck_in_token(token), 10_001, "an upgrade counts all");
    let users = [carol, alice().owner, dave, bob().owner];
    let counted = users.map(|owner| heap::stuck(owner, token));
    assert_eq!(counted, [32, 1, 1, 0]);
    assert_eq!(
        deposit(bob().owner),
        Err(DepositError::Rejected(capped(10_000)))
    );
    assert_eq!(withdraw(carol, 1), Err(WithdrawError::Rejected(capped(32))));
    icrc.reply_transfer(executed_at(2));
    assert!(withdraw(bob().owner, 1).is_ok(), "and so does a withdrawal");
    let calls = icrc.calls().len();
    custody.ensure_timer();
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    assert_eq!(icrc.calls().len(), calls, "a run sends no Stuck record");
    assert!(env.timer_times().is_empty());
}
