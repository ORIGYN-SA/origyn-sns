use std::time::Duration;

use candid::{Nat, Principal};
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::quote::QuoteOk;
use swapic_dex_api_canister::{
    Credit, Delivery as WireDelivery, QuoteArgs, Withdrawal, WithdrawalStatus,
};
use swapic_dex_core::events::RefundReason;
use swapic_dex_core::types::{Account, Limits};

use super::*;
use crate::custody::fail_commits;
use crate::flows::checks::check_swap;
use crate::flows::testkit::*;
use crate::testing::{ledger, user, LedgerCall, DEX, START};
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
    let args = exact_input(&[1, 2], 1_000, route_out - 9, wallet(), to_wallet());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::Rejected(SwapFailure::TooLittleReceived {
            amount_out: nat(route_out - 10),
            amount_out_minimum: nat(route_out - 9),
        }))
    );
    assert!(market.icrc.calls().is_empty(), "refused before any deposit");
    let args = exact_input(&[1, 2], 1_000, route_out, dex_balance(), to_dex());
    fund(&market.env, alice(), market.tokens[0], 1_000);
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

#[test]
fn nothing_landing_after_the_fee_is_refused_before_any_deposit() {
    let market = market();
    let route_out = amount(&quote_in(&[1, 2], 8).amount_out);
    let args = exact_input(&[1, 2], 8, 0, wallet(), to_wallet());
    assert_eq!(
        swap_now(&market, &args),
        Err(SwapError::Rejected(SwapFailure::AmountOutBelowFee {
            amount_out: nat(route_out),
            fee: nat(10),
        }))
    );
    assert!(market.icrc.calls().is_empty());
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
            transfer_id: record.id.0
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
    assert_eq!((token, block_index), (ledger(1), nat(7)));
    assert!(message.contains("settle timer"), "{message}");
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
    assert_eq!(
        call.poll(),
        Some(Err(SwapError::DepositPending {
            transfer_id: record.id.0
        }))
    );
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
    let cases = [
        (dex_balance(), to_dex(), vec![]),
        (wallet(), to_dex(), vec![(token1, ledger(1))]),
        (dex_balance(), to_wallet(), vec![(token2, ledger(2))]),
        (
            wallet(),
            to_wallet(),
            vec![(token1, ledger(1)), (token2, ledger(2))],
        ),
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
    let refund = credit(alice(), 1, 1_000, 1_000);
    assert_eq!(
        refund_reply(
            failure.clone(),
            block.clone(),
            GivenBack::Refunded(vec![refund.clone()])
        ),
        SwapError::Refunded {
            error: failure.clone(),
            refund: Box::new(refund),
        }
    );
    let pending = GivenBack::Pending {
        transfer_ids: vec![5],
        refunds: Vec::new(),
    };
    assert_eq!(
        refund_reply(failure.clone(), block.clone(), pending),
        SwapError::DepositPending { transfer_id: 5 }
    );
    let unnamed = GivenBack::Pending {
        transfer_ids: Vec::new(),
        refunds: Vec::new(),
    };
    let cases = [
        GivenBack::Refunded(Vec::new()),
        unnamed,
        GivenBack::NotSaved("not saved".to_string()),
    ];
    for given in cases {
        let reply = refund_reply(failure.clone(), block.clone(), given);
        assert!(
            matches!(
                &reply,
                SwapError::DepositNotSaved { token, block_index, .. }
                    if *token == ledger(1) && *block_index == nat(7)
            ),
            "{reply:?}"
        );
    }
}

#[test]
fn a_deposit_that_was_never_sent_is_an_internal_error() {
    let reply = deposit_reply(None).map(|_| ());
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
