use std::cell::Cell;

use candid::{encode_one, Nat};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::swap::SwapError;
use swapic_dex_core::types::{EventId, PauseSwitch};

use super::*;
use crate::env::Env;
use crate::flows::testkit::*;
use crate::state::read_state;
use crate::testing::{ledger, user, DEX};

fn commit(market: &Market) -> Commit {
    Commit {
        now: market.env.now(),
        event: EventId(log_len()),
    }
}

/// A meter that lets every step run.
fn unmetered() -> bool {
    true
}

thread_local! {
    /// The steps `counted` still lets run.
    static STEPS_LEFT: Cell<u32> = const { Cell::new(0) };
}

/// A meter that lets `STEPS_LEFT` steps run, then says stop for good.
fn counted() -> bool {
    STEPS_LEFT.with(|left| match left.get().checked_sub(1) {
        Some(rest) => {
            left.set(rest);
            true
        }
        None => false,
    })
}

/// The door's answer to `args` from `alice()`, its meter letting `steps` steps run.
fn metered_door(market: &Market, args: &SwapArgs, steps: u32) -> Result<(), DoorRefusal> {
    STEPS_LEFT.with(|left| left.set(steps));
    read_state(|state| {
        check(
            &state.store,
            alice().owner,
            DEX,
            commit(market),
            args,
            counted,
        )
    })
}

/// The door's answer to `args` from `alice()`, with a failure as the swap's reply.
fn door(market: &Market, args: &SwapArgs) -> Result<(), SwapFailure> {
    read_state(|state| {
        check(
            &state.store,
            alice().owner,
            DEX,
            commit(market),
            args,
            unmetered,
        )
    })
    .map_err(|refused| match refused {
        DoorRefusal::Failure(failure) => failure,
        other => panic!("the door refused {other:?}"),
    })
}

/// What the swap method answers `args` from `alice()`.
fn method(market: &Market, args: &SwapArgs) -> Result<(), SwapFailure> {
    match run(crate::flows::swap(&market.custody, args)) {
        Ok(_) => Ok(()),
        Err(SwapError::Rejected(failure)) => Err(failure),
        Err(other) => panic!("the swap did not run: {other:?}"),
    }
}

fn nat(value: u128) -> Nat {
    Nat::from(value)
}

/// The door lets a swap through and changes nothing; the swap then runs.
#[track_caller]
fn let_through(market: &Market, args: &SwapArgs) {
    let before = (
        log_len(),
        read_state(|state| state.store.balance(&alice(), market.tokens[0])),
    );
    assert_eq!(door(market, args), Ok(()));
    let after = (
        log_len(),
        read_state(|state| state.store.balance(&alice(), market.tokens[0])),
    );
    assert_eq!(before, after);
    assert_eq!(method(market, args), Ok(()));
}

/// The door refuses what the swap method refuses, with the same failure.
#[track_caller]
fn refused_as_by_the_method(market: &Market, args: &SwapArgs, failure: &SwapFailure) {
    let start = log_len();
    assert_eq!(door(market, args).as_ref(), Err(failure));
    assert_eq!(method(market, args).as_ref(), Err(failure));
    assert_eq!(log_len(), start);
}

#[test]
fn the_door_lets_through_a_swap_that_runs() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let_through(
        &market,
        &exact_input(&[1, 2, 3, 4, 5], 1_000, 0, dex_balance(), to_dex()),
    );
    let_through(
        &market,
        &exact_output(&[1, 2], 500, 1_000, dex_balance(), to_dex()),
    );
    // From a wallet the door runs the route with a stand-in for the deposit: the DEX balance
    // plays no part.
    let args = exact_input(&[1, 2], 100_000, 0, wallet(), to_dex());
    assert!(balance(alice(), market.tokens[0]) < 100_000);
    assert_eq!(door(&market, &args), Ok(()));
}

#[test]
fn the_door_refuses_what_the_swap_refuses() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let from_dex =
        |amount_in, minimum| exact_input(&[1, 2, 3], amount_in, minimum, dex_balance(), to_dex());

    set_paused(&market.env, PauseSwitch::Swaps, true);
    let paused = SwapFailure::Paused(api::PauseSwitch::Swaps);
    refused_as_by_the_method(&market, &from_dex(1_000, 0), &paused);
    set_paused(&market.env, PauseSwitch::Swaps, false);

    pause_token(&market.env, market.tokens[1], true);
    let token_paused = SwapFailure::TokenPaused { token: ledger(2) };
    refused_as_by_the_method(&market, &from_dex(1_000, 0), &token_paused);
    pause_token(&market.env, market.tokens[1], false);

    let no_pool = exact_input(&[1, 3], 1_000, 0, dex_balance(), to_dex());
    let not_initialized = SwapFailure::PoolNotInitialized { pool: key(1, 3) };
    refused_as_by_the_method(&market, &no_pool, &not_initialized);

    set_limits(&market.env, |limits| limits.max_swap_steps = 1);
    let too_many = SwapFailure::TooManySteps { limit: 1 };
    refused_as_by_the_method(&market, &from_dex(1_000, 0), &too_many);
    set_limits(&market.env, |limits| limits.max_swap_steps = 5_000);

    let quoted = read_state(|state| {
        crate::flows::quote(
            &state.store,
            &api::QuoteArgs::ExactInput {
                token_in: ledger(1),
                path: path(&[2, 3]),
                amount_in: nat(1_000),
            },
        )
    })
    .unwrap();
    let minimum = u128::try_from(&quoted.amount_out.0).unwrap() + 1;
    let too_little = SwapFailure::TooLittleReceived {
        amount_out: quoted.amount_out.clone(),
        amount_out_minimum: nat(minimum),
    };
    refused_as_by_the_method(&market, &from_dex(1_000, minimum), &too_little);

    let needed = read_state(|state| {
        crate::flows::quote(
            &state.store,
            &api::QuoteArgs::ExactOutput {
                token_out: ledger(2),
                path: path(&[1]),
                amount_out: nat(500),
            },
        )
    })
    .unwrap()
    .amount_in;
    let maximum = u128::try_from(&needed.0).unwrap() - 1;
    let exact_out = exact_output(&[1, 2], 500, maximum, dex_balance(), to_dex());
    let too_much = SwapFailure::TooMuchRequested {
        amount_in: needed,
        amount_in_maximum: nat(maximum),
    };
    refused_as_by_the_method(&market, &exact_out, &too_much);

    let short = SwapFailure::InsufficientDexBalance {
        token: ledger(1),
        balance: nat(10_000),
        required: nat(10_001),
    };
    refused_as_by_the_method(&market, &from_dex(10_001, 0), &short);

    let deadline = SwapArgs {
        deadline: Some(market.env.now() - 1),
        ..from_dex(1_000, 0)
    };
    let passed = SwapFailure::DeadlinePassed {
        deadline: market.env.now() - 1,
        now: market.env.now(),
    };
    refused_as_by_the_method(&market, &deadline, &passed);
    assert_eq!(balance(alice(), market.tokens[0]), 10_000);
}

/// From a DEX balance, an exact output swap needs its maximum there, not only what it would
/// take: the door refuses one whose maximum the balance does not hold.
#[test]
fn the_door_refuses_an_exact_output_swap_whose_maximum_the_balance_lacks() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 600);
    let args = |maximum| exact_output(&[1, 2], 500, maximum, dex_balance(), to_dex());
    assert_eq!(
        door(&market, &args(601)),
        Err(SwapFailure::InsufficientDexBalance {
            token: ledger(1),
            balance: nat(600),
            required: nat(601),
        })
    );
    assert_eq!(door(&market, &args(600)), Ok(()));
}

#[test]
fn the_door_refuses_an_argument_the_guard_refuses() {
    let market = market();
    let refused = |bytes: &[u8]| {
        read_state(|state| {
            super::refusal(
                &state.store,
                alice().owner,
                DEX,
                commit(&market),
                bytes,
                unmetered,
            )
        })
    };
    let too_long = vec![0; 805];
    let expected = decode::<SwapArgs>(&too_long).unwrap_err();
    assert_eq!(refused(&too_long), Some(DoorRefusal::Argument(expected)));
    assert_eq!(
        refused(&too_long).unwrap().to_string(),
        "swap: the argument has 805 bytes; this method takes at most 804"
    );
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    let short = SwapFailure::InsufficientDexBalance {
        token: ledger(1),
        balance: nat(0),
        required: nat(1_000),
    };
    let bytes = encode_one(&args).unwrap();
    assert_eq!(refused(&bytes), Some(DoorRefusal::Failure(short.clone())));
    assert_eq!(
        DoorRefusal::Failure(short).to_string(),
        format!(
            "swap: the swap would fail, so the DEX refused it before it ran: {:?}",
            SwapFailure::InsufficientDexBalance {
                token: ledger(1),
                balance: nat(0),
                required: nat(1_000),
            }
        )
    );
    fund(&market.env, alice(), market.tokens[0], 1_000);
    assert_eq!(refused(&bytes), None);
    // Another caller's balance is not the caller's.
    let other = read_state(|state| {
        check(
            &state.store,
            user(9),
            DEX,
            commit(&market),
            &args,
            unmetered,
        )
    });
    assert!(matches!(
        other,
        Err(DoorRefusal::Failure(
            SwapFailure::InsufficientDexBalance { .. }
        ))
    ));
}

/// The quote of `args`' route.
fn quote_of(args: &SwapArgs) -> api::quote::QuoteOk {
    let api::SwapRoute::ExactInput(params) = &args.route else {
        panic!("an exact input route")
    };
    read_state(|state| {
        crate::flows::quote(
            &state.store,
            &api::QuoteArgs::ExactInput {
                token_in: params.token_in,
                path: params.path.clone(),
                amount_in: params.amount_in.clone(),
            },
        )
    })
    .unwrap()
}

/// A meter that stops the route before its end makes the door refuse the swap, whatever the
/// swap would have answered; one that lets every step run changes nothing. The door never
/// lets through a swap it did not check to the end.
#[test]
fn the_door_refuses_a_swap_its_meter_stops() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let runs = exact_input(&[1, 2, 3, 4, 5], 1_000, 0, dex_balance(), to_dex());
    let quote = quote_of(&runs);
    let steps: u32 = quote.hops.iter().map(|hop| hop.steps).sum();
    assert!(steps >= 4, "{steps} steps");
    // Would fail at its end, for its minimum.
    let minimum = u128::try_from(&quote.amount_out.0).unwrap() + 1;
    let fails = exact_input(&[1, 2, 3, 4, 5], 1_000, minimum, dex_balance(), to_dex());
    for left in 0..steps {
        assert_eq!(
            metered_door(&market, &runs, left),
            Err(DoorRefusal::OverBudget)
        );
        assert_eq!(
            metered_door(&market, &fails, left),
            Err(DoorRefusal::OverBudget)
        );
    }
    assert_eq!(metered_door(&market, &runs, steps), Ok(()));
    assert!(matches!(
        metered_door(&market, &fails, steps),
        Err(DoorRefusal::Failure(SwapFailure::TooLittleReceived { .. }))
    ));
    // The meter is asked only for a step: a swap refused before its route never asks it.
    set_paused(&market.env, PauseSwitch::Swaps, true);
    assert_eq!(
        metered_door(&market, &runs, 0),
        Err(DoorRefusal::Failure(SwapFailure::Paused(
            api::PauseSwitch::Swaps
        )))
    );
    set_paused(&market.env, PauseSwitch::Swaps, false);
    assert_eq!(
        DoorRefusal::OverBudget.to_string(),
        "swap: this swap needs more steps than one ingress swap can check; split it into \
         smaller swaps"
    );
    assert_eq!(balance(alice(), market.tokens[0]), 10_000);
}

/// The swap's own step limit stays a failure of the swap while the meter still lets steps
/// run.
#[test]
fn the_door_tells_the_step_limit_from_its_meter() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 10_000);
    let args = exact_input(&[1, 2, 3], 1_000, 0, dex_balance(), to_dex());
    set_limits(&market.env, |limits| limits.max_swap_steps = 1);
    assert_eq!(
        metered_door(&market, &args, 2),
        Err(DoorRefusal::Failure(SwapFailure::TooManySteps { limit: 1 }))
    );
    assert_eq!(
        metered_door(&market, &args, 0),
        Err(DoorRefusal::OverBudget)
    );
}
