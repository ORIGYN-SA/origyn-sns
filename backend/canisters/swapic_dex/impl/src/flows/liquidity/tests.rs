use std::time::Duration;

use alloy_primitives::aliases::U160;
use alloy_primitives::U256;
use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::{Credit, Withdrawal, WithdrawalStatus};
use swapic_dex_core::events::{FeesCollected, LiquidityRemoved};
use swapic_dex_core::math::liquidity_amounts::get_liquidity_for_amounts;
use swapic_dex_core::math::sqrt_price_math::{get_amount0_delta, get_amount1_delta};
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::types::{Account, LedgerKind, Limits, PauseSwitch, PositionId, TokenInfo};

use super::*;
use crate::custody::{fail_commits, used_room, with_waiting};
use crate::flows::testkit::wallet;
use crate::flows::testkit::*;
use crate::testing::{ledger, token_info, user, LedgerCall};
use crate::wire::account_to_wire;

fn nat(value: u128) -> Nat {
    Nat::from(value)
}

fn amount(value: &Nat) -> u128 {
    u128::try_from(&value.0).unwrap()
}

fn credit(account: Account, byte: u8, amount: u128, balance_after: u128) -> WireDelivery {
    WireDelivery::DexBalance(Credit {
        account: account_to_wire(&account),
        token: ledger(byte),
        amount: nat(amount),
        balance_after: nat(balance_after),
    })
}

fn withdrawal(
    to: Account,
    transfer_id: u64,
    byte: u8,
    amount: u128,
    fee: u128,
    block: u128,
) -> WireDelivery {
    WireDelivery::Wallet(Withdrawal {
        transfer_id,
        to: account_to_wire(&to),
        token: ledger(byte),
        amount: nat(amount),
        fee: nat(fee),
        status: WithdrawalStatus::Completed {
            block_index: nat(block),
        },
    })
}

fn open_now(market: &Market, args: &OpenPositionArgs) -> AddLiquidityResponse {
    run(open_position(&market.custody, args))
}

fn added_events(start: u64) -> Vec<LiquidityAdded> {
    events_since(start)
        .into_iter()
        .filter_map(|kind| match kind {
            EventKind::LiquidityAdded(added) => Some(*added),
            _ => None,
        })
        .collect()
}

fn refund_reasons(start: u64) -> Vec<RefundReason> {
    events_since(start)
        .into_iter()
        .filter_map(|kind| match kind {
            EventKind::DepositRefunded { reason, .. } => Some(reason),
            _ => None,
        })
        .collect()
}

#[test]
fn an_open_position_from_the_dex_balance_calls_no_ledger() {
    let market = market();
    let [token1, token2, ..] = market.tokens;
    fund(&market.env, alice(), token1, 10_000);
    fund(&market.env, alice(), token2, 10_000);
    let start = log_len();
    let ok = open_now(&market, &open_args((1, 2), 1_000, 1_000, dex_balance())).unwrap();
    let [added] = &added_events(start)[..] else {
        panic!("one LiquidityAdded event");
    };
    assert_eq!(
        ok,
        AddLiquidityOk {
            position_id: 4,
            liquidity_added: nat(added.liquidity_added),
            liquidity: nat(added.liquidity_added),
            amount0: nat(added.amount0),
            amount1: nat(added.amount1),
            tokens_owed0: nat(0),
            tokens_owed1: nat(0),
            refunds: Vec::new(),
            event_id: start,
        }
    );
    assert!(added.amount0 <= 1_000 && added.amount0 > 990);
    assert_eq!(
        (added.desired.amount0, added.desired.amount1),
        (1_000, 1_000)
    );
    assert!(added.deposits.is_empty() && added.opened);
    assert_eq!(balance(alice(), token1), 10_000 - added.amount0);
    assert_eq!(balance(alice(), token2), 10_000 - added.amount1);
    assert!(market.icrc.calls().is_empty());
    assert_books();
}

#[test]
fn an_open_position_from_the_wallet_deposits_both_and_returns_the_unused() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(executed_at(6));
    market.icrc.reply_transfer(executed_at(7));
    let start = log_len();
    let ok = open_now(&market, &open_args((1, 2), 1_000, 5_000, wallet())).unwrap();
    let [added] = &added_events(start)[..] else {
        panic!("one LiquidityAdded event");
    };
    let blocks: Vec<_> = added
        .deposits
        .iter()
        .map(|deposit| (deposit.amount, deposit.block_index))
        .collect();
    assert_eq!(blocks, [(1_000, 5), (5_000, 6)]);
    let unused0 = 1_000 - added.amount0;
    let unused1 = 5_000 - added.amount1;
    assert!(unused0 <= 10, "token0 limits the liquidity");
    let mut expected = Vec::new();
    if unused0 > 0 {
        expected.push(credit(alice(), 1, unused0, unused0));
    }
    expected.push(withdrawal(alice(), 0, 2, unused1 - 10, 10, 7));
    assert_eq!(ok.refunds, expected);
    assert_eq!(balance(alice(), market.tokens[1]), 0);
    assert!(records().is_empty() && waiting() == 0);
    assert_books();
}

#[test]
fn finding_c6_zero_liquidity_rejected_before_pull() {
    let market = market();
    let empty = open_args((1, 2), 0, 0, wallet());
    assert_eq!(
        open_now(&market, &empty),
        Err(AddLiquidityError::Rejected(LiquidityFailure::ZeroLiquidity))
    );
    // A range above the price takes token0 only: token1 alone buys no liquidity there.
    let above = OpenPositionArgs {
        tick_lower: 600,
        tick_upper: 1_200,
        ..open_args((1, 2), 0, 1_000, wallet())
    };
    assert_eq!(
        open_now(&market, &above),
        Err(AddLiquidityError::Rejected(LiquidityFailure::ZeroLiquidity))
    );
    assert!(market.icrc.calls().is_empty(), "no deposit was made");
}

#[test]
fn a_refused_deposit_sends_the_landed_one_back() {
    let market = market();
    let error = TransferFromError::InsufficientFunds { balance: nat(3) };
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(refusal(error.clone()));
    market.icrc.reply_transfer(executed_at(6));
    let start = log_len();
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    assert_eq!(
        reply,
        Err(AddLiquidityError::DepositFailed {
            token: ledger(2),
            error,
            refunds: vec![withdrawal(alice(), 0, 1, 990, 10, 6)],
        })
    );
    assert_eq!(
        refund_reasons(start),
        [RefundReason::OtherDepositFailed {
            token: market.tokens[1],
            transfer: None
        }]
    );
    assert!(added_events(start).is_empty());
    assert_books();
}

#[test]
fn a_lost_deposit_answer_sends_the_landed_one_back_and_replies_pending() {
    let market = market();
    market.icrc.reply_transfer_from(lost());
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer(executed_at(6));
    let start = log_len();
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    let lost_record = records()
        .into_iter()
        .find(|record| record.token == market.tokens[0])
        .unwrap();
    assert_eq!(
        reply,
        Err(AddLiquidityError::DepositPending {
            transfer_ids: vec![lost_record.id.0],
            refunds: vec![withdrawal(alice(), 1, 2, 990, 10, 6)],
            error: None,
        })
    );
    assert_eq!(
        refund_reasons(start),
        [RefundReason::OtherDepositFailed {
            token: market.tokens[0],
            transfer: Some(lost_record.id)
        }]
    );
    assert_books();
}

#[test]
fn a_deposit_whose_ledger_cannot_be_called_sends_the_landed_one_back() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(not_run());
    market.icrc.reply_transfer(executed_at(6));
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    let Err(AddLiquidityError::LedgerCallFailed { token, refunds, .. }) = reply else {
        panic!("the ledger could not be called: {reply:?}");
    };
    assert_eq!(token, ledger(2));
    assert_eq!(refunds, [withdrawal(alice(), 0, 1, 990, 10, 6)]);
    assert_books();
}

/// An add from `payer`'s wallet whose first deposit lands at block 5 and whose second
/// deposit's answer is lost and cannot be saved, a failure of the DEX itself. Those tokens
/// may land, so the reply is never Rejected ("nothing moved"): the landed deposit goes back
/// first, then the reply is DepositPending with no record for the unsaved answer and a logged
/// InternalError.
fn unsaved_answer_after_one_landed(
    market: &Market,
    payer: Account,
    add: impl FnOnce() -> AddLiquidityResponse,
) {
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(lost());
    market.icrc.reply_transfer(executed_at(6));
    fail_commits(0, 1);
    let start = log_len();
    let (reply, lines) = error_lines(add);
    let internal = LiquidityFailure::InternalError {
        message: "internal error".to_string(),
    };
    let returned = withdrawal(payer, 0, 1, 990, 10, 6);
    let pending = AddLiquidityError::DepositPending {
        transfer_ids: Vec::new(),
        refunds: vec![returned.clone()],
        error: Some(Box::new(internal)),
    };
    assert_eq!(reply, Err(pending));
    // The unsaved answer's line names the cause; the reply's line says where the landed
    // deposit went.
    let [cause, line] = &lines[..] else {
        panic!("two error lines: {lines:?}");
    };
    assert!(
        cause.contains("was lost and could not be saved (Commit(LogFull))"),
        "{cause}"
    );
    assert!(line.starts_with("internal error: "), "{line}");
    assert!(line.contains(&format!("{returned:?}")), "{line}");
    assert!(
        line.contains(&format!(
            "the answer of the deposit of {} was lost and could not be saved",
            ledger(2)
        )),
        "{line}"
    );
    assert_eq!(
        refund_reasons(start),
        [RefundReason::OtherDepositFailed {
            token: market.tokens[1],
            transfer: None
        }]
    );
    assert!(added_events(start).is_empty());
    // The unsaved call waits for the settle timer, which sends it back once it landed. The
    // lost answer closed the token's switch, so the run that saves the call reads the ledger's
    // fee, which opens it again, and the next run sends the call again.
    assert_eq!(waiting(), 1);
    market
        .icrc
        .reply_fee(crate::ledger::LedgerOutcome::Ok(nat(10)));
    market
        .icrc
        .reply_transfer_from(refusal(TransferFromError::Duplicate {
            duplicate_of: nat(7),
        }));
    market.icrc.reply_transfer(executed_at(8));
    market.env.advance(Duration::from_secs(120));
    market.env.run_due_timers();
    assert_eq!(records().len(), 1);
    market.env.advance(Duration::from_secs(60));
    market.env.run_due_timers();
    assert_eq!((waiting(), records()), (0, Vec::new()));
    assert_books();
}

#[test]
fn a_deposit_whose_lost_answer_the_dex_cannot_save_returns_the_landed_one_and_is_pending() {
    let market = market();
    let args = open_args((1, 2), 1_000, 1_000, wallet());
    unsaved_answer_after_one_landed(&market, alice(), || open_now(&market, &args));
}

#[test]
fn an_add_to_a_position_whose_lost_answer_the_dex_cannot_save_is_pending() {
    let market = market();
    let id = provide(&market.custody, &market.env, (1, 2), 1_000_000).position_id;
    market.env.set_caller(bob().owner);
    let args = AddLiquidityArgs {
        from: wallet(),
        ..add_to(id, amounts(1_000, 1_000))
    };
    unsaved_answer_after_one_landed(&market, bob(), || {
        run(add_liquidity(&market.custody, &args))
    });
}

/// A failure of the DEX before any ledger call moved nothing: Rejected with a logged
/// InternalError, which names the first deposit that failed.
#[test]
fn an_add_whose_deposits_the_dex_cannot_send_is_an_internal_error() {
    let market = market();
    with_waiting(|waiting| waiting.set_next_attempt(u64::MAX));
    let start = log_len();
    let args = open_args((1, 2), 1_000, 1_000, wallet());
    let (reply, lines) = error_lines(|| open_now(&market, &args));
    let internal = LiquidityFailure::InternalError {
        message: "internal error".to_string(),
    };
    assert_eq!(reply, Err(AddLiquidityError::Rejected(internal)));
    let line = format!(
        "internal error: the deposit of {} failed: every deposit attempt number is used; the \
         add never ran, the landed deposits went back as [], and the settle timer settles the \
         records []",
        ledger(1)
    );
    assert_eq!(lines, [line]);
    assert!(market.icrc.calls().is_empty());
    assert_eq!(log_len(), start);
}

/// One answer is lost and saved, and the other deposit fails in the DEX itself before its
/// call. The lost answer ranks first, as those tokens may still arrive, and the reply keeps
/// the whole truth: DepositPending with the record and the logged InternalError.
#[test]
fn a_lost_answer_ranks_before_an_internal_failure_and_the_reply_keeps_both() {
    let market = market();
    with_waiting(|waiting| waiting.set_next_attempt(u64::MAX - 1));
    market.icrc.reply_transfer_from(lost());
    let start = log_len();
    let args = open_args((1, 2), 1_000, 1_000, wallet());
    let (reply, lines) = error_lines(|| open_now(&market, &args));
    let internal = LiquidityFailure::InternalError {
        message: "internal error".to_string(),
    };
    let [record] = &records()[..] else {
        panic!("one record: {:?}", records());
    };
    let pending = AddLiquidityError::DepositPending {
        transfer_ids: vec![record.id.0],
        refunds: Vec::new(),
        error: Some(Box::new(internal)),
    };
    assert_eq!(reply, Err(pending));
    let line = format!(
        "internal error: the deposit of {} failed: every deposit attempt number is used; the \
         add never ran, the landed deposits went back as [], and the settle timer settles the \
         records []",
        ledger(2)
    );
    assert_eq!(lines, [line]);
    assert!(added_events(start).is_empty());
    assert_eq!(market.icrc.calls().len(), 1);
}

#[test]
fn two_refused_deposits_reply_the_first_refusal_and_move_nothing() {
    let market = market();
    let first = TransferFromError::InsufficientAllowance { allowance: nat(0) };
    market.icrc.reply_transfer_from(refusal(first.clone()));
    market
        .icrc
        .reply_transfer_from(refusal(TransferFromError::TemporarilyUnavailable));
    let start = log_len();
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    assert_eq!(
        reply,
        Err(AddLiquidityError::DepositFailed {
            token: ledger(1),
            error: first,
            refunds: Vec::new(),
        })
    );
    assert_eq!(log_len(), start);
}

#[test]
fn a_price_move_during_the_deposits_sends_both_back() {
    let market = market();
    let held = market.icrc.hold_transfer_from();
    market.icrc.reply_transfer_from(executed_at(6));
    let mut args = open_args((1, 2), 1_000, 1_000, wallet());
    args.amounts.amount0_min = nat(990);
    args.amounts.amount1_min = nat(990);
    let mut call = {
        let custody = market.custody.clone();
        start(async move { open_position(&custody, &args).await })
    };
    // Bob's swap moves the price while alice's deposits are on their way.
    fund(&market.env, bob(), market.tokens[0], 100_000_000);
    market.env.set_caller(bob().owner);
    let swap = exact_input(&[1, 2], 100_000_000, 0, dex_balance(), to_dex());
    run(crate::flows::swap(&market.custody, &swap)).unwrap();
    market.env.set_caller(alice().owner);
    market.icrc.reply_transfer(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    let start = log_len();
    held.send(executed_at(5)).unwrap();
    let reply = call.poll().unwrap();
    let Err(AddLiquidityError::Refunded { error, refunds }) = reply else {
        panic!("both deposits go back: {reply:?}");
    };
    assert!(
        matches!(error, LiquidityFailure::PriceSlippageCheck { .. }),
        "{error:?}"
    );
    assert_eq!(
        refunds,
        [
            withdrawal(alice(), 0, 1, 990, 10, 7),
            withdrawal(alice(), 1, 2, 990, 10, 8)
        ]
    );
    assert!(matches!(
        &refund_reasons(start)[..],
        [RefundReason::OperationFailed { .. }]
    ));
    assert_books();
}

#[test]
fn an_add_whose_commit_fails_sends_the_deposits_back() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(executed_at(6));
    market.icrc.reply_transfer(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    fail_commits(0, 1);
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    let Err(AddLiquidityError::Refunded { error, refunds }) = reply else {
        panic!("both deposits go back: {reply:?}");
    };
    assert!(
        matches!(error, LiquidityFailure::InternalError { .. }),
        "{error:?}"
    );
    assert_eq!(refunds.len(), 2);
    assert_books();
}

#[test]
fn an_add_whose_commit_and_refund_fail_replies_deposit_not_saved() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(5));
    market.icrc.reply_transfer_from(executed_at(6));
    fail_commits(0, 2);
    let start = log_len();
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    let Err(AddLiquidityError::DepositNotSaved {
        landed,
        message,
        pending_transfer_ids,
    }) = reply
    else {
        panic!("the reply tells the truth: {reply:?}");
    };
    let block = |byte, index: u128| DepositBlock {
        token: ledger(byte),
        block_index: nat(index),
    };
    assert_eq!(landed, [block(1, 5), block(2, 6)]);
    assert_eq!(message, crate::flows::NOT_SAVED_MESSAGE);
    assert!(pending_transfer_ids.is_empty(), "no answer was lost");
    assert_eq!(log_len(), start);
    assert_eq!(waiting(), 2);
    assert_books();
}

#[test]
fn an_add_whose_refund_fails_after_a_lost_answer_names_the_lost_record() {
    let market = market();
    market.icrc.reply_transfer_from(lost());
    market.icrc.reply_transfer_from(executed_at(5));
    // The lost answer's record is saved; the refund of the landed deposit is not.
    fail_commits(1, 1);
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet()));
    let lost_record = records()
        .into_iter()
        .find(|record| record.token == market.tokens[0])
        .unwrap();
    let Err(AddLiquidityError::DepositNotSaved {
        landed,
        message,
        pending_transfer_ids,
    }) = reply
    else {
        panic!("the reply tells the truth: {reply:?}");
    };
    let landed_block = DepositBlock {
        token: ledger(2),
        block_index: nat(5),
    };
    assert_eq!(landed, [landed_block]);
    assert_eq!(message, crate::flows::NOT_SAVED_MESSAGE);
    assert_eq!(pending_transfer_ids, [lost_record.id.0]);
    assert_eq!(
        waiting(),
        1,
        "the landed deposit still waits for the settle timer"
    );
    assert_books();
}

#[test]
fn an_add_from_the_dex_balance_whose_commit_fails_moves_nothing() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    fund(&market.env, alice(), market.tokens[1], 1_000);
    fail_commits(0, 1);
    let start = log_len();
    let reply = open_now(&market, &open_args((1, 2), 1_000, 1_000, dex_balance()));
    assert!(
        matches!(
            reply,
            Err(AddLiquidityError::Rejected(
                LiquidityFailure::InternalError { .. }
            ))
        ),
        "{reply:?}"
    );
    assert_eq!(log_len(), start);
}

#[test]
fn deposits_the_settle_timer_took_over_reply_pending() {
    let market = market();
    let late = market.icrc.hold_transfer_from();
    market.icrc.reply_transfer_from(executed_at(6));
    let args = open_args((1, 2), 1_000, 1_000, wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { open_position(&custody, &args).await })
    };
    // Both holds run out before the first answer: the settle timer takes both calls over
    // and sends them again.
    let _resend0 = market.icrc.hold_transfer_from();
    let _resend1 = market.icrc.hold_transfer_from();
    market.env.advance(Duration::from_secs(181));
    market.env.run_due_timers();
    let ids: Vec<u64> = records().iter().map(|record| record.id.0).collect();
    assert_eq!(ids.len(), 2);
    let start = log_len();
    late.send(executed_at(5)).unwrap();
    // The add ran once both deposits landed, but could not be saved: the reply says so, and
    // the log line says why.
    let (reply, lines) = error_lines(|| call.poll());
    let Some(Err(AddLiquidityError::DepositPending {
        transfer_ids,
        refunds,
        error: Some(error),
    })) = reply
    else {
        panic!("the deposits are pending with the add's error: {reply:?}");
    };
    let LiquidityFailure::InternalError { message } = *error else {
        panic!("the add's error: {error:?}");
    };
    assert_eq!((transfer_ids, refunds), (ids, Vec::new()));
    assert_eq!(message, "internal error");
    let [line] = &lines[..] else {
        panic!("one error line: {lines:?}");
    };
    assert!(line.starts_with("internal error: NotWaiting("), "{line}");
    assert_eq!(log_len(), start);
    assert_books();
}

#[test]
fn the_owner_adds_to_a_position_and_its_fees_stay_on_it() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 100_000);
    let swap = exact_input(&[1, 2], 100_000, 0, dex_balance(), to_dex());
    run(crate::flows::swap(&market.custody, &swap)).unwrap();
    fund(&market.env, bob(), market.tokens[0], 1_000);
    fund(&market.env, bob(), market.tokens[1], 1_000);
    market.env.set_caller(bob().owner);
    let args = AddLiquidityArgs {
        position_id: 0,
        amounts: amounts(1_000, 1_000),
        from: dex_balance(),
        deadline: None,
    };
    let before = position_liquidity(0);
    let start = log_len();
    let ok = run(add_liquidity(&market.custody, &args)).unwrap();
    assert_eq!(ok.position_id, 0);
    assert!(
        amount(&ok.tokens_owed0) > 0,
        "the swap's fees stay on the position"
    );
    assert_eq!(ok.tokens_owed1, nat(0));
    assert_eq!(amount(&ok.liquidity), amount(&ok.liquidity_added) + before);
    let [added] = &added_events(start)[..] else {
        panic!("one LiquidityAdded event");
    };
    assert!(!added.opened);
    market.env.set_caller(alice().owner);
    assert_eq!(
        run(add_liquidity(&market.custody, &args)),
        Err(AddLiquidityError::Rejected(LiquidityFailure::NotOwner {
            position_id: 0,
            owner: account_to_wire(&bob()),
        }))
    );
    assert_books();
}

fn position_liquidity(id: u64) -> u128 {
    read_state(|state| state.store.position(PositionId(id)))
        .unwrap()
        .liquidity
}

#[test]
fn the_anonymous_caller_cannot_change_liquidity() {
    let market = market();
    market.env.set_caller(Principal::anonymous());
    let anonymous = Err(AddLiquidityError::Rejected(
        LiquidityFailure::AnonymousCaller,
    ));
    assert_eq!(
        open_now(&market, &open_args((1, 2), 1, 1, dex_balance())),
        anonymous
    );
    let args = AddLiquidityArgs {
        position_id: 0,
        amounts: amounts(1, 1),
        from: dex_balance(),
        deadline: None,
    };
    assert_eq!(run(add_liquidity(&market.custody, &args)), anonymous);
    assert_eq!(
        run(remove_liquidity(&market.custody, &remove_all(to_dex()))),
        Err(LiquidityFailure::AnonymousCaller)
    );
    let collect = CollectFeesArgs {
        position_id: 0,
        to: to_dex(),
    };
    assert_eq!(
        run(collect_fees(&market.custody, &collect)),
        Err(LiquidityFailure::AnonymousCaller)
    );
}

#[test]
fn a_wallet_add_needs_room_in_flight_and_a_dex_balance_add_does_not() {
    let market = market();
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 0;
    });
    assert_eq!(
        open_now(&market, &open_args((1, 2), 1_000, 1_000, wallet())),
        Err(AddLiquidityError::Rejected(
            LiquidityFailure::TooManyInFlight
        ))
    );
    fund(&market.env, alice(), market.tokens[0], 1_000);
    fund(&market.env, alice(), market.tokens[1], 1_000);
    assert!(open_now(&market, &open_args((1, 2), 1_000, 1_000, dex_balance())).is_ok());
    assert!(market.icrc.calls().is_empty());
}

#[test]
fn a_one_sided_wallet_add_deposits_one_token_only() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(5));
    let above = OpenPositionArgs {
        tick_lower: 600,
        tick_upper: 1_200,
        ..open_args((1, 2), 1_000, 0, wallet())
    };
    let ok = open_now(&market, &above).unwrap();
    assert_eq!(ok.amount1, nat(0));
    let calls = market.icrc.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(ok
        .refunds
        .iter()
        .all(|refund| matches!(refund, WireDelivery::DexBalance(_))));
    assert_books();
}

fn remove_all(to: api::Destination) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        position_id: 0,
        liquidity: None,
        amount0_min: nat(0),
        amount1_min: nat(0),
        to,
        deadline: None,
    }
}

fn removed_event(start: u64) -> LiquidityRemoved {
    match events_since(start).remove(0) {
        EventKind::LiquidityRemoved(removed) => *removed,
        other => panic!("not a removal: {other:?}"),
    }
}

#[test]
fn removing_part_of_a_position_credits_both_tokens() {
    let market = market();
    market.env.set_caller(bob().owner);
    let owned = position_liquidity(0);
    let args = RemoveLiquidityArgs {
        liquidity: Some(nat(owned / 2)),
        ..remove_all(to_dex())
    };
    let start = log_len();
    let ok = run(remove_liquidity(&market.custody, &args)).unwrap();
    let removed = removed_event(start);
    assert_eq!(
        ok,
        RemoveLiquidityOk {
            position_id: 0,
            liquidity_removed: nat(owned / 2),
            liquidity: nat(owned - owned / 2),
            closed: false,
            amount0: nat(removed.amount0),
            amount1: nat(removed.amount1),
            fees0: nat(0),
            fees1: nat(0),
            deliveries: vec![
                credit(bob(), 1, removed.amount0, balance(bob(), market.tokens[0])),
                credit(bob(), 2, removed.amount1, balance(bob(), market.tokens[1]))
            ],
            event_id: start,
        }
    );
    assert!(market.icrc.calls().is_empty());
    assert_books();
}

#[test]
fn removing_all_closes_the_position_and_its_number_is_never_used_again() {
    let market = market();
    market.env.set_caller(bob().owner);
    market.icrc.reply_transfer(executed_at(3));
    market.icrc.reply_transfer(executed_at(4));
    let ok = run(remove_liquidity(&market.custody, &remove_all(to_wallet()))).unwrap();
    assert!(ok.closed);
    assert_eq!(ok.liquidity, nat(0));
    let lands = |amount: &Nat| self::amount(amount) - 10;
    assert_eq!(
        ok.deliveries,
        [
            withdrawal(bob(), 0, 1, lands(&ok.amount0), 10, 3),
            withdrawal(bob(), 1, 2, lands(&ok.amount1), 10, 4)
        ]
    );
    assert_eq!(
        read_state(|state| state.store.position(PositionId(0))),
        None
    );
    assert_eq!(
        run(remove_liquidity(&market.custody, &remove_all(to_dex()))),
        Err(LiquidityFailure::PositionNotFound { position_id: 0 })
    );
    fund(&market.env, bob(), market.tokens[0], 1_000);
    fund(&market.env, bob(), market.tokens[1], 1_000);
    let reopened = open_now(&market, &open_args((1, 2), 1_000, 1_000, dex_balance())).unwrap();
    assert_eq!(reopened.position_id, 4, "the next number, never a used one");
    assert_books();
}

#[test]
fn a_removal_below_its_minimums_is_refused() {
    let market = market();
    market.env.set_caller(bob().owner);
    let args = RemoveLiquidityArgs {
        amount0_min: nat(DEPTH),
        ..remove_all(to_wallet())
    };
    let reply = run(remove_liquidity(&market.custody, &args));
    let Err(LiquidityFailure::PriceSlippageCheck {
        amount0,
        amount0_min,
        ..
    }) = reply
    else {
        panic!("the minimum counts what lands: {reply:?}");
    };
    assert_eq!(amount0_min, nat(DEPTH));
    assert!(amount(&amount0) < DEPTH - 10);
    assert!(market.icrc.calls().is_empty());
}

#[test]
fn hardening_2_an_amount_at_or_below_its_fee_stays_while_the_other_token_is_withdrawn() {
    let (custody, env, icrc) = setup();
    approve(&env, 1);
    let token2 = approve_info(
        &env,
        TokenInfo {
            fee: 2 * DEPTH,
            ..token_info(ledger(2))
        },
    );
    create_pool(&custody, 1, 2);
    provide(&custody, &env, (1, 2), DEPTH);
    env.set_caller(bob().owner);
    icrc.reply_transfer(executed_at(3));
    let ok = run(remove_liquidity(&custody, &remove_all(to_wallet()))).unwrap();
    let amount1 = amount(&ok.amount1);
    assert_eq!(
        ok.deliveries,
        [
            withdrawal(bob(), 0, 1, amount(&ok.amount0) - 10, 10, 3),
            credit(bob(), 2, amount1, balance(bob(), token2))
        ]
    );
    assert_eq!(icrc.calls().len(), 1);
    assert_books();
}

#[test]
fn fix_reply_balance_after_is_the_committed_balance_of_a_removal() {
    // The removal withdraws token 1 and credits token 2, whose fee is above its amount.
    // Another call credits the owner while the withdrawal waits for its ledger: the credit
    // shows the balance the removal's commit left.
    let (custody, env, icrc) = setup();
    approve(&env, 1);
    let token2 = approve_info(
        &env,
        TokenInfo {
            fee: 2 * DEPTH,
            ..token_info(ledger(2))
        },
    );
    create_pool(&custody, 1, 2);
    provide(&custody, &env, (1, 2), DEPTH);
    env.set_caller(bob().owner);
    let held = icrc.hold_transfer();
    let args = remove_all(to_wallet());
    let mut call = {
        let custody = custody.clone();
        start(async move { remove_liquidity(&custody, &args).await })
    };
    let committed = balance(bob(), token2);
    fund(&env, bob(), token2, 5);
    held.send(executed_at(3)).unwrap();
    let ok = call.poll().unwrap().unwrap();
    let credited = credit(bob(), 2, amount(&ok.amount1), committed);
    assert_eq!(ok.deliveries[1], credited);
    assert_eq!(balance(bob(), token2), committed + 5);
    assert_books();
}

#[test]
fn a_removal_or_collection_whose_commit_fails_moves_nothing() {
    let market = market();
    earn_fees(&market);
    market.env.set_caller(bob().owner);
    let start = log_len();
    fail_commits(0, 2);
    let reply = run(remove_liquidity(&market.custody, &remove_all(to_dex())));
    assert!(
        matches!(reply, Err(LiquidityFailure::InternalError { .. })),
        "{reply:?}"
    );
    let collect = CollectFeesArgs {
        position_id: 0,
        to: to_dex(),
    };
    let reply = run(collect_fees(&market.custody, &collect));
    assert!(
        matches!(reply, Err(LiquidityFailure::InternalError { .. })),
        "{reply:?}"
    );
    assert_eq!(log_len(), start);
}

#[test]
fn a_withdrawal_needs_room_in_flight_and_a_credit_does_not() {
    let market = market();
    market.env.set_caller(bob().owner);
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 0;
    });
    assert_eq!(
        run(remove_liquidity(&market.custody, &remove_all(to_wallet()))),
        Err(LiquidityFailure::TooManyInFlight)
    );
    assert!(run(remove_liquidity(&market.custody, &remove_all(to_dex()))).is_ok());
}

/// Alice swaps 100_000 of token 1 through the pool of bob's position 0, which then owes fees.
fn earn_fees(market: &Market) {
    market.env.set_caller(alice().owner);
    fund(&market.env, alice(), market.tokens[0], 100_000);
    let swap = exact_input(&[1, 2], 100_000, 0, dex_balance(), to_dex());
    run(crate::flows::swap(&market.custody, &swap)).unwrap();
}

#[test]
fn collecting_pays_the_fees_the_position_earned() {
    let market = market();
    earn_fees(&market);
    market.env.set_caller(bob().owner);
    market.icrc.reply_transfer(executed_at(3));
    let collect = CollectFeesArgs {
        position_id: 0,
        to: to_wallet(),
    };
    let start = log_len();
    let ok = run(collect_fees(&market.custody, &collect)).unwrap();
    let collected: FeesCollected = match events_since(start).remove(0) {
        EventKind::FeesCollected(collected) => *collected,
        other => panic!("not a collection: {other:?}"),
    };
    assert!(collected.fees0 > 10 && collected.fees1 == 0);
    assert_eq!(
        ok,
        CollectFeesOk {
            position_id: 0,
            fees0: nat(collected.fees0),
            fees1: nat(0),
            deliveries: vec![withdrawal(bob(), 0, 1, collected.fees0 - 10, 10, 3)],
            event_id: start,
        }
    );
    let refused = Err(LiquidityFailure::NothingToCollect { position_id: 0 });
    assert_eq!(run(collect_fees(&market.custody, &collect)), refused);
    assert_books();
}

/// A collection with nothing owed is refused before the commit: it adds no event to the log
/// and calls no ledger, whether the position never earned a fee or its fees were just
/// collected, to the wallet or the DEX balance. Only collect_fees refuses: a removal with no
/// fee owed still pays the principal.
#[test]
fn fix_collect_fees_with_nothing_owed_is_refused() {
    let market = market();
    market.env.set_caller(bob().owner);
    let refused = Err(LiquidityFailure::NothingToCollect { position_id: 0 });
    let collect = |to| CollectFeesArgs { position_id: 0, to };
    let (start, calls) = (log_len(), market.icrc.calls().len());
    for to in [to_wallet(), to_dex()] {
        assert_eq!(run(collect_fees(&market.custody, &collect(to))), refused);
    }
    assert_eq!((log_len(), market.icrc.calls().len()), (start, calls));

    earn_fees(&market);
    market.env.set_caller(bob().owner);
    let ok = run(collect_fees(&market.custody, &collect(to_dex()))).unwrap();
    assert!(amount(&ok.fees0) > 0);
    let collected = log_len();
    for to in [to_wallet(), to_dex()] {
        assert_eq!(run(collect_fees(&market.custody, &collect(to))), refused);
    }
    assert_eq!(log_len(), collected);

    let removed = run(remove_liquidity(&market.custody, &remove_all(to_dex()))).unwrap();
    assert_eq!((removed.fees0, removed.fees1), (nat(0), nat(0)));
    assert!(amount(&removed.amount0) > 0 && amount(&removed.amount1) > 0);
    assert_books();
}

#[test]
fn the_first_failed_deposit_names_the_reply() {
    let market = market();
    let checked = read_state(|state| {
        crate::flows::checks::check_open_position(
            &state.store,
            user(1),
            0,
            &open_args((1, 2), 1, 1, wallet()),
        )
    })
    .unwrap();
    let [token1, token2, ..] = market.tokens;
    let refused = |token| {
        (
            token,
            Ok(DepositOutcome::Refused(TransferFromError::TooOld)),
        )
    };
    let failed = |token| {
        (
            token,
            Ok(DepositOutcome::CallFailed {
                message: "down".to_string(),
            }),
        )
    };
    let pending = |token, id| (token, Ok(DepositOutcome::Pending(TransferId(id))));
    let sorted = sort(&checked, [failed(token1), refused(token2)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Refused {
            token: (token2, ledger(2)),
            error: TransferFromError::TooOld,
        }),
        "a refusal comes before a failed call"
    );
    let sorted = sort(&checked, [refused(token1), pending(token2, 4)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token2,
            transfers: vec![TransferId(4)],
            internal: Vec::new(),
        }),
        "a lost answer comes first"
    );
    let sorted = sort(&checked, [pending(token1, 3), pending(token2, 4)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token1,
            transfers: vec![TransferId(3), TransferId(4)],
            internal: Vec::new(),
        })
    );
    // A lost answer the DEX could not save has no record yet: a saved one names the reply
    // first, and the unsaved one is a failure of the DEX itself, for the log.
    let unsaved = |token| (token, Ok(DepositOutcome::LostNotSaved));
    let lost_line = format!(
        "the answer of the deposit of {} was lost and could not be saved",
        ledger(1)
    );
    let sorted = sort(&checked, [unsaved(token1), pending(token2, 4)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token2,
            transfers: vec![TransferId(4)],
            internal: vec![lost_line.clone()],
        })
    );
    let sorted = sort(&checked, [unsaved(token1), refused(token2)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token1,
            transfers: Vec::new(),
            internal: vec![lost_line],
        })
    );
    let internal = |token| {
        (
            token,
            Ok(DepositOutcome::Internal {
                message: "no row".to_string(),
            }),
        )
    };
    let sorted = sort(&checked, [pending(token1, 3), internal(token2)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token1,
            transfers: vec![TransferId(3)],
            internal: vec![format!("the deposit of {} failed: no row", ledger(2))],
        }),
        "a lost answer comes first and keeps the failure of the DEX itself"
    );
    let sorted = sort(&checked, [refused(token1), internal(token2)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Internal {
            token: (token2, ledger(2)),
            message: "no row".to_string(),
        }),
        "a failure of the DEX itself comes before a refusal"
    );
    let sorted = sort(&checked, [failed(TokenId(9))]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::CallFailed {
            token: (TokenId(9), Principal::anonymous()),
            message: "down".to_string(),
        })
    );
    assert!(sorted.landed.is_empty());
    // A refusal of the add's own checks after an allowance read comes after a lost answer
    // and a failure of the DEX itself, and before the ledgers' refusals and failed calls.
    let paused = LiquidityFailure::TokenPaused { token: ledger(2) };
    let rejected = |token| (token, Err(paused.clone()));
    let refused_by_checks = Some(Unpaid::Rejected {
        token: (token2, ledger(2)),
        failure: paused.clone(),
    });
    for first in [true, false] {
        let others = [refused(token1), failed(token1)];
        for other in others {
            let outcomes = if first {
                [rejected(token2), other]
            } else {
                [other, rejected(token2)]
            };
            assert_eq!(sort(&checked, outcomes).failed, refused_by_checks);
        }
    }
    let sorted = sort(&checked, [rejected(token2), pending(token1, 3)]);
    assert!(matches!(sorted.failed, Some(Unpaid::Pending { .. })));
    let sorted = sort(&checked, [rejected(token2), internal(token1)]);
    assert!(matches!(sorted.failed, Some(Unpaid::Internal { .. })));
}

/// A wallet add whose second token is on a ledger of another kind reads that allowance first,
/// an await, and runs its checks again once the read answers. A guardian that paused the
/// Deposits switch meanwhile refuses the add, and no deposit of that token is sent: nothing
/// moved when the other deposit failed too.
#[test]
fn fix_a_pause_during_the_allowance_read_refuses_a_wallet_add() {
    pause_during_the_allowance_read_of_an_add(false);
}

/// As above, with the other deposit landed: it goes back, and the reply names the pause.
#[test]
fn fix_a_pause_during_the_allowance_read_refunds_the_landed_leg() {
    pause_during_the_allowance_read_of_an_add(true);
}

/// A wallet add of 1/6, token 6 on a ledger of another kind, while the Deposits switch is
/// paused during token 6's allowance read; token 1's deposit lands when `other_landed`, and
/// is refused otherwise.
fn pause_during_the_allowance_read_of_an_add(other_landed: bool) {
    let market = market();
    let [token1, ..] = market.tokens;
    let token6 = approve_info(
        &market.env,
        TokenInfo {
            ledger_kind: LedgerKind::Other,
            ..token_info(ledger(6))
        },
    );
    create_pool(&market.custody, 1, 6);
    let read = market.icrc.hold_allowance();
    let first = if other_landed {
        market.icrc.reply_transfer_from(executed_at(11));
        None
    } else {
        Some(market.icrc.hold_transfer_from())
    };
    let args = open_args((1, 6), 1_000, 1_000, wallet());
    let custody = market.custody.clone();
    let mut call = start(async move { open_position(&custody, &args).await });
    assert!(call.poll().is_none(), "the read waits");
    set_paused(&market.env, PauseSwitch::Deposits, true);
    let refunded = other_landed.then(|| market.icrc.hold_transfer());
    read.send(allowed()).unwrap();
    let paused = LiquidityFailure::Paused(api::PauseSwitch::Deposits);
    let reply = match (first, refunded) {
        (Some(first), None) => {
            // The other deposit still runs: it fails too, and nothing moved.
            assert!(call.poll().is_none(), "the other deposit waits");
            first
                .send(refusal(TransferFromError::InsufficientAllowance {
                    allowance: nat(0),
                }))
                .unwrap();
            call.poll().unwrap()
        }
        (None, Some(refund)) => {
            assert!(call.poll().is_none(), "the refund waits");
            refund.send(executed_at(12)).unwrap();
            call.poll().unwrap()
        }
        _ => unreachable!(),
    };
    match reply {
        Err(AddLiquidityError::Rejected(failure)) if !other_landed => {
            assert_eq!(failure, paused);
        }
        Err(AddLiquidityError::Refunded { error, refunds }) if other_landed => {
            assert_eq!((error, refunds.len()), (paused, 1));
        }
        other => panic!("{other:?}"),
    }
    let sent: Vec<Principal> = market
        .icrc
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::TransferFrom { ledger, .. } => Some(ledger),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [ledger(1)], "no deposit of token 6 was sent");
    assert_eq!((used_room(token1), used_room(token6)), (0, 0));
    assert_eq!(balance(alice(), token6), 0);
    assert_books();
}

#[test]
fn a_deposit_the_timer_took_while_another_failed_is_pending() {
    let refund = credit(alice(), 1, 5, 5);
    let blocks = vec![DepositBlock {
        token: ledger(1),
        block_index: nat(5),
    }];
    let refused = Unpaid::Refused {
        token: (TokenId(1), ledger(2)),
        error: TransferFromError::TooOld,
    };
    let taken = GivenBack::Pending {
        transfer_ids: vec![8],
        refunds: vec![refund.clone()],
    };
    assert_eq!(
        failed_reply(refused.clone(), blocks.clone(), taken),
        AddLiquidityError::DepositPending {
            transfer_ids: vec![8],
            refunds: vec![refund.clone()],
            error: None,
        }
    );
    let pending = Unpaid::Pending {
        token: TokenId(1),
        transfers: vec![TransferId(2)],
        internal: Vec::new(),
    };
    let taken = GivenBack::Pending {
        transfer_ids: vec![8],
        refunds: Vec::new(),
    };
    assert_eq!(
        failed_reply(pending.clone(), blocks.clone(), taken),
        AddLiquidityError::DepositPending {
            transfer_ids: vec![2, 8],
            refunds: Vec::new(),
            error: None,
        }
    );
    assert_eq!(
        failed_reply(
            refused,
            blocks.clone(),
            GivenBack::NotSaved("lost".to_string())
        ),
        AddLiquidityError::DepositNotSaved {
            landed: blocks.clone(),
            message: "lost".to_string(),
            pending_transfer_ids: Vec::new(),
        }
    );
}

#[test]
fn a_refund_that_was_not_saved_keeps_the_records_of_lost_answers() {
    let blocks = vec![DepositBlock {
        token: ledger(2),
        block_index: nat(5),
    }];
    let pending = Unpaid::Pending {
        token: TokenId(1),
        transfers: vec![TransferId(2), TransferId(3)],
        internal: Vec::new(),
    };
    let (reply, lines) = error_lines(|| {
        failed_reply(
            pending,
            blocks.clone(),
            GivenBack::NotSaved("lost".to_string()),
        )
    });
    let not_saved = AddLiquidityError::DepositNotSaved {
        landed: blocks.clone(),
        message: "lost".to_string(),
        pending_transfer_ids: vec![2, 3],
    };
    assert_eq!(reply, not_saved);
    assert!(lines.is_empty());
    // A failure of the DEX itself has no room in that reply: its log line has it.
    for (failed, logged) in [
        (
            Unpaid::Pending {
                token: TokenId(1),
                transfers: vec![TransferId(2), TransferId(3)],
                internal: vec!["a lost answer".to_string()],
            },
            "a lost answer; the add never ran".to_string(),
        ),
        (
            Unpaid::Internal {
                token: (TokenId(1), ledger(1)),
                message: "no row".to_string(),
            },
            format!(
                "the deposit of {} failed: no row; the add never ran",
                ledger(1)
            ),
        ),
    ] {
        let (_, lines) = error_lines(|| {
            failed_reply(
                failed,
                blocks.clone(),
                GivenBack::NotSaved("lost".to_string()),
            )
        });
        assert_eq!(lines, [logged]);
    }
}

// Uniswap v4-periphery's position manager tests (PositionManager.t.sol, IncreaseLiquidity.t.sol,
// FeeCollection.t.sol and PositionManager.modifyLiquidities.t.sol) on Swapic's calls: a mint is
// open_position, an increase add_liquidity, a decrease or a burn remove_liquidity and a collect
// collect_fees, all from and to the DEX balance, which holds what a v4 test keeps in its
// wallet. The differences, as designed: Swapic takes amounts where v4 takes a liquidity, so a
// test mints a liquidity by passing the amounts it holds, rounded up as v4 charges them, and
// gets at least that liquidity for exactly those amounts. v4 refuses an add that needs more
// than its maximums; Swapic never takes more than the desired amounts, and its minimums refuse
// an add the price moved, so a MaximumAmountExceeded port is a PriceSlippageCheck. v4 pays the
// earned fees into an increase; Swapic leaves them on the position, so an increase with the
// fees is a collection to the DEX balance and an add from it. Swapic has no donate: fees come
// from swaps, and a v4 swap that stops at its price limit becomes a swap through a deeper pool.

const E18: u128 = 1_000_000_000_000_000_000;

/// What alice, bob and carol hold of both tokens in the `posm` fixture.
const RICH: u128 = 1_000_000 * E18;

/// The range of most PositionManager and FeeCollection tests.
const NARROW: (i32, i32) = (-120, 120);

/// The range of the IncreaseLiquidity tests.
const WIDE: (i32, i32) = (-300, 300);

/// IncreaseLiquidity.t.sol's tolerance, 0.00000000001 ether.
const TOLERANCE: u128 = 10_000_000;

fn carol() -> Account {
    Account::new(user(3), None)
}

/// v4's PosmTestSetup: the empty 0.3% pool 1/2 at price 1; alice, bob and carol hold `RICH` of
/// both tokens in their DEX balances.
fn posm() -> Market {
    let (custody, env, icrc) = setup();
    let tokens = [1, 2, 3, 4, 5].map(|byte| approve(&env, byte));
    create_pool(&custody, 1, 2);
    for owner in [alice(), bob(), carol()] {
        fund(&env, owner, tokens[0], RICH);
        fund(&env, owner, tokens[1], RICH);
    }
    Market {
        custody,
        env,
        icrc,
        tokens,
    }
}

fn sqrt_at(tick: i32) -> U160 {
    get_sqrt_price_at_tick(tick).unwrap()
}

/// The amounts `liquidity` holds over `range` at pool 1/2's price: rounded up as an add charges
/// them, or down as a removal pays them.
fn amounts_for(range: (i32, i32), liquidity: u128, round_up: bool) -> (u128, u128) {
    let (lower, upper) = (sqrt_at(range.0), sqrt_at(range.1));
    let price = pool_row(&key(1, 2)).sqrt_price_x96.to::<U160>();
    let price = price.clamp(lower, upper);
    let amount0 = get_amount0_delta(price, upper, liquidity, round_up).unwrap();
    let amount1 = get_amount1_delta(lower, price, liquidity, round_up).unwrap();
    (amount0.to(), amount1.to())
}

fn limits(desired: (u128, u128), minimums: (u128, u128)) -> api::LiquidityAmounts {
    api::LiquidityAmounts {
        amount0_desired: nat(desired.0),
        amount1_desired: nat(desired.1),
        amount0_min: nat(minimums.0),
        amount1_min: nat(minimums.1),
    }
}

fn open_range(range: (i32, i32), amounts: api::LiquidityAmounts) -> OpenPositionArgs {
    OpenPositionArgs {
        tick_lower: range.0,
        tick_upper: range.1,
        amounts,
        ..open_args((1, 2), 0, 0, dex_balance())
    }
}

fn add_to(position_id: u64, amounts: api::LiquidityAmounts) -> AddLiquidityArgs {
    AddLiquidityArgs {
        position_id,
        amounts,
        from: dex_balance(),
        deadline: None,
    }
}

fn removal(
    position_id: u64,
    liquidity: Option<u128>,
    minimums: (u128, u128),
) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        position_id,
        liquidity: liquidity.map(nat),
        amount0_min: nat(minimums.0),
        amount1_min: nat(minimums.1),
        to: to_dex(),
        deadline: None,
    }
}

fn slippage(amounts: (u128, u128), minimums: (u128, u128)) -> LiquidityFailure {
    LiquidityFailure::PriceSlippageCheck {
        amount0: nat(amounts.0),
        amount1: nat(amounts.1),
        amount0_min: nat(minimums.0),
        amount1_min: nat(minimums.1),
    }
}

fn paid(ok: &AddLiquidityOk) -> (u128, u128) {
    (amount(&ok.amount0), amount(&ok.amount1))
}

/// `owner` opens a position over `range` from the DEX balance with the amounts `liquidity`
/// holds, as a v4 test mints `liquidity`: the DEX takes exactly those amounts for at least
/// that liquidity.
fn mint(market: &Market, owner: Account, range: (i32, i32), liquidity: u128) -> AddLiquidityOk {
    let amounts = amounts_for(range, liquidity, true);
    let args = open_range(range, limits(amounts, (0, 0)));
    market.env.set_caller(owner.owner);
    let ok = open_now(market, &args).unwrap();
    market.env.set_caller(alice().owner);
    assert!(amount(&ok.liquidity) >= liquidity);
    assert_eq!(paid(&ok), amounts);
    ok
}

/// Bob's full range position from about 1e18 of both tokens, so that a swap moves the price past
/// a narrow range: Swapic fills every swap in full, where v4's test swaps stop at a price limit.
fn depth(market: &Market) {
    mint(market, bob(), FULL_RANGE, E18);
}

/// `who` swaps `amount_in` of `ledger(from)` for the other token of pool 1/2, from and to the
/// DEX balance. Returns the LP fee the swap paid.
fn swap_in(market: &Market, who: Account, from: u8, amount_in: u128) -> u128 {
    market.env.set_caller(who.owner);
    let args = exact_input(&[from, 3 - from], amount_in, 0, dex_balance(), to_dex());
    let ok = run(crate::flows::swap(&market.custody, &args)).unwrap();
    market.env.set_caller(alice().owner);
    amount(&ok.hops[0].lp_fee)
}

fn view(position_id: u64) -> api::PositionView {
    read_state(|state| crate::views::position(state, position_id)).unwrap()
}

fn dex_balances(market: &Market, account: Account) -> [u128; 2] {
    [
        balance(account, market.tokens[0]),
        balance(account, market.tokens[1]),
    ]
}

/// Runs `call` and checks it was refused with nothing moved: every stored row and the log as
/// they were, and no ledger called. Returns why.
fn moved_nothing<T: std::fmt::Debug>(
    market: &Market,
    call: impl FnOnce() -> Result<T, LiquidityFailure>,
) -> LiquidityFailure {
    let (rows, events, calls) = (store_rows(), log_len(), market.icrc.calls().len());
    let failure = call().unwrap_err();
    assert_eq!(store_rows(), rows, "a refused call changed the store");
    assert_eq!(log_len(), events, "a refused call wrote an event");
    assert_eq!(
        market.icrc.calls().len(),
        calls,
        "a refused call called a ledger"
    );
    failure
}

/// The failure of a refused add.
fn rejected<T>(reply: Result<T, AddLiquidityError>) -> Result<T, LiquidityFailure> {
    reply.map_err(|error| match error {
        AddLiquidityError::Rejected(failure) => failure,
        other => panic!("not refused: {other:?}"),
    })
}

/// A maximum of 1 of token0 limits the add to the liquidity 1 of token0 buys, so it puts in
/// 1 of each token, and the minimum of token1 refuses it.
#[test]
fn mint_slippage_revert_amount0() {
    let market = posm();
    let (_, amount1) = amounts_for(NARROW, E18, true);
    let args = open_range(NARROW, limits((1, amount1), (0, amount1)));
    let failure = moved_nothing(&market, || rejected(open_now(&market, &args)));
    assert_eq!(failure, slippage((1, 1), (0, amount1)));
}

#[test]
fn mint_slippage_revert_amount1() {
    let market = posm();
    let (amount0, _) = amounts_for(NARROW, E18, true);
    let args = open_range(NARROW, limits((amount0, 1), (amount0, 0)));
    let failure = moved_nothing(&market, || rejected(open_now(&market, &args)));
    assert_eq!(failure, slippage((1, 1), (amount0, 0)));
}

#[test]
fn mint_slippage_exact_does_not_revert() {
    let market = posm();
    let amounts = amounts_for(NARROW, E18, true);
    assert_eq!(amounts.0, amounts.1, "symmetric liquidity");
    let ok = open_now(&market, &open_range(NARROW, limits(amounts, amounts))).unwrap();
    assert_eq!(paid(&ok), amounts);
    assert!(amount(&ok.liquidity) >= E18);
    assert_books();
}

/// Also v4's empty `test_mint_slippageRevert`. The swap moves the price below the range, so the
/// add puts in token0 only and the minimum of token1 refuses it; at the new price, 100e18 of
/// liquidity costs Uniswap's 1199947202932782783 of token0 and no token1.
#[test]
fn mint_slippage_revert_swap() {
    let market = posm();
    depth(&market);
    let amounts = amounts_for(NARROW, 100 * E18, true);
    swap_in(&market, carol(), 1, E18);
    assert!(pool_row(&key(1, 2)).tick < NARROW.0);
    let args = open_range(NARROW, limits(amounts, amounts));
    let failure = moved_nothing(&market, || rejected(open_now(&market, &args)));
    let LiquidityFailure::PriceSlippageCheck { amount1, .. } = failure else {
        panic!("{failure:?}");
    };
    assert_eq!(amount1, nat(0));
    let needed = 1_199_947_202_932_782_783;
    let args = open_range(NARROW, limits((needed, 0), (needed, 0)));
    let ok = open_now(&market, &args).unwrap();
    assert_eq!(paid(&ok), (needed, 0));
    assert!(amount(&ok.liquidity) >= 100 * E18);
    assert_books();
}

/// Alice mints 1e18 over the narrow range: the position, what it took, its liquidity.
fn minted(market: &Market) -> (u64, (u128, u128), u128) {
    let ok = mint(market, alice(), NARROW, E18);
    (ok.position_id, paid(&ok), amount(&ok.liquidity))
}

/// Removes `liquidity` (all with `None`) of a fresh 1e18 position with a minimum one above
/// what the removal pays in `token` (0 or 1): refused. v4's burn and decrease slippage tests.
fn removal_refused_one_above_its_payment(liquidity: Option<u128>, token: usize) {
    let market = posm();
    let (id, took, owned) = minted(&market);
    let held = amounts_for(NARROW, liquidity.unwrap_or(owned), false);
    assert!(
        held.0 <= took.0 && held.1 <= took.1,
        "a removal rounds down"
    );
    let minimums = match token {
        0 => (held.0 + 1, 0),
        _ => (0, held.1 + 1),
    };
    let args = removal(id, liquidity, minimums);
    let failure = moved_nothing(&market, || run(remove_liquidity(&market.custody, &args)));
    assert_eq!(failure, slippage(held, minimums));
}

/// Removes `liquidity` (all with `None`) of a fresh 1e18 position with minimums of exactly
/// what it pays: paid, within 1 of what the mint took. A position closes when it has no
/// liquidity left.
fn removal_paid_its_exact_minimums(liquidity: Option<u128>) {
    let market = posm();
    let (id, took, owned) = minted(&market);
    let held = amounts_for(NARROW, liquidity.unwrap_or(owned), false);
    let ok = run(remove_liquidity(
        &market.custody,
        &removal(id, liquidity, held),
    ))
    .unwrap();
    assert_eq!((amount(&ok.amount0), amount(&ok.amount1)), held);
    assert!(took.0 - held.0 <= 1 && took.1 - held.1 <= 1);
    assert_eq!(ok.closed, liquidity.unwrap_or(owned) == owned);
    assert_books();
}

/// A swap moves the price below the range after the mint: the position holds token0 only, so
/// the minimum of token1 refuses the removal.
fn removal_refused_after_a_swap(liquidity: Option<u128>) {
    let market = posm();
    depth(&market);
    let (id, took, _) = minted(&market);
    swap_in(&market, carol(), 1, E18);
    let args = removal(id, liquidity, (took.0 - 1, took.1 - 1));
    let failure = moved_nothing(&market, || run(remove_liquidity(&market.custody, &args)));
    let LiquidityFailure::PriceSlippageCheck {
        amount0, amount1, ..
    } = failure
    else {
        panic!("{failure:?}");
    };
    assert_eq!(amount1, nat(0), "the swap sent token0 in and took token1");
    assert!(amount(&amount0) > took.0);
}

#[test]
fn burn_slippage_revert_amount0() {
    removal_refused_one_above_its_payment(None, 0);
}

#[test]
fn burn_slippage_revert_amount1() {
    removal_refused_one_above_its_payment(None, 1);
}

#[test]
fn burn_slippage_exact_does_not_revert() {
    removal_paid_its_exact_minimums(None);
}

#[test]
fn burn_slippage_revert_swap() {
    removal_refused_after_a_swap(None);
}

#[test]
fn decrease_liquidity_slippage_revert_amount0() {
    removal_refused_one_above_its_payment(Some(E18), 0);
}

#[test]
fn decrease_liquidity_slippage_revert_amount1() {
    removal_refused_one_above_its_payment(Some(E18), 1);
}

#[test]
fn decrease_liquidity_slippage_exact_does_not_revert() {
    removal_paid_its_exact_minimums(Some(E18));
}

#[test]
fn decrease_liquidity_slippage_revert_swap() {
    removal_refused_after_a_swap(Some(E18));
}

/// Alice's 100e18 over the wide range, increased with a maximum of 1 of `token` (0 or 1): the
/// add puts in 1 of each token, and the minimum of the other token refuses it.
fn increase_refused_for_a_maximum_of_one(token: usize) {
    let market = posm();
    let id = mint(&market, alice(), WIDE, 100 * E18).position_id;
    let needed = amounts_for(WIDE, 100 * E18, true);
    let (desired, minimums) = match token {
        0 => ((1, needed.1), (0, needed.1)),
        _ => ((needed.0, 1), (needed.0, 0)),
    };
    let args = add_to(id, limits(desired, minimums));
    let call = || rejected(run(add_liquidity(&market.custody, &args)));
    assert_eq!(moved_nothing(&market, call), slippage((1, 1), minimums));
}

#[test]
fn increase_liquidity_slippage_revert_amount0() {
    increase_refused_for_a_maximum_of_one(0);
}

#[test]
fn increase_liquidity_slippage_revert_amount1() {
    increase_refused_for_a_maximum_of_one(1);
}

#[test]
fn increase_liquidity_slippage_exact_does_not_revert() {
    let market = posm();
    let id = mint(&market, alice(), WIDE, 100 * E18).position_id;
    let amounts = amounts_for(WIDE, 10 * E18, true);
    assert_eq!(amounts.0, amounts.1, "symmetric liquidity");
    let ok = run(add_liquidity(
        &market.custody,
        &add_to(id, limits(amounts, amounts)),
    ))
    .unwrap();
    assert_eq!(paid(&ok), amounts);
    assert!(amount(&ok.liquidity_added) >= 10 * E18);
    assert_books();
}

/// The swap moves the price below the range: the add puts in token0 only and the minimum of
/// token1 refuses it; at the new price, 10e18 more liquidity costs Uniswap's
/// 299996249439153403 of token0.
#[test]
fn increase_liquidity_slippage_revert_swap() {
    let market = posm();
    depth(&market);
    let id = mint(&market, alice(), WIDE, 100 * E18).position_id;
    let amounts = amounts_for(WIDE, 10 * E18, true);
    swap_in(&market, carol(), 1, 10 * E18);
    assert!(pool_row(&key(1, 2)).tick < WIDE.0);
    let args = add_to(id, limits(amounts, amounts));
    let call = || rejected(run(add_liquidity(&market.custody, &args)));
    let failure = moved_nothing(&market, call);
    let LiquidityFailure::PriceSlippageCheck { amount1, .. } = failure else {
        panic!("{failure:?}");
    };
    assert_eq!(amount1, nat(0));
    let needed = 299_996_249_439_153_403;
    let args = add_to(id, limits((needed, 0), (needed, 0)));
    let ok = run(add_liquidity(&market.custody, &args)).unwrap();
    assert_eq!(paid(&ok), (needed, 0));
    assert!(amount(&ok.liquidity_added) >= 10 * E18);
    assert_books();
}

/// v4 mints by liquidity at fuzzed ranges; these ranges hold the price, sit above it, below
/// it, or end at it.
#[test]
fn fuzz_mint_with_liquidity_delta() {
    let market = posm();
    let cases = [
        (FULL_RANGE, 1_000_000),
        (NARROW, E18),
        ((-6_000, 60), 12_345 * E18),
        ((60, 600), 7 * E18),
        ((-600, -60), 7 * E18),
        ((-887_220, 0), 3 * E18),
        ((0, 887_220), 3 * E18),
    ];
    for (n, (range, liquidity)) in (0..).zip(cases) {
        let mut expected = dex_balances(&market, alice());
        let ok = mint(&market, alice(), range, liquidity);
        assert_eq!(ok.position_id, n, "the next number");
        let view = view(n);
        assert_eq!(view.owner, account_to_wire(&alice()));
        assert_eq!((view.tick_lower, view.tick_upper), range);
        assert_eq!(view.liquidity, ok.liquidity);
        expected[0] -= amount(&ok.amount0);
        expected[1] -= amount(&ok.amount1);
        assert_eq!(dex_balances(&market, alice()), expected);
    }
    assert_books();
}

#[test]
fn mint_exact_token_ratios() {
    let market = posm();
    let range = (-60, 60);
    let desired = (100 * E18, 100 * E18);
    let liquidity = get_liquidity_for_amounts(
        sqrt_at(0),
        sqrt_at(range.0),
        sqrt_at(range.1),
        U256::from(desired.0),
        U256::from(desired.1),
    )
    .unwrap();
    let ok = open_now(&market, &open_range(range, limits(desired, (0, 0)))).unwrap();
    assert_eq!((ok.position_id, ok.liquidity.clone()), (0, nat(liquidity)));
    assert_eq!(paid(&ok), desired);
    assert_eq!(
        dex_balances(&market, alice()),
        [RICH - desired.0, RICH - desired.1]
    );
    assert_eq!(view(0).owner, account_to_wire(&alice()));
    assert_books();
}

/// Also v4's `test_fuzz_burn_emptyPosition`: a position whose liquidity reaches zero closes at
/// once, so the burn is the removal. Each round trip loses at most 1 of each token.
#[test]
fn fuzz_burn_non_empty_position() {
    let market = posm();
    let cases = [
        (FULL_RANGE, 1_000_000),
        (NARROW, E18),
        ((-6_000, 60), 12_345 * E18),
        ((60, 600), 7 * E18),
        ((-600, -60), 7 * E18),
    ];
    for (range, liquidity) in cases {
        let start = dex_balances(&market, alice());
        let ok = mint(&market, alice(), range, liquidity);
        let id = ok.position_id;
        let held = amounts_for(range, amount(&ok.liquidity), false);
        let removed = run(remove_liquidity(
            &market.custody,
            &removal(id, None, (0, 0)),
        ))
        .unwrap();
        assert!(removed.closed);
        assert_eq!((amount(&removed.amount0), amount(&removed.amount1)), held);
        assert_eq!(
            read_state(|state| state.store.position(PositionId(id))),
            None
        );
        assert_eq!(
            run(remove_liquidity(
                &market.custody,
                &removal(id, None, (0, 0))
            )),
            Err(LiquidityFailure::PositionNotFound { position_id: id })
        );
        let end = dex_balances(&market, alice());
        assert!(
            start[0] - end[0] <= 1 && start[1] - end[1] <= 1,
            "{range:?}"
        );
    }
    assert_books();
}

/// Also v4's `test_fuzz_decreaseLiquidity_assertCollectedBalance`: a removal pays the principal
/// of the liquidity removed and every fee the position earned, and the balances move by what
/// the reply says.
#[test]
fn decrease_liquidity_collect_fees() {
    let market = posm();
    let ok = mint(&market, alice(), NARROW, 10 * E18);
    let (id, owned) = (ok.position_id, amount(&ok.liquidity));
    swap_in(&market, carol(), 1, E18 / 100);
    swap_in(&market, carol(), 2, E18 / 100);
    let owed = view(id);
    let fees = (amount(&owed.tokens_owed0), amount(&owed.tokens_owed1));
    assert!(fees.0 > 0 && fees.1 > 0);
    let before = dex_balances(&market, alice());
    let half = owned / 2;
    let held = amounts_for(NARROW, half, false);
    let removed = run(remove_liquidity(
        &market.custody,
        &removal(id, Some(half), (0, 0)),
    ))
    .unwrap();
    assert_eq!((amount(&removed.amount0), amount(&removed.amount1)), held);
    assert_eq!((amount(&removed.fees0), amount(&removed.fees1)), fees);
    assert_eq!(
        dex_balances(&market, alice()),
        [before[0] + held.0 + fees.0, before[1] + held.1 + fees.1]
    );
    let after = view(id);
    assert_eq!(amount(&after.liquidity), owned - half);
    assert_eq!((after.tokens_owed0, after.tokens_owed1), (nat(0), nat(0)));
    assert_books();
}

/// v4 decreases one position and mints another in one call and settles the difference; here
/// the removal pays into the DEX balance and the new position takes from it.
#[test]
fn decrease_increase_currency1_take_settle() {
    let market = posm();
    let (id, _, _) = minted(&market);
    let before = dex_balances(&market, alice());
    let removed = run(remove_liquidity(
        &market.custody,
        &removal(id, None, (0, 0)),
    ))
    .unwrap();
    let got = (amount(&removed.amount0), amount(&removed.amount1));
    let ok = mint(&market, alice(), (-120, 0), E18);
    assert_eq!(ok.amount0, nat(0), "no token0 in the new position");
    let took1 = amount(&ok.amount1);
    assert!(
        got.1 < took1,
        "the new position needs more token1 than the removal paid"
    );
    assert_eq!(
        dex_balances(&market, alice()),
        [before[0] + got.0, before[1] + got.1 - took1]
    );
    assert_books();
}

/// v4 increases from the amounts already settled; here they wait in the DEX balance.
#[test]
fn increase_from_deltas() {
    let market = posm();
    let ok = mint(&market, alice(), NARROW, 1_000 * E18);
    let deposit = 10 * E18;
    let args = add_to(ok.position_id, limits((deposit, deposit), (0, 0)));
    let added = run(add_liquidity(&market.custody, &args)).unwrap();
    let liquidity = get_liquidity_for_amounts(
        sqrt_at(0),
        sqrt_at(NARROW.0),
        sqrt_at(NARROW.1),
        U256::from(deposit),
        U256::from(deposit),
    )
    .unwrap();
    assert_eq!(added.liquidity_added, nat(liquidity));
    assert_eq!(added.liquidity, nat(amount(&ok.liquidity) + liquidity));
    assert_books();
}

/// v4's FeeCollection: alice's 10e18 over the narrow range, the only position, earns the whole
/// fee of a swap of 0.01e18 of token1, 0.3% of it; the view shows the fee owed and the
/// collection pays exactly that.
#[test]
fn collect_erc20() {
    let market = posm();
    let id = mint(&market, alice(), NARROW, 10 * E18).position_id;
    let fee = swap_in(&market, carol(), 2, E18 / 100);
    assert_eq!(fee, E18 / 100 * 3 / 1_000);
    let owed = view(id);
    assert_eq!(owed.tokens_owed0, nat(0));
    assert!(fee - amount(&owed.tokens_owed1) <= 1);
    let before = dex_balances(&market, alice());
    let collect = CollectFeesArgs {
        position_id: id,
        to: to_dex(),
    };
    let ok = run(collect_fees(&market.custody, &collect)).unwrap();
    assert_eq!((ok.fees0, ok.fees1.clone()), (nat(0), owed.tokens_owed1));
    assert_eq!(
        dex_balances(&market, alice()),
        [before[0], before[1] + amount(&ok.fees1)]
    );
    assert_books();
}

/// Alice's 3,000e18 and bob's 1,000e18 on the same range share a swap's fee three to one, and
/// each collection pays only its own position's share.
#[test]
fn collect_same_range_erc20() {
    let market = posm();
    let alice_id = mint(&market, alice(), NARROW, 3_000 * E18).position_id;
    let bob_id = mint(&market, bob(), NARROW, 1_000 * E18).position_id;
    let fee = swap_in(&market, carol(), 2, E18 / 100);
    for (owner, id, share) in [(alice(), alice_id, 3), (bob(), bob_id, 1)] {
        let before = dex_balances(&market, owner);
        market.env.set_caller(owner.owner);
        let collect = CollectFeesArgs {
            position_id: id,
            to: to_dex(),
        };
        let ok = run(collect_fees(&market.custody, &collect)).unwrap();
        market.env.set_caller(alice().owner);
        let fees1 = amount(&ok.fees1);
        assert_eq!(ok.fees0, nat(0));
        assert!(fees1 > 0 && (fee * share / 4).abs_diff(fees1) <= 1);
        assert_eq!(dex_balances(&market, owner), [before[0], before[1] + fees1]);
        assert_eq!(view(id).tokens_owed1, nat(0));
    }
    assert_books();
}

/// FeeCollection's `test_decreaseLiquidity_sameRange_exact`: alice removes all and bob half;
/// each gets the principal removed and its share of the fees of two swaps of 0.001e18.
#[test]
fn decrease_liquidity_same_range_exact() {
    let market = posm();
    let alice_ok = mint(&market, alice(), NARROW, 3_000 * E18);
    let bob_ok = mint(&market, bob(), NARROW, 1_000 * E18);
    let fees = [
        swap_in(&market, carol(), 1, E18 / 1_000),
        swap_in(&market, carol(), 2, E18 / 1_000),
    ];
    let tolerance = 1_000_000_000;
    for (owner, ok, part, share) in [(alice(), &alice_ok, 1, 3), (bob(), &bob_ok, 2, 1)] {
        let before = dex_balances(&market, owner);
        let liquidity = amount(&ok.liquidity) / part;
        market.env.set_caller(owner.owner);
        let args = removal(ok.position_id, Some(liquidity), (0, 0));
        run(remove_liquidity(&market.custody, &args)).unwrap();
        market.env.set_caller(alice().owner);
        let after = dex_balances(&market, owner);
        for (token, took) in [amount(&ok.amount0), amount(&ok.amount1)]
            .into_iter()
            .enumerate()
        {
            let expected = took / part + fees[token] * share / 4;
            assert!((after[token] - before[token]).abs_diff(expected) <= tolerance);
        }
    }
    assert_books();
}

/// v4's IncreaseLiquidity fixture: alice opens 3,000e18 and bob 1,000e18 of liquidity over the
/// wide range, and carol swaps 0.001e18 of each token in, so both positions earn fees in both
/// tokens and the price comes back near 1. Returns both positions and the fee of each swap.
fn earned_fees() -> (Market, u64, u64, [u128; 2]) {
    let market = posm();
    let alice_id = mint(&market, alice(), WIDE, 3_000 * E18).position_id;
    let bob_id = mint(&market, bob(), WIDE, 1_000 * E18).position_id;
    let fees = [
        swap_in(&market, carol(), 1, E18 / 1_000),
        swap_in(&market, carol(), 2, E18 / 1_000),
    ];
    (market, alice_id, bob_id, fees)
}

/// What v4 does in one increase that takes the earned fees: alice collects position `id`'s fees
/// to her DEX balance and adds `part` of each back from it. Returns the fees, what the add took,
/// and how her balances moved.
fn reinvest(
    market: &Market,
    id: u64,
    part: impl Fn(u128) -> u128,
) -> ((u128, u128), (u128, u128), [i128; 2]) {
    let before = dex_balances(market, alice());
    let collect = CollectFeesArgs {
        position_id: id,
        to: to_dex(),
    };
    let fees = run(collect_fees(&market.custody, &collect)).unwrap();
    let fees = (amount(&fees.fees0), amount(&fees.fees1));
    let args = add_to(id, limits((part(fees.0), part(fees.1)), (0, 0)));
    let took = paid(&run(add_liquidity(&market.custody, &args)).unwrap());
    let after = dex_balances(market, alice());
    let moved = [0, 1].map(|token| {
        i128::try_from(after[token]).unwrap() - i128::try_from(before[token]).unwrap()
    });
    assert_eq!(
        moved,
        [
            i128::try_from(fees.0).unwrap() - i128::try_from(took.0).unwrap(),
            i128::try_from(fees.1).unwrap() - i128::try_from(took.1).unwrap()
        ]
    );
    (fees, took, moved)
}

fn within_tolerance(moved: i128, expected: i128) -> bool {
    moved.abs_diff(expected) <= TOLERANCE
}

/// Alice puts half her fees back into the position and keeps the other half.
#[test]
fn increase_liquidity_with_collection_take_pair() {
    let (market, alice_id, _, _) = earned_fees();
    let (fees, _, moved) = reinvest(&market, alice_id, |fee| fee / 2);
    assert!(fees.0 > 0 && fees.1 > 0);
    assert!(within_tolerance(
        moved[0],
        i128::try_from(fees.0 / 2).unwrap()
    ));
    assert!(within_tolerance(
        moved[1],
        i128::try_from(fees.1 / 2).unwrap()
    ));
    assert_books();
}

/// Also the `_clear` and `_donate` variants: alice puts exactly her fees back, and her balances
/// barely move.
#[test]
fn increase_liquidity_with_exact_fees_take() {
    let (market, alice_id, _, _) = earned_fees();
    let (_, _, moved) = reinvest(&market, alice_id, |fee| fee);
    assert!(within_tolerance(moved[0], 0) && within_tolerance(moved[1], 0));
    assert_books();
}

/// Alice puts back half her fees and keeps half, three quarters of each swap's fee over two;
/// bob collects his quarter.
#[test]
fn increase_liquidity_same_range_with_excess_fees() {
    let (market, alice_id, bob_id, swap_fees) = earned_fees();
    let (_, _, moved) = reinvest(&market, alice_id, |fee| fee / 2);
    for token in [0, 1] {
        let kept = i128::try_from(swap_fees[token] * 3 / 4 / 2).unwrap();
        assert!(within_tolerance(moved[token], kept));
    }
    market.env.set_caller(bob().owner);
    let collect = CollectFeesArgs {
        position_id: bob_id,
        to: to_dex(),
    };
    let ok = run(collect_fees(&market.custody, &collect)).unwrap();
    assert!((swap_fees[0] / 4).abs_diff(amount(&ok.fees0)) <= 1);
    assert!((swap_fees[1] / 4).abs_diff(amount(&ok.fees1)) <= 1);
    assert_books();
}

/// Alice puts back twice her fees: her balances go down by about her fees.
#[test]
fn increase_liquidity_with_insufficient_fees() {
    let (market, alice_id, _, _) = earned_fees();
    let (fees, _, moved) = reinvest(&market, alice_id, |fee| fee * 2);
    assert!(within_tolerance(moved[0], -i128::try_from(fees.0).unwrap()));
    assert!(within_tolerance(moved[1], -i128::try_from(fees.1).unwrap()));
    assert_books();
}

/// A deposit of `amount` of `ledger(byte)` from the caller's wallet.
fn deposit_of(byte: u8, amount: u128) -> api::deposit::DepositArgs {
    api::deposit::DepositArgs {
        token: ledger(byte),
        amount: nat(amount),
        subaccount: None,
    }
}

/// `token`'s withdrawal of `amount` to the caller's wallet.
fn withdraw_of(byte: u8, amount: u128) -> api::withdraw::WithdrawArgs {
    api::withdraw::WithdrawArgs {
        token: ledger(byte),
        amount: nat(amount),
        subaccount: None,
        to: None,
    }
}

/// Two wallet adds whose first deposits landed wait on the ledger of their second token. A
/// bystander's withdrawal of token 1 always goes through: exits leave the landed deposits
/// out. A bystander's deposit of token 1, and a third add, may get TokenBusy: entries count
/// the landed deposits, which may come back as refunds. Token 2, whose ledger is slow, is busy
/// for both: its room of 2 is full.
#[test]
fn fix_a_held_second_leg_leaves_the_landed_token_free_for_withdrawals() {
    let market = market();
    let [token1, token2, ..] = market.tokens;
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_open_transfers_per_token = 2;
    });
    let mut adds = Vec::new();
    for block in [11u128, 12] {
        market.icrc.reply_transfer_from(executed_at(block));
        let held = market.icrc.hold_transfer_from();
        let args = open_args((1, 2), 1_000, 1_000, wallet());
        let custody = market.custody.clone();
        let mut call = start(async move { open_position(&custody, &args).await });
        assert!(call.poll().is_none(), "the second deposit waits");
        adds.push((call, held));
    }
    assert_eq!(
        [token1, token2]
            .map(|token| (used_room(token), crate::custody::used_room_for_exits(token))),
        [(2, 0), (2, 2)]
    );
    let carol = Account::new(user(3), None);
    fund(&market.env, carol, token1, 10_000);
    fund(&market.env, carol, token2, 10_000);
    market.env.set_caller(carol.owner);
    market.icrc.reply_transfer(executed_at(21));
    assert!(run(market.custody.withdraw(withdraw_of(1, 1_000))).is_ok());
    let busy = |byte| api::CommonError::TokenBusy {
        token: ledger(byte),
    };
    assert_eq!(
        run(market.custody.withdraw(withdraw_of(2, 1_000))),
        Err(api::withdraw::WithdrawError::Rejected(busy(2)))
    );
    assert_eq!(
        run(market.custody.deposit(deposit_of(1, 1_000))),
        Err(api::deposit::DepositError::Rejected(busy(1)))
    );
    market.env.set_caller(alice().owner);
    let third = open_args((1, 2), 1_000, 1_000, wallet());
    assert_eq!(
        run(open_position(&market.custody, &third)),
        Err(AddLiquidityError::Rejected(LiquidityFailure::TokenBusy {
            token: ledger(1)
        }))
    );
    for ((mut call, held), block) in adds.into_iter().zip([13u128, 14]) {
        held.send(executed_at(block)).unwrap();
        assert!(call.poll().unwrap().is_ok());
    }
    assert_eq!((used_room(token1), used_room(token2)), (0, 0));
    assert_books();
}

/// The reviewer's case: landed deposits of token 1 wait on token 2's slow ledger, then token
/// 2's deposits fail and the landed ones go back as refunds, which open without admission.
/// Entries counted the landed deposits all along, so the refunds stay within the entry part
/// of token 1's room, 3 of 4, and a withdrawal of token 1 is admitted throughout.
#[test]
fn fix_landed_deposits_that_turn_into_refunds_keep_withdrawals_admitted() {
    let market = market();
    let [token1, ..] = market.tokens;
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_open_transfers_per_token = 4;
    });
    let mut adds = Vec::new();
    for block in [11u128, 12, 13] {
        market.icrc.reply_transfer_from(executed_at(block));
        let held = market.icrc.hold_transfer_from();
        let args = open_args((1, 2), 1_000, 1_000, wallet());
        let custody = market.custody.clone();
        let mut call = start(async move { open_position(&custody, &args).await });
        assert!(call.poll().is_none(), "the second deposit waits");
        adds.push((call, held));
    }
    let carol = Account::new(user(3), None);
    fund(&market.env, carol, token1, 10_000);
    let rooms = || {
        (
            used_room(token1),
            crate::custody::used_room_for_exits(token1),
        )
    };
    // A bystander's deposit of token 1 is refused, its withdrawal goes through.
    let bystander = |block| {
        market.env.set_caller(carol.owner);
        assert_eq!(
            run(market.custody.deposit(deposit_of(1, 1_000))),
            Err(api::deposit::DepositError::Rejected(
                api::CommonError::TokenBusy { token: ledger(1) }
            ))
        );
        market.icrc.reply_transfer(executed_at(block));
        assert!(run(market.custody.withdraw(withdraw_of(1, 1_000))).is_ok());
        market.env.set_caller(alice().owner);
    };
    assert_eq!(rooms(), (3, 0));
    bystander(21);
    // Token 2's ledger refuses each second deposit: each landed deposit goes back.
    let refunds: Vec<_> = (0..3).map(|_| market.icrc.hold_transfer()).collect();
    let refused = TransferFromError::InsufficientAllowance { allowance: nat(0) };
    let mut calls = Vec::new();
    for (mut call, held) in adds {
        held.send(refusal(refused.clone())).unwrap();
        assert!(call.poll().is_none(), "the refund waits");
        calls.push(call);
    }
    assert_eq!(
        rooms(),
        (3, 3),
        "the refunds took the landed deposits' places"
    );
    bystander(22);
    for (release, block) in refunds.into_iter().zip([31u128, 32, 33]) {
        release.send(executed_at(block)).unwrap();
    }
    for mut call in calls {
        let reply = call.poll().unwrap();
        assert!(
            matches!(reply, Err(AddLiquidityError::DepositFailed { ref refunds, .. }) if refunds.len() == 1),
            "{reply:?}"
        );
    }
    assert_eq!(rooms(), (0, 0));
    assert_books();
}

/// A fresh market of tokens 1 and 2, each with fee `fee`. Alice opens position 0 with
/// `DEPTH` of both from her DEX balance, and carol swaps through it both ways, so it owes
/// fees in both tokens.
fn alice_position(fee: u128) -> Market {
    let (custody, env, icrc) = setup();
    let tokens = [1, 2, 3, 4, 5].map(|byte| {
        approve_info(
            &env,
            TokenInfo {
                fee,
                ..token_info(ledger(byte))
            },
        )
    });
    create_pool(&custody, 1, 2);
    for owner in [alice(), carol()] {
        fund(&env, owner, tokens[0], DEPTH);
        fund(&env, owner, tokens[1], DEPTH);
    }
    env.set_caller(alice().owner);
    let open = open_args((1, 2), DEPTH, DEPTH, dex_balance());
    run(open_position(&custody, &open)).unwrap();
    let market = Market {
        custody,
        env,
        icrc,
        tokens,
    };
    swap_in(&market, carol(), 1, 100_000);
    swap_in(&market, carol(), 2, 100_000);
    market
}

/// Bob's wallet, as a destination alice names.
fn to_bob() -> api::Destination {
    api::Destination::Wallet {
        account: Some(account_to_wire(&bob())),
    }
}

/// Every delivery of `deliveries` is a credit to alice; bob's DEX balance did not move.
fn all_credited_to_alice(market: &Market, deliveries: &[WireDelivery]) {
    assert_eq!(deliveries.len(), 2, "{deliveries:?}");
    for delivery in deliveries {
        let WireDelivery::DexBalance(credit) = delivery else {
            panic!("not a credit: {delivery:?}");
        };
        assert_eq!(credit.account, account_to_wire(&alice()));
    }
    assert_eq!(dex_balances(market, bob()), [0, 0]);
}

/// Alice collects and removes her position to bob's wallet. Its totals are at or below each
/// token's fee, so nothing goes out: alice, the owner, is credited, never bob.
#[test]
fn fix_review_totals_at_or_below_the_fee_stay_with_the_owner() {
    let market = alice_position(2 * DEPTH);
    let collect = CollectFeesArgs {
        position_id: 0,
        to: to_bob(),
    };
    let ok = run(collect_fees(&market.custody, &collect)).unwrap();
    all_credited_to_alice(&market, &ok.deliveries);
    let ok = run(remove_liquidity(&market.custody, &remove_all(to_bob()))).unwrap();
    all_credited_to_alice(&market, &ok.deliveries);
    assert!(market.icrc.calls().is_empty());
    assert_books();
}

/// Alice collects and removes her position to bob's wallet, and the ledger refuses every
/// transfer: the tokens come back to alice's DEX balance, the owner's, never to bob's.
#[test]
fn fix_review_a_refused_delivery_goes_back_to_the_owner() {
    let market = alice_position(10);
    let refused = TransferError::TemporarilyUnavailable;
    let before = dex_balances(&market, alice());
    let collect = CollectFeesArgs {
        position_id: 0,
        to: to_bob(),
    };
    for _ in 0..2 {
        market.icrc.reply_transfer(refusal(refused.clone()));
    }
    let ok = run(collect_fees(&market.custody, &collect)).unwrap();
    let fees = [amount(&ok.fees0), amount(&ok.fees1)];
    assert!(fees.iter().all(|fee| *fee > 10), "{fees:?}");
    for delivery in &ok.deliveries {
        let WireDelivery::Wallet(withdrawal) = delivery else {
            panic!("not a withdrawal: {delivery:?}");
        };
        assert_eq!(withdrawal.to, account_to_wire(&bob()));
        assert_eq!(withdrawal.status, WithdrawalStatus::Failed(refused.clone()));
    }
    let collected = dex_balances(&market, alice());
    assert_eq!(collected, [before[0] + fees[0], before[1] + fees[1]]);
    assert_eq!(dex_balances(&market, bob()), [0, 0]);
    for _ in 0..2 {
        market.icrc.reply_transfer(refusal(refused.clone()));
    }
    let ok = run(remove_liquidity(&market.custody, &remove_all(to_bob()))).unwrap();
    let removed = [amount(&ok.amount0), amount(&ok.amount1)];
    let after = dex_balances(&market, alice());
    assert_eq!(
        after,
        [collected[0] + removed[0], collected[1] + removed[1]]
    );
    assert_eq!(dex_balances(&market, bob()), [0, 0]);
    assert!(records().is_empty());
    assert_books();
}

/// Review R4: a wallet add of 1/6, token 6 on a ledger of another kind, whose ledger goes down
/// during token 6's allowance read (a lost answer to bob's withdrawal of token 6 closes its
/// switch). No deposit of token 6 is sent: the add is refused with `LedgerDown`, and token 1's
/// landed deposit goes back.
#[test]
fn fix_review_a_ledger_down_during_the_allowance_read_refunds_the_landed_leg() {
    let market = market();
    let [token1, ..] = market.tokens;
    let token6 = approve_info(
        &market.env,
        TokenInfo {
            ledger_kind: LedgerKind::Other,
            ..token_info(ledger(6))
        },
    );
    create_pool(&market.custody, 1, 6);
    fund(&market.env, bob(), token6, 10_000);
    let read = market.icrc.hold_allowance();
    market.icrc.reply_transfer_from(executed_at(11));
    let args = open_args((1, 6), 1_000, 1_000, wallet());
    let custody = market.custody.clone();
    let mut call = start(async move { open_position(&custody, &args).await });
    assert!(call.poll().is_none(), "the read waits");

    market.env.set_caller(bob().owner);
    market.icrc.reply_transfer(lost());
    let lost_withdrawal = run(market.custody.withdraw(api::withdraw::WithdrawArgs {
        token: ledger(6),
        amount: nat(1_000),
        subaccount: None,
        to: None,
    }));
    assert!(lost_withdrawal.is_ok(), "{lost_withdrawal:?}");
    market.env.set_caller(alice().owner);

    market.icrc.reply_transfer(executed_at(12));
    read.send(allowed()).unwrap();
    let reply = call.poll().unwrap();
    let Err(AddLiquidityError::Refunded { error, refunds }) = reply else {
        panic!("the landed leg goes back: {reply:?}");
    };
    assert_eq!(error, LiquidityFailure::LedgerDown { token: ledger(6) });
    assert_eq!(refunds.len(), 1);
    let sent: Vec<Principal> = market
        .icrc
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::TransferFrom { ledger, .. } => Some(ledger),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [ledger(1)], "no deposit of token 6 was sent");
    assert_eq!(used_room(token1), 0);
    assert_eq!(balance(alice(), token6), 0);
    assert_books();
}
