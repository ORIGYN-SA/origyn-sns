use std::time::Duration;

use alloy_primitives::U256;
use candid::{Nat, Principal};
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::quote::QuoteOk;
use swapic_dex_api_canister::{
    Credit, Delivery as WireDelivery, QuoteArgs, Withdrawal, WithdrawalStatus,
};
use swapic_dex_core::events::{self, RefundReason};
use swapic_dex_core::math::sqrt_price_math::{get_amount0_delta, get_amount1_delta};
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::types::{Account, IdCounters, LedgerKind, Limits, PoolState, TokenInfo};

use super::*;
use crate::custody::{fail_commits, used_room, with_waiting};
use crate::flows::checks::check_swap;
use crate::flows::testkit::*;
use crate::testing::{ledger, token_info, user, LedgerCall, Release, DEX, START};
use crate::wire::account_to_wire;

fn nat(value: u128) -> Nat {
    Nat::from(value)
}

fn swap_now(market: &Market, args: &SwapArgs) -> SwapResponse {
    run(swap(&market.custody, args))
}

fn quote_of(args: &QuoteArgs) -> QuoteOk {
    read_state(|state| crate::flows::quote(&state.store, args)).unwrap()
}

fn quote_in(ledgers: &[u8], amount_in: u128) -> QuoteOk {
    let (first, rest) = ledgers.split_first().unwrap();
    quote_of(&QuoteArgs::ExactInput {
        token_in: ledger(*first),
        path: path(rest),
        amount_in: nat(amount_in),
    })
}

fn quote_out(ledgers: &[u8], amount_out: u128) -> QuoteOk {
    let (last, rest) = ledgers.split_last().unwrap();
    quote_of(&QuoteArgs::ExactOutput {
        token_out: ledger(*last),
        path: path(rest),
        amount_out: nat(amount_out),
    })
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

fn withdrawal(transfer_id: u64, byte: u8, amount: u128, block: u128) -> WireDelivery {
    WireDelivery::Wallet(Withdrawal {
        transfer_id,
        to: account_to_wire(&alice()),
        token: ledger(byte),
        amount: nat(amount),
        fee: nat(10),
        status: WithdrawalStatus::Completed {
            block_index: nat(block),
        },
    })
}

/// The only event from `start` on.
fn only_event(start: u64) -> EventKind {
    let mut kinds = events_since(start);
    assert_eq!(kinds.len(), 1, "one event expected: {kinds:?}");
    kinds.remove(0)
}

/// The reasons of the refunds from `start` on.
fn refunds_since(start: u64) -> Vec<RefundReason> {
    events_since(start)
        .into_iter()
        .filter_map(|kind| match kind {
            EventKind::DepositRefunded { reason, .. } => Some(reason),
            _ => None,
        })
        .collect()
}

/// How many swaps were saved from `start` on.
fn swaps_since(start: u64) -> usize {
    events_since(start)
        .iter()
        .filter(|kind| matches!(kind, EventKind::Swapped(_)))
        .count()
}

fn swapped(kind: EventKind) -> Swapped {
    match kind {
        EventKind::Swapped(swapped) => *swapped,
        other => panic!("not a swap: {other:?}"),
    }
}

/// The ledger amounts of every call so far, with the ledger called.
fn ledger_amounts(market: &Market) -> Vec<(&'static str, Principal, u128)> {
    market
        .icrc
        .calls()
        .into_iter()
        .map(|call| match call {
            LedgerCall::TransferFrom { ledger, arg, .. } => {
                ("transfer_from", ledger, amount(&arg.amount))
            }
            LedgerCall::Transfer { ledger, arg, .. } => ("transfer", ledger, amount(&arg.amount)),
            other => panic!("unexpected ledger call {other:?}"),
        })
        .collect()
}

#[test]
fn a_dex_balance_swap_commits_once_and_calls_no_ledger() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let quote = quote_in(&[1, 2], 1_000);
    let start = log_len();
    let ok = swap_now(
        &market,
        &exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex()),
    )
    .unwrap();
    let out = amount(&quote.amount_out);
    assert!(out > 990 && out < 1_000, "{out}");
    assert_eq!(
        ok,
        SwapOk {
            amount_in: nat(1_000),
            amount_out: quote.amount_out,
            hops: quote.hops,
            delivery: credit(alice(), 2, out, out),
            refund: None,
            event_id: start,
        }
    );
    assert!(market.icrc.calls().is_empty());
    assert_eq!(balance(alice(), market.tokens[0]), 9_000);
    assert_eq!(balance(alice(), market.tokens[1]), out);
    let swapped = swapped(only_event(start));
    assert_eq!(
        (swapped.amount_in, swapped.amount_out, swapped.deposit),
        (1_000, out, None)
    );
    assert_books();
}

#[test]
fn a_four_hop_swap_runs_every_pool_in_order() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 100_000);
    let quote = quote_in(&[1, 2, 3, 4, 5], 50_000);
    let ok = swap_now(
        &market,
        &exact_input(&[1, 2, 3, 4, 5], 50_000, 0, dex_balance(), to_dex()),
    )
    .unwrap();
    assert_eq!(ok.amount_out, quote.amount_out);
    let hops: Vec<_> = ok
        .hops
        .iter()
        .map(|hop| (hop.token_in, hop.token_out))
        .collect();
    assert_eq!(
        hops,
        [(1, 2), (2, 3), (3, 4), (4, 5)].map(|(a, b)| (ledger(a), ledger(b)))
    );
    assert_eq!(ok.hops, quote.hops);
    assert_eq!(
        balance(alice(), market.tokens[4]),
        amount(&quote.amount_out)
    );
    for token in &market.tokens[1..4] {
        assert_eq!(balance(alice(), *token), 0, "nothing stays in between");
    }
    assert_books();
}

#[test]
fn an_exact_output_swap_lands_exactly_the_amount_out() {
    let market = market();
    fund(&market.env, alice(), market.tokens[2], 10_000);
    let quote = quote_out(&[3, 2, 1], 2_000);
    let ok = swap_now(
        &market,
        &exact_output(&[3, 2, 1], 2_000, 10_000, dex_balance(), to_dex()),
    )
    .unwrap();
    let paid = amount(&quote.amount_in);
    assert_eq!(
        (ok.amount_in, ok.amount_out.clone()),
        (nat(paid), nat(2_000))
    );
    assert_eq!(ok.delivery, credit(alice(), 1, 2_000, 2_000));
    assert_eq!(
        ok.refund, None,
        "a DEX balance keeps what the route did not take"
    );
    assert_eq!(balance(alice(), market.tokens[2]), 10_000 - paid);
    assert_books();
}

#[test]
fn a_wallet_swap_deposits_the_input_and_withdraws_what_lands() {
    let market = market();
    let quote = quote_in(&[1, 2], 1_000);
    let lands = amount(&quote.amount_out) - 10;
    market.icrc.reply_transfer_from(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, lands, wallet(), to_wallet());
    let ok = swap_now(&market, &args).unwrap();
    assert_eq!(ok.amount_out, nat(lands), "the amount out is what lands");
    assert_eq!(ok.delivery, withdrawal(0, 2, lands, 8));
    assert_eq!(
        ledger_amounts(&market),
        [
            ("transfer_from", ledger(1), 1_000),
            ("transfer", ledger(2), lands)
        ]
    );
    let swapped = swapped(events_since(start).remove(0));
    let deposit = swapped.deposit.unwrap();
    assert_eq!(
        (
            deposit.token,
            deposit.from,
            deposit.amount,
            deposit.block_index
        ),
        (market.tokens[0], alice(), 1_000, 7)
    );
    for token in market.tokens {
        assert_eq!(balance(alice(), token), 0);
    }
    assert!(records().is_empty() && waiting() == 0);
    assert_books();
}

#[test]
fn the_minimum_out_counts_what_lands_after_the_fee() {
    let market = market();
    let route_out = amount(&quote_in(&[1, 2], 1_000).amount_out);
    fund(&market.env, alice(), market.tokens[0], 1_000);
    let args = exact_input(&[1, 2], 1_000, route_out - 9, dex_balance(), to_wallet());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::TooLittleReceived {
            amount_out: nat(route_out - 10),
            amount_out_minimum: nat(route_out - 9),
        }
    );
    let args = exact_input(&[1, 2], 1_000, route_out, dex_balance(), to_dex());
    let ok = swap_now(&market, &args).unwrap();
    assert_eq!(ok.amount_out, nat(route_out), "a DEX balance pays no fee");
    assert_books();
}

#[test]
fn an_exact_output_to_a_wallet_produces_the_amount_plus_the_fee() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let quote = quote_out(&[1, 2], 510);
    market.icrc.reply_transfer(executed_at(3));
    let args = exact_output(&[1, 2], 500, 10_000, dex_balance(), to_wallet());
    let ok = swap_now(&market, &args).unwrap();
    assert_eq!(ok.amount_in, quote.amount_in);
    assert_eq!(ok.amount_out, nat(500));
    assert_eq!(ok.delivery, withdrawal(0, 2, 500, 3));
    assert_eq!(
        balance(alice(), market.tokens[0]),
        10_000 - amount(&quote.amount_in)
    );
    assert_eq!(ledger_amounts(&market), [("transfer", ledger(2), 500)]);
    assert_books();
}

#[test]
fn an_exact_output_from_a_wallet_sends_the_unused_input_back() {
    let market = market();
    let paid = amount(&quote_out(&[1, 2], 500).amount_in);
    market.icrc.reply_transfer_from(executed_at(3));
    market.icrc.reply_transfer(executed_at(4));
    let args = exact_output(&[1, 2], 500, 1_000, wallet(), to_dex());
    let ok = swap_now(&market, &args).unwrap();
    let unused = 1_000 - paid;
    assert_eq!(ok.delivery, credit(alice(), 2, 500, 500));
    assert_eq!(ok.refund, Some(withdrawal(0, 1, unused - 10, 4)));
    assert_eq!(
        ledger_amounts(&market),
        [
            ("transfer_from", ledger(1), 1_000),
            ("transfer", ledger(1), unused - 10)
        ]
    );
    assert_eq!(balance(alice(), market.tokens[0]), 0);
    assert_books();
}

#[test]
fn fix_reply_balance_after_is_the_committed_balance_of_a_swap() {
    // The unused input stays in the DEX balance and the output goes to the wallet. Another
    // call credits the payer while the output waits for its ledger: the credit shows the
    // balance the swap's commit left.
    let market = market();
    let paid = amount(&quote_out(&[1, 2], 510).amount_in);
    market.icrc.reply_transfer_from(executed_at(3));
    let held = market.icrc.hold_transfer();
    let args = exact_output(&[1, 2], 500, paid + 10, wallet(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    assert_eq!(balance(alice(), market.tokens[0]), 10);
    fund(&market.env, alice(), market.tokens[0], 7);
    held.send(executed_at(4)).unwrap();
    let ok = call.poll().unwrap().unwrap();
    assert_eq!(ok.refund, Some(credit(alice(), 1, 10, 10)));
    assert_eq!(balance(alice(), market.tokens[0]), 17);
    assert_books();
}

#[test]
fn an_unused_input_at_or_below_the_fee_stays_in_the_dex_balance() {
    let market = market();
    // To a wallet the route produces the amount out and the fee.
    let paid = amount(&quote_out(&[1, 2], 510).amount_in);
    market.icrc.reply_transfer_from(executed_at(3));
    market.icrc.reply_transfer(executed_at(4));
    let args = exact_output(&[1, 2], 500, paid + 10, wallet(), to_wallet());
    let ok = swap_now(&market, &args).unwrap();
    assert_eq!(ok.refund, Some(credit(alice(), 1, 10, 10)));
    assert_eq!(ok.delivery, withdrawal(0, 2, 500, 4));
    assert_eq!(balance(alice(), market.tokens[0]), 10);
    assert_books();
}

/// A wallet swap deposits before the swap's math runs, so an output that nothing would land
/// of after the fee is found once the deposit landed: the deposit goes back, here to the DEX
/// balance, as 8 is below the fee of a withdrawal. From a DEX balance the same swap is refused
/// with nothing moved.
#[test]
fn nothing_landing_after_the_fee_gives_the_deposit_back() {
    let market = market();
    let route_out = amount(&quote_in(&[1, 2], 8).amount_out);
    let below_fee = SwapFailure::AmountOutBelowFee {
        amount_out: nat(route_out),
        fee: nat(10),
    };
    market.icrc.reply_transfer_from(executed_at(3));
    let args = exact_input(&[1, 2], 8, 0, wallet(), to_wallet());
    let reply = swap_now(&market, &args);
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert_eq!(error, below_fee);
    assert_eq!(*refund, credit(alice(), 1, 8, 8));
    let args = exact_input(&[1, 2], 8, 0, dex_balance(), to_wallet());
    assert_eq!(refused_moving_nothing(&market, &args), below_fee);
    assert_books();
}

#[test]
fn a_dex_balance_without_the_input_refuses_the_swap() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 999);
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::Rejected(SwapFailure::InsufficientDexBalance {
            token: ledger(1),
            balance: nat(999),
            required: nat(1_000),
        }))
    );
}

/// An exact output from a DEX balance is refused for that balance when it holds less than
/// the maximum input, before the route is walked, even when the route would take less.
#[test]
fn fix_review_an_exact_output_needs_its_maximum_in_the_dex_balance() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 999);
    let args = exact_output(&[1, 2], 10, 1_000, dex_balance(), to_dex());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::InsufficientDexBalance {
            token: ledger(1),
            balance: nat(999),
            required: nat(1_000),
        }
    );
    let args = exact_output(&[1, 2], 10, 999, dex_balance(), to_dex());
    assert!(swap_now(&market, &args).is_ok());
    assert_books();
}

/// An exact output takes at least 1 of its input, so one whose maximum input is 0 is refused
/// in the checks, with `TooMuchRequested` for that least input: before admission, before any
/// deposit and before the route is walked, from a wallet as from a DEX balance, on one hop and
/// on two. Admission refuses every call that reaches a ledger here, so the reply shows the
/// checks came first. Nothing is reserved or stored, no ledger is called and no line is
/// logged. With a maximum of 1 the checks pass, and admission refuses.
#[test]
fn fix_review_an_exact_output_with_a_zero_maximum_is_refused_before_admission() {
    let market = market();
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 0;
    });
    let refusal = SwapFailure::TooMuchRequested {
        amount_in: nat(1),
        amount_in_maximum: nat(0),
    };
    let ends = [
        (wallet(), to_dex()),
        (wallet(), to_wallet()),
        (dex_balance(), to_dex()),
        (dex_balance(), to_wallet()),
    ];
    for ledgers in [&[1, 2][..], &[1, 2, 3]] {
        for (from, to) in ends.clone() {
            let args = exact_output(ledgers, 10, 0, from, to);
            let (failure, lines) = error_lines(|| refused_moving_nothing(&market, &args));
            assert_eq!(failure, refusal, "{ledgers:?}");
            assert!(lines.is_empty(), "{lines:?}");
            let rooms = market.tokens[..3].iter().map(|token| used_room(*token));
            assert!(rooms.into_iter().all(|room| room == 0));
            assert_eq!(waiting(), 0);
        }
    }
    let args = exact_output(&[1, 2], 10, 1, wallet(), to_dex());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::Rejected(SwapFailure::TooManyInFlight))
    );
    assert!(market.icrc.calls().is_empty());
}

/// Alice swaps from her DEX balance to bob's wallet and the ledger refuses the transfer: the
/// output comes back to alice's DEX balance, the payer's, never to bob's.
#[test]
fn fix_review_a_refused_output_goes_back_to_the_payer() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    let refused = icrc_ledger_types::icrc1::transfer::TransferError::TemporarilyUnavailable;
    market.icrc.reply_transfer(refusal(refused.clone()));
    let to_bob = api::Destination::Wallet {
        account: Some(account_to_wire(&bob())),
    };
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_bob);
    let ok = swap_now(&market, &args).unwrap();
    let WireDelivery::Wallet(withdrawal) = &ok.delivery else {
        panic!("not a withdrawal: {:?}", ok.delivery);
    };
    assert_eq!(withdrawal.to, account_to_wire(&bob()));
    assert_eq!(withdrawal.status, WithdrawalStatus::Failed(refused));
    let total = amount(&withdrawal.amount) + amount(&withdrawal.fee);
    assert_eq!(balance(alice(), market.tokens[1]), total);
    assert_eq!(balance(bob(), market.tokens[1]), 0);
    assert!(records().is_empty());
    assert_books();
}

#[test]
fn a_refused_deposit_ends_the_swap_with_nothing_saved() {
    let market = market();
    let error = TransferFromError::InsufficientAllowance { allowance: nat(5) };
    market.icrc.reply_transfer_from(refusal(error.clone()));
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::DepositFailed(error))
    );
    assert_eq!(log_len(), start);
    assert!(records().is_empty() && waiting() == 0);
}

#[test]
fn a_deposit_whose_ledger_cannot_be_called_ends_the_swap() {
    let market = market();
    market.icrc.reply_transfer_from(not_run());
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_dex());
    let reply = swap_now(&market, &args);
    assert!(
        matches!(reply, Err(SwapError::LedgerCallFailed { .. })),
        "{reply:?}"
    );
    assert_eq!(log_len(), start);
    assert!(records().is_empty() && waiting() == 0);
}

#[test]
fn a_lost_deposit_answer_replies_deposit_pending() {
    let market = market();
    market.icrc.reply_transfer_from(lost());
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_dex());
    let reply = swap_now(&market, &args);
    let [record] = &records()[..] else {
        panic!("the lost deposit is a journal record");
    };
    assert_eq!(
        reply,
        Err(SwapError::DepositPending {
            transfer_id: record.id.0,
            error: None,
        })
    );
    assert_eq!(balance(alice(), market.tokens[0]), 0);
    assert_books();
}

#[test]
fn a_swap_that_cannot_run_after_its_deposit_sends_it_back() {
    let market = market();
    let route_out = amount(&quote_in(&[1, 2], 1_000).amount_out);
    let held = market.icrc.hold_transfer_from();
    let args = exact_input(&[1, 2], 1_000, route_out - 10, wallet(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    // While the deposit is on its way, bob's swap moves the price against alice.
    fund(&market.env, bob(), market.tokens[0], 1_000_000);
    market.env.set_caller(bob().owner);
    let bobs = exact_input(&[1, 2], 1_000_000, 0, dex_balance(), to_dex());
    swap_now(&market, &bobs).unwrap();
    market.env.set_caller(alice().owner);
    let start = log_len();
    market.icrc.reply_transfer(executed_at(8));
    held.send(executed_at(7)).unwrap();
    let reply = call.poll().unwrap();
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert!(
        matches!(error, SwapFailure::TooLittleReceived { .. }),
        "{error:?}"
    );
    assert_eq!(*refund, withdrawal(0, 1, 990, 8));
    let reasons = refunds_since(start);
    assert!(
        matches!(&reasons[..], [RefundReason::OperationFailed { .. }]),
        "{reasons:?}"
    );
    assert_eq!(swaps_since(start), 0);
    assert_eq!(balance(alice(), market.tokens[0]), 0);
    assert_books();
}

#[test]
fn a_swap_past_its_deadline_after_the_deposit_sends_it_back() {
    let market = market();
    let held = market.icrc.hold_transfer_from();
    let mut args = exact_input(&[1, 2], 1_000, 0, wallet(), to_dex());
    args.deadline = Some(START + 1_000);
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    market.env.advance(Duration::from_secs(1));
    market.icrc.reply_transfer(executed_at(8));
    held.send(executed_at(7)).unwrap();
    let reply = call.poll().unwrap();
    assert!(
        matches!(
            reply,
            Err(SwapError::Refunded {
                error: SwapFailure::DeadlinePassed { .. },
                ..
            })
        ),
        "{reply:?}"
    );
    assert_books();
}

#[test]
fn a_swap_whose_commit_fails_sends_the_deposit_back() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    fail_commits(0, 1);
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let reply = swap_now(&market, &args);
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert!(
        matches!(error, SwapFailure::InternalError { .. }),
        "{error:?}"
    );
    assert_eq!(*refund, withdrawal(0, 1, 990, 8));
    assert_eq!(refunds_since(start).len(), 1);
    assert_eq!(swaps_since(start), 0);
    assert_books();
}

#[test]
fn a_swap_whose_commit_and_refund_both_fail_replies_deposit_not_saved() {
    let market = market();
    market.icrc.reply_transfer_from(executed_at(7));
    fail_commits(0, 2);
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let reply = swap_now(&market, &args);
    let Err(SwapError::DepositNotSaved {
        token,
        block_index,
        message,
    }) = reply
    else {
        panic!("the reply tells the truth: {reply:?}");
    };
    assert_eq!((token, block_index), (ledger(1), Some(nat(7))));
    assert_eq!(message, crate::flows::NOT_SAVED_MESSAGE);
    assert_eq!(log_len(), start, "nothing was saved");
    assert_eq!(waiting(), 1, "the deposit still waits for the settle timer");
    assert_books();
}

#[test]
fn a_dex_balance_swap_whose_commit_fails_moves_nothing() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    fail_commits(0, 1);
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    let reply = swap_now(&market, &args);
    assert!(
        matches!(
            reply,
            Err(SwapError::Rejected(SwapFailure::InternalError { .. }))
        ),
        "{reply:?}"
    );
    assert_eq!(log_len(), start);
    assert_eq!(balance(alice(), market.tokens[0]), 1_000);
}

#[test]
fn a_deposit_the_settle_timer_took_over_replies_deposit_pending() {
    let market = market();
    let late = market.icrc.hold_transfer_from();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    // The answer comes after the hold ran out: the settle timer took the call over and
    // sent it again.
    let _resend = market.icrc.hold_transfer_from();
    market.env.advance(Duration::from_secs(181));
    market.env.run_due_timers();
    let [record] = &records()[..] else {
        panic!("the timer saved the call as a record");
    };
    let start = log_len();
    late.send(executed_at(4)).unwrap();
    // The swap ran once the deposit landed, but could not be saved: the reply says so, and the
    // log line says why.
    let (reply, lines) = error_lines(|| call.poll());
    let Some(Err(SwapError::DepositPending {
        transfer_id,
        error: Some(SwapFailure::InternalError { message }),
    })) = reply
    else {
        panic!("the deposit is pending with the swap's error: {reply:?}");
    };
    assert_eq!(transfer_id, record.id.0);
    assert_eq!(message, "internal error");
    let [line] = &lines[..] else {
        panic!("one error line: {lines:?}");
    };
    assert!(line.starts_with("internal error: NotWaiting("), "{line}");
    assert_eq!(log_len(), start, "the timer's record settles it");
    assert_books();
}

#[test]
fn the_anonymous_caller_cannot_swap() {
    let market = market();
    market.env.set_caller(Principal::anonymous());
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::Rejected(SwapFailure::AnonymousCaller))
    );
}

#[test]
fn only_a_swap_that_reaches_a_ledger_is_admitted() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 0;
    });
    let to_wallet_args = exact_input(&[1, 2], 500, 0, dex_balance(), to_wallet());
    assert_eq!(
        swap_now(&market, &to_wallet_args),
        Err(SwapError::Rejected(SwapFailure::TooManyInFlight))
    );
    let dex_only = exact_input(&[1, 2], 500, 0, dex_balance(), to_dex());
    assert!(swap_now(&market, &dex_only).is_ok());
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 32;
        limits.max_open_transfers_per_token = 0;
    });
    assert_eq!(
        swap_now(&market, &to_wallet_args),
        Err(SwapError::Rejected(SwapFailure::TokenBusy {
            token: ledger(2)
        }))
    );
    let from_wallet = exact_input(&[1, 2], 500, 0, wallet(), to_dex());
    assert_eq!(
        swap_now(&market, &from_wallet),
        Err(SwapError::Rejected(SwapFailure::TokenBusy {
            token: ledger(1)
        }))
    );
    assert!(market.icrc.calls().is_empty());
}

#[test]
fn a_swap_reaches_the_ledgers_of_its_wallet_ends_only() {
    let market = market();
    let [token1, token2, ..] = market.tokens;
    let input = Opening::Deposit {
        token: token1,
        ledger: ledger(1),
    };
    let output = Opening::Withdrawal {
        token: token2,
        ledger: ledger(2),
    };
    let cases = [
        (dex_balance(), to_dex(), vec![]),
        (wallet(), to_dex(), vec![input]),
        (dex_balance(), to_wallet(), vec![output]),
        (wallet(), to_wallet(), vec![input, output]),
    ];
    for (from, to, expected) in cases {
        let args = exact_output(&[1, 2], 100, 200, from, to);
        let checked = read_state(|state| check_swap(&state.store, user(1), DEX, START, &args));
        assert_eq!(reached(&checked.unwrap()), expected);
    }
}

#[test]
fn the_refund_reply_tells_what_became_of_the_deposit() {
    let block = DepositBlock {
        token: ledger(1),
        block_index: nat(7),
    };
    let failure = SwapFailure::EmptyPath;
    let event = EventId(12);
    let reply = |given: GivenBack| {
        error_lines(|| refund_reply(failure.clone(), block.clone(), event, given))
    };
    let refund = credit(alice(), 1, 1_000, 1_000);
    assert_eq!(
        reply(GivenBack::Refunded(vec![refund.clone()])),
        (
            SwapError::Refunded {
                error: failure.clone(),
                refund: Box::new(refund),
            },
            Vec::new()
        )
    );
    let pending = GivenBack::Pending {
        transfer_ids: vec![5],
        refunds: Vec::new(),
    };
    assert_eq!(
        reply(pending),
        (
            SwapError::DepositPending {
                transfer_id: 5,
                error: Some(failure.clone()),
            },
            Vec::new()
        )
    );
    assert_eq!(
        reply(GivenBack::NotSaved("not saved".to_string())),
        (
            SwapError::DepositNotSaved {
                token: ledger(1),
                block_index: Some(nat(7)),
                message: "not saved".to_string(),
            },
            Vec::new()
        )
    );
}

#[test]
fn a_committed_refund_the_reply_cannot_show_is_an_internal_error_never_deposit_not_saved() {
    let block = DepositBlock {
        token: ledger(1),
        block_index: nat(7),
    };
    let failure = SwapFailure::EmptyPath;
    let unnamed = GivenBack::Pending {
        transfer_ids: Vec::new(),
        refunds: Vec::new(),
    };
    let cases = [
        (GivenBack::Refunded(Vec::new()), "committed as event 12"),
        (unnamed, "the settle timer took the deposit"),
    ];
    for (given, named) in cases {
        let (reply, lines) =
            error_lines(|| refund_reply(failure.clone(), block.clone(), EventId(12), given));
        let SwapError::Rejected(SwapFailure::InternalError { message }) = reply else {
            panic!("an internal error: {reply:?}");
        };
        assert_eq!(message, "internal error");
        let [line] = &lines[..] else {
            panic!("one error line: {lines:?}");
        };
        assert!(line.starts_with("internal error: "), "{line}");
        assert!(line.contains(named), "{line}");
        assert!(line.contains(&format!("{block:?}")), "{line}");
        assert!(line.contains("EmptyPath"), "{line}");
    }
}

/// The swap deposit's answer is lost and the DEX cannot save it: the tokens may land, so the
/// reply is DepositNotSaved with no block, never Rejected ("nothing moved"). The call waits
/// for the settle timer, which sends the deposit back once it learns it landed.
#[test]
fn a_swap_deposit_whose_lost_answer_the_dex_cannot_save_may_land() {
    let market = market();
    market.icrc.reply_transfer_from(lost());
    fail_commits(0, 1);
    let start = log_len();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let (reply, lines) = error_lines(|| run(swap(&market.custody, &args)));
    let not_saved = SwapError::DepositNotSaved {
        token: ledger(1),
        block_index: None,
        message: crate::custody::LOST_NOT_SAVED_MESSAGE.to_string(),
    };
    assert_eq!(reply, Err(not_saved));
    let [line] = &lines[..] else {
        panic!("one error line: {lines:?}");
    };
    assert!(
        line.contains("was lost and could not be saved (Commit(LogFull))"),
        "{line}"
    );
    assert_eq!((waiting(), records()), (1, Vec::new()));
    assert_eq!(log_len(), start);
    // It had landed: the settle timer saves the call and sends the deposit back once. The lost
    // answer closed the token's switch, so the run that saves the call reads the ledger's fee,
    // which opens it again, and the next run sends the call again.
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
    assert_eq!(refunds_since(start).len(), 1);
    assert_eq!(swaps_since(start), 0);
    assert_books();
}

/// A failure of the DEX before any ledger call moved nothing: Rejected with a logged
/// InternalError.
#[test]
fn a_swap_deposit_the_dex_cannot_send_is_an_internal_error() {
    let market = market();
    with_waiting(|waiting| waiting.set_next_attempt(u64::MAX));
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let (reply, lines) = error_lines(|| run(swap(&market.custody, &args)));
    let internal = SwapFailure::InternalError {
        message: "internal error".to_string(),
    };
    assert_eq!(reply, Err(SwapError::Rejected(internal)));
    assert_eq!(
        lines,
        ["internal error: every deposit attempt number is used"]
    );
    assert!(market.icrc.calls().is_empty());
    assert_eq!(waiting(), 0);
}

#[test]
fn a_deposit_that_was_never_sent_is_an_internal_error() {
    let reply = deposit_reply(None, ledger(1)).map(|_| ());
    assert!(
        matches!(
            reply,
            Err(SwapError::Rejected(SwapFailure::InternalError { .. }))
        ),
        "{reply:?}"
    );
}

/// The largest event a swap can write fits one reply, stored (`get_event_bytes`) and as its
/// candid view (`get_events`): four hops, the ceiling of `max_swap_steps` in crossed ticks,
/// both deliveries, and every number, account and tick at its full encoded size. The rows
/// are not a state a swap could reach; only their sizes matter here.
#[test]
fn the_largest_swap_event_at_the_step_ceiling_fits_one_reply() {
    use alloy_primitives::U256;
    use swapic_dex_api_canister::GetEventsArgs;
    use swapic_dex_core::events::{Delivery, HopRecord};
    use swapic_dex_core::journal::{Owner, RecordStart, TransferRecord, WithdrawalAmounts};
    use swapic_dex_core::math::tick_math::{MAX_SQRT_PRICE, MIN_TICK};
    use swapic_dex_core::route::SwapMode;
    use swapic_dex_core::types::{EventId, IdCounters, PoolId, PoolState, TickInfo, TransferId};

    use crate::state::config::{default_limits, limit_ranges};
    use crate::state::mutate_state;
    use crate::views::{event_bytes_page, events_page};

    /// The IC's reply limit.
    const REPLY_LIMIT: usize = 2 * 1024 * 1024;
    let market = market();
    let crossed = limit_ranges(&default_limits())
        .into_iter()
        .find(|(range, _)| range.name == "max_swap_steps")
        .map(|(range, _)| range.max)
        .unwrap();
    let wide = Principal::from_slice(&[0xEE; 29]);
    let full = Account::new(wide, Some([0xFF; 32]));
    let price = U256::from(MAX_SQRT_PRICE) - U256::ONE;
    let [first, .., last] = market.tokens;
    let (log_len, counters, pools) = read_state(|state| {
        let pools: Vec<(PoolId, PoolState)> = (0..4)
            .map(|id| (PoolId(id), state.store.pool(PoolId(id)).unwrap()))
            .collect();
        (state.log.len(), state.store.counters(), pools)
    });
    let ids = [0, 1].map(|n| TransferId(counters.next_transfer_id.0 + n));
    let start = RecordStart {
        purpose: Purpose::Swap,
        event: EventId(log_len),
        now: market.env.now(),
    };
    let amounts = WithdrawalAmounts {
        amount: u128::MAX / 2,
        fee: u128::MAX / 4,
    };
    let withdrawal = |id| {
        TransferRecord::withdrawal(id, last, full, Owner::Account(full), amounts, start).unwrap()
    };
    let delivery = |transfer| Delivery::Wallet {
        transfer,
        to: full,
        token: last,
        amount: amounts.amount,
        fee: amounts.fee,
    };
    let per_hop = crossed / 4;
    let changes = Changes {
        counters: Some(IdCounters {
            next_transfer_id: TransferId(ids[1].0 + 1),
            ..counters
        }),
        pools: pools
            .iter()
            .map(|(id, pool)| {
                let full_pool = PoolState {
                    sqrt_price_x96: price,
                    tick: MIN_TICK,
                    liquidity: u128::MAX,
                    fee_growth_global0_x128: U256::MAX,
                    fee_growth_global1_x128: U256::MAX,
                    reserve0: u128::MAX,
                    reserve1: u128::MAX,
                    ..*pool
                };
                (*id, full_pool)
            })
            .collect(),
        // Ticks beyond 2^16 from zero, so each takes its longest encoding.
        ticks: pools
            .iter()
            .flat_map(|(id, _)| (0..per_hop as i32).map(move |n| (*id, -887_220 + 60 * n)))
            .map(|(id, tick)| {
                let info = TickInfo {
                    liquidity_gross: u128::MAX,
                    liquidity_net: i128::MIN,
                    fee_growth_outside0_x128: U256::MAX,
                    fee_growth_outside1_x128: U256::MAX,
                };
                (id, tick, Some(info))
            })
            .collect(),
        balances: market
            .tokens
            .iter()
            .map(|token| (full, *token, u128::MAX))
            .collect(),
        protocol_fees: market
            .tokens
            .iter()
            .map(|token| (*token, u128::MAX))
            .collect(),
        transfers: ids.map(|id| (id, Some(withdrawal(id)))).to_vec(),
        ..Changes::default()
    };
    let hop = |(id, _): &(PoolId, PoolState)| HopRecord {
        pool: *id,
        zero_for_one: false,
        amount_in: u128::MAX,
        amount_out: u128::MAX,
        lp_fee: u128::MAX,
        protocol_fee: u128::MAX,
        sqrt_price_after: price,
        tick_after: MIN_TICK,
        liquidity_after: u128::MAX,
        steps: per_hop,
        initialized_ticks_crossed: per_hop,
    };
    let swapped = Swapped {
        from: full,
        source: Source::Wallet,
        mode: SwapMode::ExactOutput,
        token_in: first,
        token_out: last,
        amount_in: u128::MAX,
        amount_out: u128::MAX,
        amount_limit: u128::MAX,
        hops: pools.iter().map(hop).collect(),
        delivery: delivery(ids[0]),
        leftover: Some(delivery(ids[1])),
        deposit: Some(DepositReceipt {
            token: first,
            from: full,
            amount: u128::MAX,
            memo: [0xFF; 16],
            block_index: u128::MAX,
        }),
    };
    assert_eq!(changes.ticks.len() as u32, crossed);
    market.env.set_caller(wide);
    // A query's certificate, with its subnet delegation, takes a few kilobytes.
    market.env.set_certificate(Some(vec![0xAB; 8 * 1024]));
    let kind = EventKind::Swapped(Box::new(swapped));
    let id = mutate_state(|state| state.commit(&market.env, kind, changes)).unwrap();

    let args = GetEventsArgs {
        start: id.0,
        length: 1,
    };
    let (stored, bytes, views) = read_state(|state| {
        let stored = state.log.get(id).unwrap().len();
        (
            stored,
            event_bytes_page(state, &market.env, &args),
            events_page(state, &args),
        )
    });
    assert_eq!(bytes.blocks.len(), 1);
    assert!(views.events[0].kind.is_some(), "{:?}", views.events);
    let bytes_reply = candid::encode_one(&bytes).unwrap().len();
    let views_reply = candid::encode_one(&views).unwrap().len();
    println!(
        "the largest swap event: {stored} bytes stored, a get_event_bytes reply of \
         {bytes_reply} bytes, a get_events reply of {views_reply} bytes"
    );
    assert!(bytes_reply < REPLY_LIMIT, "{bytes_reply} bytes");
    assert!(views_reply < REPLY_LIMIT, "{views_reply} bytes");
}

// ICPSwap, 2 Dec 2026: 6,227 ICP drained from 21 pools. Its swap charged the caller's input
// only when the output was above zero, yet saved the pool's new price, tick, crossed ticks
// and fee growth either way (fixed in f840997, "reject zero-output swaps"). These tests
// replay those swaps here: each one is refused before anything is saved, or it pays.

/// Swaps `args` and checks that the swap was refused and moved nothing: every stored row and
/// the event log are as they were, and no ledger was called. Returns why it was refused.
fn refused_moving_nothing(market: &Market, args: &SwapArgs) -> SwapFailure {
    let (rows, events, calls) = (store_rows(), log_len(), market.icrc.calls().len());
    let reply = swap_now(market, args);
    assert_eq!(store_rows(), rows, "a refused swap changed the store");
    assert_eq!(log_len(), events, "a refused swap wrote an event");
    assert_eq!(
        market.icrc.calls().len(),
        calls,
        "a refused swap called a ledger"
    );
    match reply {
        Err(SwapError::Rejected(failure)) => failure,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn icpswap_2026_12_02_zero_output_swap_changes_nothing_on_one_hop() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    fund(&market.env, alice(), market.tokens[1], 1_000);
    // At price 1 the fee takes all of 1 unit, and 2 units buy less than 1 unit back.
    for (ledgers, amount_in) in [([1, 2], 1), ([1, 2], 2), ([2, 1], 1), ([2, 1], 2)] {
        let args = exact_input(&ledgers, amount_in, 0, dex_balance(), to_dex());
        assert_eq!(
            refused_moving_nothing(&market, &args),
            SwapFailure::ZeroOutput { pool: key(1, 2) }
        );
    }
    assert_books();
}

#[test]
fn icpswap_2026_12_02_zero_output_swap_changes_nothing_at_hop_2_of_3() {
    let (custody, env, icrc) = setup();
    let tokens = [1, 2, 3, 4, 5].map(|byte| approve(&env, byte));
    // Pool 2/3 prices token 2 at a millionth of token 3: what the first hop gives buys
    // nothing there.
    create_pool(&custody, 1, 2);
    create_pool_at(&custody, 2, 3, PRICE_ONE / U256::from(1_000));
    create_pool(&custody, 3, 4);
    for pair in [(1, 2), (2, 3), (3, 4)] {
        provide(&custody, &env, pair, DEPTH);
    }
    let market = Market {
        custody,
        env,
        icrc,
        tokens,
    };
    fund(&market.env, alice(), market.tokens[0], 1_000);
    let first_hop = amount(&quote_in(&[1, 2], 1_000).amount_out);
    assert!(first_hop > 990, "{first_hop}");
    let args = exact_input(&[1, 2, 3, 4], 1_000, 0, dex_balance(), to_dex());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::ZeroOutput { pool: key(2, 3) }
    );
    assert_eq!(balance(alice(), market.tokens[0]), 1_000);
    assert_books();
}

#[test]
fn icpswap_2026_12_02_zero_output_swap_changes_nothing_from_a_wallet() {
    let market = market();
    // 20 units of token 1 buy about 19 units of token 2 at price 1.
    let args = exact_input(&[1, 2], 20, 0, wallet(), to_dex());
    assert!(amount(&quote_in(&[1, 2], 20).amount_out) > 0);
    let held = market.icrc.hold_transfer_from();
    let mut call = {
        let (custody, args) = (market.custody.clone(), args.clone());
        start(async move { swap(&custody, &args).await })
    };
    // While the deposit is on its way, bob sells so much token 1 that 20 units of it buy
    // nothing.
    let sold = 4 * DEPTH;
    fund(&market.env, bob(), market.tokens[0], sold);
    market.env.set_caller(bob().owner);
    swap_now(
        &market,
        &exact_input(&[1, 2], sold, 0, dex_balance(), to_dex()),
    )
    .unwrap();
    market.env.set_caller(alice().owner);
    let (rows, start) = (store_rows(), log_len());
    market.icrc.reply_transfer(executed_at(8));
    held.send(executed_at(7)).unwrap();
    let reply = call.poll().unwrap();
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert_eq!(error, SwapFailure::ZeroOutput { pool: key(1, 2) });
    assert_eq!(*refund, withdrawal(0, 1, 10, 8), "20 less the fee of 10");
    // Nothing of the swap was saved: the deposit came in and went out again, and the only
    // events are its way back. The transfer counter moved for the refund.
    let after = store_rows();
    let moved = IdCounters {
        next_transfer_id: after.counters.next_transfer_id,
        ..rows.counters
    };
    assert_eq!(after.counters, moved, "only the refund took a transfer id");
    assert_eq!(
        StoreRows {
            counters: rows.counters,
            ..after
        },
        rows
    );
    assert_eq!(swaps_since(start), 0);
    let reasons = refunds_since(start);
    assert!(
        matches!(&reasons[..], [RefundReason::OperationFailed { .. }]),
        "{reasons:?}"
    );
    assert!(records().is_empty() && waiting() == 0);
    // Tried again, the deposit comes first and goes back again: no dry run guesses the
    // output before it.
    market.icrc.reply_transfer_from(executed_at(9));
    market.icrc.reply_transfer(executed_at(10));
    let reply = swap_now(&market, &args);
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert_eq!(error, SwapFailure::ZeroOutput { pool: key(1, 2) });
    assert_eq!(*refund, withdrawal(1, 1, 10, 10));
    assert_eq!(swaps_since(start), 0);
    assert!(records().is_empty() && waiting() == 0);
    assert_books();
}

/// Swaps `args`, which must commit, and checks that its event saved what the reply says.
fn committed_swap(market: &Market, args: &SwapArgs) -> SwapOk {
    let reply = swap_now(market, args);
    let Ok(ok) = reply else {
        panic!("the swap failed: {reply:?} {:?}", args.route)
    };
    let saved = swapped(events_since(ok.event_id).remove(0));
    assert_eq!(
        (saved.amount_in, saved.amount_out),
        (amount(&ok.amount_in), amount(&ok.amount_out))
    );
    ok
}

#[test]
fn icpswap_2026_12_02_no_price_move_without_payment() {
    let market = market();
    set_protocol_fee(&market.env, 4);
    for token in market.tokens {
        fund(&market.env, alice(), token, 10 * DEPTH);
    }
    let cases: [(&[u8], bool, u128); 10] = [
        (&[1, 2], true, 3),
        (&[2, 1], true, 50_000),
        (&[1, 2, 3, 4, 5], true, DEPTH / 2),
        (&[5, 4, 3], true, 999),
        (&[1, 2], false, 1),
        (&[2, 1], false, 1),
        (&[5, 4, 3, 2, 1], false, 1),
        (&[3, 2, 1], false, 77_777),
        (&[1, 2, 3, 4, 5], false, DEPTH / 100),
        (&[2, 3], true, 2 * DEPTH),
    ];
    for (ledgers, exact_in, amount_given) in cases {
        // An exact output's maximum is all alice holds of the input: her DEX balance must
        // hold it before the math runs.
        let max = balance(alice(), market.tokens[usize::from(ledgers[0]) - 1]);
        let args = match exact_in {
            true => exact_input(ledgers, amount_given, 0, dex_balance(), to_dex()),
            false => exact_output(ledgers, amount_given, max, dex_balance(), to_dex()),
        };
        let pools: Vec<api::PoolKey> = ledgers
            .windows(2)
            .map(|pair| key(pair[0].min(pair[1]), pair[0].max(pair[1])))
            .collect();
        let before: Vec<PoolState> = pools.iter().map(pool_row).collect();
        let (first, last) = (ledgers[0], ledgers[ledgers.len() - 1]);
        let token = |byte: u8| market.tokens[usize::from(byte) - 1];
        let paid_before = balance(alice(), token(first));
        let got_before = balance(alice(), token(last));
        let ok = committed_swap(&market, &args);
        let (paid, got) = (amount(&ok.amount_in), amount(&ok.amount_out));
        assert!(paid >= 1 && got >= 1, "{ok:?}");
        assert_eq!(balance(alice(), token(first)), paid_before - paid);
        assert_eq!(balance(alice(), token(last)), got_before + got);
        match exact_in {
            true => assert_eq!(paid, amount_given),
            false => assert_eq!(got, amount_given),
        }
        for ((hop, key), before) in ok.hops.iter().zip(&pools).zip(before) {
            assert_eq!(&hop.pool, key);
            let after = pool_row(key);
            let (hop_in, hop_out) = (amount(&hop.amount_in), amount(&hop.amount_out));
            let kept = hop_in - amount(&hop.protocol_fee);
            assert!(hop_in >= 1 && hop_out >= 1, "{hop:?}");
            let zero_for_one = hop.token_in == key.token0;
            let (reserve_in, reserve_out) = match zero_for_one {
                true => (
                    (before.reserve0, after.reserve0),
                    (before.reserve1, after.reserve1),
                ),
                false => (
                    (before.reserve1, after.reserve1),
                    (before.reserve0, after.reserve0),
                ),
            };
            assert_eq!(reserve_in.1, reserve_in.0 + kept, "{hop:?}");
            assert_eq!(reserve_out.1, reserve_out.0 - hop_out, "{hop:?}");
        }
    }

    // Pool 1/3 holds liquidity only over [60, 600], above its price: selling token 1 (price
    // down) finds none, buying it (price up) crosses the empty range [0, 60] and then pays.
    create_pool(&market.custody, 1, 3);
    fund(&market.env, bob(), market.tokens[0], DEPTH);
    market.env.set_caller(bob().owner);
    let above = OpenPositionArgs {
        tick_lower: 60,
        tick_upper: 600,
        ..open_args((1, 3), DEPTH, 0, dex_balance())
    };
    run(crate::flows::open_position(&market.custody, &above)).unwrap();
    market.env.set_caller(alice().owner);
    let gap = key(1, 3);
    let max = balance(alice(), market.tokens[0]).min(balance(alice(), market.tokens[2]));
    for amount_given in [1, 2, 3, 10, 1_000, 1_000_000] {
        for exact_in in [true, false] {
            let args = match exact_in {
                true => exact_input(&[1, 3], amount_given, 0, dex_balance(), to_dex()),
                false => exact_output(&[1, 3], amount_given, max, dex_balance(), to_dex()),
            };
            assert_eq!(
                refused_moving_nothing(&market, &args),
                SwapFailure::NotEnoughLiquidity { pool: gap },
                "{amount_given}"
            );
        }
    }
    let mut paid_some = false;
    for amount_given in [1, 2, 3, 10, 1_000, 1_000_000] {
        for exact_in in [true, false] {
            let args = match exact_in {
                true => exact_input(&[3, 1], amount_given, 0, dex_balance(), to_dex()),
                false => exact_output(&[3, 1], amount_given, max, dex_balance(), to_dex()),
            };
            let rows = store_rows();
            match swap_now(&market, &args) {
                Ok(ok) => {
                    assert!(amount(&ok.amount_out) > 0 && amount(&ok.amount_in) > 0);
                    assert!(pool_row(&gap).tick >= 60, "the swap reached the liquidity");
                    paid_some = true;
                }
                Err(SwapError::Rejected(failure)) => {
                    assert_eq!(failure, SwapFailure::ZeroOutput { pool: gap });
                    assert_eq!(store_rows(), rows);
                }
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    assert!(paid_some);
    assert_books();
}

// Uniswap v4-periphery's router tests (V4Router.t.sol, Payments.t.sol, and the swaps their gas
// twins run). The fixture is RoutingTestHelpers': the 0.3% pools 1/2, 2/3 and 3/4 at price 1,
// each with a liquidity of exactly 200e18 over the full range. A v4 plan's settle and take
// actions are a swap's source and destination here: settling from the caller is a wallet
// source and settling from the router's balance a DEX balance source; taking to the caller or
// to a recipient is a wallet destination, and leaving the output in the router for a later
// action is a DEX balance destination. The amounts are Uniswap's: a DEX balance pays and gets
// them exactly, and a wallet output lands less its ledger fee of 10.

const E18: u128 = 1_000_000_000_000_000_000;

/// What 1e18 in buys through one pool of the router fixture.
const ONE_HOP_OUT: u128 = 992_054_607_780_215_625;

/// What 1e18 out costs through one pool of the router fixture.
const ONE_HOP_IN: u128 = 1_008_049_273_448_486_163;

/// The router fixture, with alice holding 10e18 of every token in her DEX balance.
fn router_market() -> Market {
    let (custody, env, icrc) = setup();
    let tokens = [1, 2, 3, 4, 5].map(|byte| approve(&env, byte));
    let at = |tick| get_sqrt_price_at_tick(tick).unwrap();
    let (lower, price, upper) = (at(FULL_RANGE.0), at(0), at(FULL_RANGE.1));
    let liquidity = 200 * E18;
    let amount0 = get_amount0_delta(price, upper, liquidity, true).unwrap();
    let amount1 = get_amount1_delta(lower, price, liquidity, true).unwrap();
    let (amount0, amount1) = (amount0.to::<u128>(), amount1.to::<u128>());
    for (a, b) in [(1, 2), (2, 3), (3, 4)] {
        create_pool(&custody, a, b);
        fund(&env, bob(), tokens[usize::from(a - 1)], amount0);
        fund(&env, bob(), tokens[usize::from(b - 1)], amount1);
        env.set_caller(bob().owner);
        let args = open_args((a, b), amount0, amount1, dex_balance());
        let ok = run(crate::flows::open_position(&custody, &args)).unwrap();
        env.set_caller(alice().owner);
        assert_eq!(
            ok.liquidity,
            nat(liquidity),
            "pool {a}/{b} holds exactly 200e18"
        );
    }
    for token in tokens {
        fund(&env, alice(), token, 10 * E18);
    }
    Market {
        custody,
        env,
        icrc,
        tokens,
    }
}

/// `account`'s DEX balances of the five tokens.
fn dex_balances(market: &Market, account: Account) -> [u128; 5] {
    market.tokens.map(|token| balance(account, token))
}

/// Every ledger call so far: its kind, the ledger, the owner it charged or paid, the amount.
fn ledger_moves(market: &Market) -> Vec<(&'static str, Principal, Principal, u128)> {
    market
        .icrc
        .calls()
        .into_iter()
        .map(|call| match call {
            LedgerCall::TransferFrom { ledger, arg, .. } => {
                ("transfer_from", ledger, arg.from.owner, amount(&arg.amount))
            }
            LedgerCall::Transfer { ledger, arg, .. } => {
                ("transfer", ledger, arg.to.owner, amount(&arg.amount))
            }
            other => panic!("unexpected ledger call {other:?}"),
        })
        .collect()
}

/// Swaps `args` from alice's DEX balance to it along `route`: the reply's amounts are `paid`
/// and `got`, the first token of the route went down by `paid` and the last up by `got`, every
/// other balance stayed (nothing is left in between), and no ledger was called.
fn balance_to_balance(market: &Market, args: &SwapArgs, route: &[u8], paid: u128, got: u128) {
    let mut expected = dex_balances(market, alice());
    let ok = committed_swap(market, args);
    assert_eq!((amount(&ok.amount_in), amount(&ok.amount_out)), (paid, got));
    expected[usize::from(route[0] - 1)] -= paid;
    expected[usize::from(route[route.len() - 1] - 1)] += got;
    assert_eq!(dex_balances(market, alice()), expected);
    assert!(market.icrc.calls().is_empty());
    assert_books();
}

fn to_bob_wallet() -> api::Destination {
    api::Destination::Wallet {
        account: Some(account_to_wire(&bob())),
    }
}

/// Also v4's `test_swapExactInput_revertsForAmountOut` and Payments'
/// `test_exactIn_takeAll_revertsSlippage`: a minimum of one more than the route pays.
#[test]
fn swap_exact_input_single_reverts_for_amount_out() {
    let market = router_market();
    let args = exact_input(&[1, 2], E18, ONE_HOP_OUT + 1, dex_balance(), to_dex());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::TooLittleReceived {
            amount_out: nat(ONE_HOP_OUT),
            amount_out_minimum: nat(ONE_HOP_OUT + 1),
        }
    );
    let args = exact_input(&[1, 2], E18, ONE_HOP_OUT, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2], E18, ONE_HOP_OUT);
}

/// v4 caps what SETTLE_ALL may take; a DEX balance pays at most what it holds.
#[test]
fn exact_in_settle_all_reverts_slippage() {
    let market = router_market();
    let carol = Account::new(user(3), None);
    fund(&market.env, carol, market.tokens[0], E18 - 1);
    market.env.set_caller(carol.owner);
    let args = exact_input(&[1, 2], E18, 0, dex_balance(), to_dex());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::InsufficientDexBalance {
            token: ledger(1),
            balance: nat(E18 - 1),
            required: nat(E18),
        }
    );
}

/// Also v4's `test_swapExactIn_1Hop_zeroForOne` and the swaps of its gas twins: the input
/// comes from the caller's wallet and the output goes back to it.
#[test]
fn swap_exact_input_single_zero_for_one_take_to_msg_sender() {
    let market = router_market();
    let before = dex_balances(&market, alice());
    market.icrc.reply_transfer_from(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    let args = exact_input(&[1, 2], E18, 0, wallet(), to_wallet());
    let ok = committed_swap(&market, &args);
    assert_eq!(ok.hops[0].amount_out, nat(ONE_HOP_OUT));
    assert_eq!(
        ok.amount_out,
        nat(ONE_HOP_OUT - 10),
        "what lands after the fee"
    );
    assert_eq!(
        ledger_moves(&market),
        [
            ("transfer_from", ledger(1), user(1), E18),
            ("transfer", ledger(2), user(1), ONE_HOP_OUT - 10)
        ]
    );
    assert_eq!(
        dex_balances(&market, alice()),
        before,
        "the DEX kept nothing"
    );
    assert_books();
}

/// Also Payments' gas twins of a recipient output, from the wallet and from the DEX balance.
#[test]
fn swap_exact_input_single_zero_for_one_take_to_recipient() {
    let market = router_market();
    let (alice_before, bob_before) = (dex_balances(&market, alice()), dex_balances(&market, bob()));
    market.icrc.reply_transfer_from(executed_at(7));
    market.icrc.reply_transfer(executed_at(8));
    committed_swap(
        &market,
        &exact_input(&[1, 2], E18, 0, wallet(), to_bob_wallet()),
    );
    assert_eq!(dex_balances(&market, alice()), alice_before);
    market.icrc.reply_transfer(executed_at(9));
    let args = exact_input(&[1, 2], E18, 0, dex_balance(), to_bob_wallet());
    let ok = committed_swap(&market, &args);
    let second_out = amount(&ok.hops[0].amount_out);
    assert!(second_out < ONE_HOP_OUT, "the first swap moved the price");
    assert_eq!(
        ledger_moves(&market),
        [
            ("transfer_from", ledger(1), user(1), E18),
            ("transfer", ledger(2), user(2), ONE_HOP_OUT - 10),
            ("transfer", ledger(2), user(2), second_out - 10)
        ]
    );
    let mut expected = alice_before;
    expected[0] -= E18;
    assert_eq!(dex_balances(&market, alice()), expected);
    assert_eq!(
        dex_balances(&market, bob()),
        bob_before,
        "bob's output went to his wallet"
    );
    assert_books();
}

/// Also v4's `test_swapExactInputSingle_zeroForOne_takeToRouter`: the output stays in the DEX
/// for the caller's next call, and only the input's ledger is called.
#[test]
fn swap_exact_input_single_zero_for_one_take_all_to_router() {
    let market = router_market();
    let mut expected = dex_balances(&market, alice());
    market.icrc.reply_transfer_from(executed_at(7));
    let ok = committed_swap(&market, &exact_input(&[1, 2], E18, 0, wallet(), to_dex()));
    assert_eq!(
        ok.amount_out,
        nat(ONE_HOP_OUT),
        "a DEX balance gets the whole output"
    );
    expected[1] += ONE_HOP_OUT;
    assert_eq!(dex_balances(&market, alice()), expected);
    assert_eq!(
        ledger_moves(&market),
        [("transfer_from", ledger(1), user(1), E18)]
    );
    assert_books();
}

/// Also v4's `test_swap_settleRouterBalance_swapOpenDelta` and Payments' gas twin of a swap
/// paid from the router's balance: the input comes from the DEX balance, the wallet pays
/// nothing, and the output goes to the wallet.
#[test]
fn settle_from_router_take_all() {
    let market = router_market();
    let mut expected = dex_balances(&market, alice());
    market.icrc.reply_transfer(executed_at(8));
    let ok = committed_swap(
        &market,
        &exact_input(&[1, 2], E18, 0, dex_balance(), to_wallet()),
    );
    assert_eq!(ok.amount_out, nat(ONE_HOP_OUT - 10));
    expected[0] -= E18;
    assert_eq!(dex_balances(&market, alice()), expected);
    assert_eq!(
        ledger_moves(&market),
        [("transfer", ledger(2), user(1), ONE_HOP_OUT - 10)]
    );
    assert_books();
}

/// Also v4's `test_swapExactIn_1Hop_oneForZero` and its gas twin.
#[test]
fn swap_exact_input_single_one_for_zero() {
    let market = router_market();
    let args = exact_input(&[2, 1], E18, ONE_HOP_OUT, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[2, 1], E18, ONE_HOP_OUT);
}

/// The middle token's balance stays as it was: nothing is left between the hops.
#[test]
fn swap_exact_in_2_hops() {
    let market = router_market();
    let args = exact_input(&[1, 2, 3], E18, 0, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2, 3], E18, 984_211_133_872_795_298);
}

#[test]
fn swap_exact_in_3_hops() {
    let market = router_market();
    let args = exact_input(&[1, 2, 3, 4], E18, 0, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2, 3, 4], E18, 976_467_664_490_096_191);
}

/// Also v4's `test_swapExactOut_revertsForAmountIn` and Payments'
/// `test_exactOut_settleAll_revertsSlippage`: a maximum of one less than the route needs.
#[test]
fn swap_exact_output_single_reverts_for_amount_in() {
    let market = router_market();
    let args = exact_output(&[1, 2], E18, ONE_HOP_IN - 1, dex_balance(), to_dex());
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::TooMuchRequested {
            amount_in: nat(ONE_HOP_IN),
            amount_in_maximum: nat(ONE_HOP_IN - 1),
        }
    );
}

/// Also v4's `test_swapExactOut_1Hop_zeroForOne`, the swaps of its gas twins, and Payments'
/// `test_exactOut_takeAll_settleAll_succeedsExactAmount`: a maximum of exactly the input passes.
#[test]
fn swap_exact_output_single_zero_for_one() {
    let market = router_market();
    let args = exact_output(&[1, 2], E18, ONE_HOP_IN, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2], ONE_HOP_IN, E18);
}

/// v4 settles the open delta: an exact output takes the input the swap needs, never its
/// maximum.
#[test]
fn swap_exact_output_single_swap_open_delta() {
    let market = router_market();
    let args = exact_output(&[1, 2], E18, ONE_HOP_IN + 1, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2], ONE_HOP_IN, E18);
}

/// Also v4's `test_swapExactOut_1Hop_oneForZero` and its gas twin.
#[test]
fn swap_exact_output_single_one_for_zero() {
    let market = router_market();
    let args = exact_output(&[2, 1], E18, ONE_HOP_IN, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[2, 1], ONE_HOP_IN, E18);
}

#[test]
fn swap_exact_out_2_hops() {
    let market = router_market();
    let args = exact_output(&[1, 2, 3], E18, 2 * E18, dex_balance(), to_dex());
    balance_to_balance(&market, &args, &[1, 2, 3], 1_016_204_441_757_464_409, E18);
}

#[test]
fn swap_exact_out_3_hops() {
    let market = router_market();
    let args = exact_output(&[1, 2, 3, 4], E18, 2 * E18, dex_balance(), to_dex());
    balance_to_balance(
        &market,
        &args,
        &[1, 2, 3, 4],
        1_024_467_570_922_834_110,
        E18,
    );
}

/// Starts a wallet swap of 1,000 from `ledger(input)` to the caller's wallet in token 2, whose
/// deposit waits until the test answers through the returned handle.
fn held_swap_into_2(market: &Market, input: u8) -> (Running<SwapResponse>, Release<DepositReply>) {
    let answer = market.icrc.hold_transfer_from();
    let args = exact_input(&[input, 2], 1_000, 0, wallet(), to_wallet());
    let custody = market.custody.clone();
    let mut call = start(async move { swap(&custody, &args).await });
    assert!(call.poll().is_none(), "the swap waits on its deposit");
    (call, answer)
}

/// The answer of one icrc2_transfer_from.
type DepositReply = crate::ledger::LedgerOutcome<Nat, TransferFromError>;

/// A wallet swap to a wallet holds a place for its output in the output token's room from its
/// admission until the commit opens the withdrawal. Two swaps into token 2 waiting on their
/// deposits fill its room of 2, so a third is refused before it deposits; a refused deposit
/// gives the place back, and each commit's withdrawal takes the place of its reservation.
#[test]
fn fix_wallet_swap_output_reserves_room() {
    let market = market();
    let [token1, token2, token3, ..] = market.tokens;
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_open_transfers_per_token = 2;
    });
    let into_2 = |input| exact_input(&[input, 2], 1_000, 0, wallet(), to_wallet());
    market
        .icrc
        .reply_transfer_from(refusal(TransferFromError::InsufficientAllowance {
            allowance: nat(0),
        }));
    assert!(matches!(
        swap_now(&market, &into_2(1)),
        Err(SwapError::DepositFailed(_))
    ));
    assert_eq!(used_room(token2), 0);
    let (mut calls, answers): (Vec<_>, Vec<_>) =
        [held_swap_into_2(&market, 1), held_swap_into_2(&market, 3)]
            .into_iter()
            .unzip();
    assert_eq!(
        (used_room(token1), used_room(token2), used_room(token3)),
        (1, 2, 1)
    );
    assert_eq!(
        swap_now(&market, &into_2(1)),
        Err(SwapError::Rejected(SwapFailure::TokenBusy {
            token: ledger(2)
        }))
    );
    // A swap into another token still starts.
    market.icrc.reply_transfer_from(executed_at(9));
    market.icrc.reply_transfer(executed_at(10));
    assert!(swap_now(
        &market,
        &exact_input(&[1, 2, 3], 1_000, 0, wallet(), to_wallet())
    )
    .is_ok());
    let withdrawals: Vec<_> = (0..2).map(|_| market.icrc.hold_transfer()).collect();
    for ((call, answer), block) in calls.iter_mut().zip(answers).zip([11u128, 12]) {
        answer.send(executed_at(block)).unwrap();
        assert!(call.poll().is_none(), "the withdrawal waits");
    }
    assert_eq!((used_room(token1), used_room(token2)), (0, 2));
    for (release, block) in withdrawals.into_iter().zip([13u128, 14]) {
        release.send(executed_at(block)).unwrap();
    }
    for mut call in calls {
        assert!(call.poll().unwrap().is_ok());
    }
    assert_eq!(
        (used_room(token1), used_room(token2), used_room(token3)),
        (0, 0, 0)
    );
    assert_books();
}

/// Dustin's flood at the default limits: 32 principals try to keep 1,000 wallet swaps from
/// tokens 1 and 3 into token 2 in flight, each with no approval, so its deposit is held and
/// then refused. Each swap deposits, so it is an entry for token 2 as well: the places held
/// for their outputs fill only the entry part of token 2's room (750 of 1,000), and the last
/// 250 are refused. Bob's withdrawal of token 2 and his DEX balance swap into token 2, both
/// exits, still go through. Once the deposits are refused, no attacker holds anything.
#[test]
fn fix_review_held_wallet_swaps_cannot_take_the_exit_share_of_their_output() {
    let market = market();
    let [token1, token2, token3, ..] = market.tokens;
    let releases: Vec<_> = (0..1_000)
        .map(|_| market.icrc.hold_transfer_from())
        .collect();
    let mut held = Vec::new();
    let mut refused = 0;
    for index in 0..1_000u32 {
        let attacker = user(10 + u8::try_from(index / 32).unwrap());
        market.env.set_caller(attacker);
        let input = if index % 2 == 0 { 1 } else { 3 };
        let args = exact_input(&[input, 2], 1_000, 0, wallet(), to_wallet());
        let custody = market.custody.clone();
        let mut call = start(async move { swap(&custody, &args).await });
        match call.poll() {
            None => held.push(call),
            Some(reply) => {
                assert_eq!(
                    reply,
                    Err(SwapError::Rejected(SwapFailure::TokenBusy {
                        token: ledger(2)
                    }))
                );
                refused += 1;
            }
        }
    }
    assert_eq!((held.len(), refused), (750, 250));
    assert_eq!(used_room(token2), 750);
    market.env.set_caller(bob().owner);
    fund(&market.env, bob(), token2, 1_000);
    market.icrc.reply_transfer(executed_at(1));
    let withdraw = api::withdraw::WithdrawArgs {
        token: ledger(2),
        amount: nat(500),
        subaccount: None,
        to: None,
    };
    assert!(run(market.custody.withdraw(withdraw)).is_ok());
    fund(&market.env, bob(), token1, 1_000);
    market.icrc.reply_transfer(executed_at(2));
    let into_2 = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_wallet());
    assert!(swap_now(&market, &into_2).is_ok());
    for release in releases {
        let _ = release.send(refusal(TransferFromError::InsufficientAllowance {
            allowance: nat(0),
        }));
    }
    for mut call in held {
        assert!(matches!(
            call.poll().unwrap(),
            Err(SwapError::DepositFailed(_))
        ));
    }
    for index in 0..32u8 {
        let attacker = Account::new(user(10 + index), None);
        for token in [token1, token2, token3] {
            assert_eq!(balance(attacker, token), 0);
        }
    }
    assert_eq!(
        (used_room(token1), used_room(token2), used_room(token3)),
        (0, 0, 0)
    );
    assert_books();
}

/// While the ledger of token 2 is down, swaps on DEX balances go on, into token 2 too, and a
/// swap that would deposit or withdraw token 2 is refused at once with nothing written.
#[test]
fn fix_review_dex_balance_trading_goes_on_while_a_ledger_is_down() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    fund(&market.env, alice(), market.tokens[1], 10_000);
    market
        .icrc
        .reply_transfer(crate::ledger::LedgerOutcome::CalleeFailed {
            reject_code: 5,
            message: swapic_dex_core::journal::ErrorText::new("the ledger is stopped"),
        });
    let withdraw = api::withdraw::WithdrawArgs {
        token: ledger(2),
        amount: nat(100),
        subaccount: None,
        to: None,
    };
    assert!(run(market.custody.withdraw(withdraw)).is_ok());
    let down = Err(SwapError::Rejected(SwapFailure::LedgerDown {
        token: ledger(2),
    }));
    let before = log_len();
    for args in [
        exact_input(&[1, 2], 1_000, 0, dex_balance(), to_wallet()),
        exact_input(&[2, 1], 1_000, 0, wallet(), to_dex()),
    ] {
        assert_eq!(swap_now(&market, &args), down);
    }
    assert_eq!(log_len(), before, "a refused swap commits nothing");
    let calls = market.icrc.calls().len();
    for args in [
        exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex()),
        exact_input(&[2, 1], 1_000, 0, dex_balance(), to_dex()),
    ] {
        assert!(swap_now(&market, &args).is_ok());
    }
    assert_eq!(market.icrc.calls().len(), calls, "no ledger call");
    assert_books();
}

/// A wallet swap from a token on a ledger of another kind reads the allowance first, an await,
/// and runs its checks again once the read answers. A guardian that paused the input token
/// meanwhile refuses the swap: no deposit is sent, nothing moves, and the places held for its
/// deposit and its output go back.
#[test]
fn fix_a_pause_during_the_allowance_read_refuses_a_wallet_swap() {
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
    provide(&market.custody, &market.env, (1, 6), DEPTH);
    let read = market.icrc.hold_allowance();
    let args = exact_input(&[6, 1], 1_000, 0, wallet(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    assert!(call.poll().is_none(), "the read waits");
    assert_eq!((used_room(token6), used_room(token1)), (1, 1));
    pause_token(&market.env, token6, true);
    read.send(allowed()).unwrap();
    assert_eq!(
        call.poll().unwrap(),
        Err(SwapError::Rejected(SwapFailure::TokenPaused {
            token: ledger(6)
        }))
    );
    let sent = market
        .icrc
        .calls()
        .into_iter()
        .filter(|call| matches!(call, LedgerCall::TransferFrom { .. }))
        .count();
    assert_eq!(sent, 0, "no deposit sent");
    assert_eq!((used_room(token6), used_room(token1)), (0, 0));
    assert_eq!(balance(alice(), token1), 0);
    assert_books();
}

/// A wallet swap that cannot run once its deposit landed never opens its output: the place it
/// held in the output token's room goes back before the deposit goes back.
#[test]
fn a_refunded_wallet_swap_gives_its_output_room_back() {
    let market = market();
    let [token1, token2, ..] = market.tokens;
    let deposit = market.icrc.hold_transfer_from();
    let mut args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    args.deadline = Some(START + 1_000);
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    assert_eq!((used_room(token1), used_room(token2)), (1, 1));
    market.env.advance(Duration::from_secs(1));
    let refund = market.icrc.hold_transfer();
    deposit.send(executed_at(7)).unwrap();
    assert!(call.poll().is_none(), "the refund waits");
    assert_eq!((used_room(token1), used_room(token2)), (1, 0));
    refund.send(executed_at(8)).unwrap();
    assert!(matches!(
        call.poll().unwrap(),
        Err(SwapError::Refunded {
            error: SwapFailure::DeadlinePassed { .. },
            ..
        })
    ));
    assert_eq!((used_room(token1), used_room(token2)), (0, 0));
    assert_books();
}

/// A swap's event stores no crossed tick rows, yet its commit writes them all: the stored
/// state holds exactly the rows the core swap wrote, crossed ticks included; the log's event
/// leaves only the tick rows out; the tip and the certified data are the hash of those stored
/// bytes; and the state the log rebuilds is the stored state, row for row.
#[test]
fn fix_events_the_state_keeps_the_crossed_tick_rows_the_event_leaves_out() {
    let market = market();
    fund(&market.env, bob(), market.tokens[0], 10_000_000);
    market.env.set_caller(bob().owner);
    for lower in (60..360).step_by(60) {
        let args = OpenPositionArgs {
            pool: key(1, 2),
            tick_lower: lower,
            tick_upper: lower + 60,
            amounts: amounts(1_000_000, 0),
            from: dex_balance(),
            deadline: None,
        };
        run(crate::flows::open_position(&market.custody, &args)).unwrap();
    }
    market.env.set_caller(alice().owner);
    fund(&market.env, alice(), market.tokens[1], 100_000_000);
    let args = exact_input(&[2, 1], 50_000_000, 0, dex_balance(), to_dex());
    let ticks_before = store_rows().ticks;
    let built = read_state(|state| {
        let commit = next_commit(&market.custody);
        build(&state.store, alice().owner, DEX, commit, &args, None)
    })
    .unwrap();
    let crossed = built.changes.ticks.clone();
    assert!(crossed.len() >= 5, "{crossed:?}");
    let start = log_len();
    swap_now(&market, &args).unwrap();

    let bytes = read_state(|state| state.log.get(EventId(start))).unwrap();
    let stored = events::decode(&bytes).unwrap();
    assert_eq!(stored.changes.ticks, Vec::new());
    let without_ticks = Changes {
        ticks: Vec::new(),
        ..built.changes.clone()
    };
    assert_eq!(stored.changes, without_ticks);
    assert!(bytes.len() < 400, "{} bytes", bytes.len());
    for (pool, tick, row) in &crossed {
        assert_eq!(read_state(|state| state.store.tick(*pool, *tick)), *row);
        let before = ticks_before
            .iter()
            .find(|(at, index, _)| (at, index) == (pool, tick))
            .map(|(_, _, row)| *row);
        assert_ne!(before, *row, "tick {tick} was crossed");
    }
    let tip = events::hash(&bytes);
    assert_eq!(read_state(|state| state.store.tip()), tip);
    assert_eq!(market.env.certified_data(), Some(tip));
    let log: Vec<events::Event> = (0..log_len())
        .map(|id| events::decode(&read_state(|state| state.log.get(EventId(id))).unwrap()).unwrap())
        .collect();
    let rebuilt = swapic_dex_core::replay::rebuild(log).unwrap();
    let diff = read_state(|state| swapic_dex_core::replay::diff(&rebuilt, &state.store));
    assert!(diff.is_empty(), "{diff:?}");
    assert_books();
}

/// Review R1: a DEX balance swap to a wallet is admitted before its route is walked. Its route
/// refuses it with `TooLittleReceived`; at the in-flight cap it is refused with
/// `TooManyInFlight` instead, so the route was never built. Nothing is stored, reserved or
/// sent.
#[test]
fn fix_review_a_dex_balance_swap_is_admitted_before_its_route_is_built() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    let args = exact_input(&[1, 2, 3], 1_000, 1_000_000, dex_balance(), to_wallet());
    let refused = refused_moving_nothing(&market, &args);
    assert!(
        matches!(refused, SwapFailure::TooLittleReceived { .. }),
        "{refused:?}"
    );
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 0;
    });
    assert_eq!(
        refused_moving_nothing(&market, &args),
        SwapFailure::TooManyInFlight
    );
    assert_eq!(used_room(market.tokens[2]), 0);
    assert_eq!(balance(alice(), market.tokens[0]), 1_000);
}

/// Review R4: the output's ledger goes down while a wallet swap's deposit is on its way (a
/// lost answer to bob's withdrawal of that token closes its switch). The deposit lands, the
/// swap does not run and the deposit goes back with `LedgerDown`: nothing is sent to the
/// output's ledger.
#[test]
fn fix_review_a_wallet_swap_whose_output_ledger_went_down_sends_the_deposit_back() {
    let market = market();
    let held = market.icrc.hold_transfer_from();
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { swap(&custody, &args).await })
    };
    fund(&market.env, bob(), market.tokens[1], 10_000);
    market.env.set_caller(bob().owner);
    market.icrc.reply_transfer(lost());
    let pending = run(market.custody.withdraw(api::withdraw::WithdrawArgs {
        token: ledger(2),
        amount: nat(1_000),
        subaccount: None,
        to: None,
    }));
    assert!(pending.is_ok(), "{pending:?}");
    market.env.set_caller(alice().owner);

    let (start, calls) = (log_len(), market.icrc.calls().len());
    market.icrc.reply_transfer(executed_at(8));
    held.send(executed_at(7)).unwrap();
    let reply = call.poll().unwrap();
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert_eq!(error, SwapFailure::LedgerDown { token: ledger(2) });
    let WireDelivery::Wallet(refund) = *refund else {
        panic!("the refund goes to the wallet: {refund:?}");
    };
    assert_eq!((refund.token, amount(&refund.amount)), (ledger(1), 990));
    let sent = &market.icrc.calls()[calls..];
    assert!(
        matches!(sent, [LedgerCall::Transfer { ledger: to, .. }] if *to == ledger(1)),
        "{sent:?}"
    );
    let reasons = refunds_since(start);
    assert!(
        matches!(&reasons[..], [RefundReason::OperationFailed { .. }]),
        "{reasons:?}"
    );
    assert_eq!(swaps_since(start), 0);
    assert_eq!(balance(alice(), market.tokens[0]), 0);
    assert_books();
}
