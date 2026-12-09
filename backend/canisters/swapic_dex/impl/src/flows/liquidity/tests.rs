use std::time::Duration;

use candid::{Nat, Principal};
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::{Credit, Withdrawal, WithdrawalStatus};
use swapic_dex_core::events::{FeesCollected, LiquidityRemoved};
use swapic_dex_core::types::{Account, Limits, PositionId, TokenInfo};

use super::*;
use crate::custody::fail_commits;
use crate::flows::testkit::wallet;
use crate::flows::testkit::*;
use crate::testing::{ledger, token_info, user};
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
    let Err(AddLiquidityError::DepositNotSaved { landed, message }) = reply else {
        panic!("the reply tells the truth: {reply:?}");
    };
    let block = |byte, index: u128| DepositBlock {
        token: ledger(byte),
        block_index: nat(index),
    };
    assert_eq!(landed, [block(1, 5), block(2, 6)]);
    assert!(message.contains("settle timer"), "{message}");
    assert_eq!(log_len(), start);
    assert_eq!(waiting(), 2);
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
    assert_eq!(
        call.poll(),
        Some(Err(AddLiquidityError::DepositPending {
            transfer_ids: ids,
            refunds: Vec::new(),
        }))
    );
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
fn a_removal_or_collection_whose_commit_fails_moves_nothing() {
    let market = market();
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

#[test]
fn collecting_pays_the_fees_the_position_earned() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 100_000);
    let swap = exact_input(&[1, 2], 100_000, 0, dex_balance(), to_dex());
    run(crate::flows::swap(&market.custody, &swap)).unwrap();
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
    let again = run(collect_fees(&market.custody, &collect)).unwrap();
    assert_eq!((again.fees0, again.deliveries), (nat(0), Vec::new()));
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
    let refused = |token| (token, DepositOutcome::Refused(TransferFromError::TooOld));
    let failed = |token| {
        (
            token,
            DepositOutcome::CallFailed {
                message: "down".to_string(),
            },
        )
    };
    let pending = |token, id| (token, DepositOutcome::Pending(TransferId(id)));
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
        }),
        "a lost answer comes first"
    );
    let sorted = sort(&checked, [pending(token1, 3), pending(token2, 4)]);
    assert_eq!(
        sorted.failed,
        Some(Unpaid::Pending {
            token: token1,
            transfers: vec![TransferId(3), TransferId(4)],
        })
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
        }
    );
    let pending = Unpaid::Pending {
        token: TokenId(1),
        transfers: vec![TransferId(2)],
    };
    let taken = GivenBack::Pending {
        transfer_ids: vec![8],
        refunds: Vec::new(),
    };
    assert_eq!(
        failed_reply(pending, blocks.clone(), taken),
        AddLiquidityError::DepositPending {
            transfer_ids: vec![2, 8],
            refunds: Vec::new(),
        }
    );
    assert_eq!(
        failed_reply(
            refused,
            blocks.clone(),
            GivenBack::NotSaved("lost".to_string())
        ),
        AddLiquidityError::DepositNotSaved {
            landed: blocks,
            message: "lost".to_string(),
        }
    );
}
