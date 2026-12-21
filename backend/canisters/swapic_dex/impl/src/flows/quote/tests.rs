use candid::Nat;
use swapic_dex_api_canister::{PauseSwitch as WirePauseSwitch, SwapRoute};
use swapic_dex_core::types::{Limits, PauseSwitch};

use super::*;
use crate::flows::testkit::*;
use crate::state::read_state;
use crate::testing::ledger;

/// The quote of a swap's route and amount.
fn quote_of_swap(args: &swapic_dex_api_canister::swap::SwapArgs) -> QuoteArgs {
    match &args.route {
        SwapRoute::ExactInput(params) => QuoteArgs::ExactInput {
            token_in: params.token_in,
            path: params.path.clone(),
            amount_in: params.amount_in.clone(),
        },
        SwapRoute::ExactOutput(params) => QuoteArgs::ExactOutput {
            token_out: params.token_out,
            path: params.path.clone(),
            amount_out: params.amount_out.clone(),
        },
    }
}

fn quote_now(args: &QuoteArgs) -> QuoteResponse {
    read_state(|state| quote(&state.store, args))
}

fn quote_many_now(routes: &[QuoteArgs]) -> QuoteManyResponse {
    read_state(|state| quote_many(&state.store, routes))
}

fn route(ledgers: &[u8], amount_in: u128) -> QuoteArgs {
    quote_of_swap(&exact_input(ledgers, amount_in, 0, dex_balance(), to_dex()))
}

#[test]
fn a_quote_gives_what_the_same_swap_does() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 100_000);
    let swaps = [
        exact_input(&[1, 2, 3], 10_000, 0, dex_balance(), to_dex()),
        exact_output(&[1, 2, 3, 4, 5], 7_000, 50_000, dex_balance(), to_dex()),
    ];
    for args in swaps {
        let quoted = quote_now(&quote_of_swap(&args)).unwrap();
        let swapped = run(crate::flows::swap(&market.custody, &args)).unwrap();
        assert_eq!(
            (quoted.amount_in, quoted.amount_out, quoted.hops),
            (swapped.amount_in, swapped.amount_out, swapped.hops)
        );
    }
}

#[test]
fn a_quote_refuses_what_a_swap_refuses() {
    let market = market();
    assert_eq!(
        quote_now(&route(&[1, 2, 1], 100)),
        Err(SwapFailure::RepeatedToken { token: ledger(1) })
    );
    assert_eq!(quote_now(&route(&[1], 100)), Err(SwapFailure::EmptyPath));
    assert_eq!(quote_now(&route(&[1, 2], 0)), Err(SwapFailure::AmountZero));
    pause_token(&market.env, market.tokens[2], true);
    assert_eq!(
        quote_now(&route(&[1, 2, 3], 100)),
        Err(SwapFailure::TokenPaused { token: ledger(3) })
    );
    set_paused(&market.env, PauseSwitch::Swaps, true);
    assert_eq!(
        quote_now(&route(&[1, 2], 100)),
        Err(SwapFailure::Paused(WirePauseSwitch::Swaps))
    );
}

#[test]
fn a_route_through_a_drained_pool_is_refused_by_name() {
    let _market = market();
    let all = Nat::from(DEPTH * 2);
    let args = QuoteArgs::ExactOutput {
        token_out: ledger(2),
        path: path(&[1]),
        amount_out: all,
    };
    let reply = quote_now(&args);
    assert!(
        matches!(reply, Err(SwapFailure::NotEnoughLiquidity { .. })),
        "{reply:?}"
    );
}

#[test]
fn quote_many_answers_each_route_in_order() {
    let _market = market();
    let routes = [
        route(&[1, 2], 100),
        route(&[1, 2, 1], 100),
        route(&[2, 3], 100),
    ];
    let answers = quote_many_now(&routes);
    let singles: Vec<_> = routes.iter().map(quote_now).collect();
    assert_eq!(answers, singles);
    assert!(answers[0].is_ok() && answers[1].is_err() && answers[2].is_ok());
    assert_eq!(quote_many_now(&[]), Vec::new());
}

#[test]
fn routes_past_the_cap_get_too_many_routes() {
    let market = market();
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_quote_routes = 2
    });
    let routes = vec![route(&[1, 2], 100); 4];
    let answers = quote_many_now(&routes);
    let too_many = Err(SwapFailure::TooManyRoutes { max: 2, len: 4 });
    assert!(answers[0].is_ok() && answers[1].is_ok());
    assert_eq!(answers[2..], [too_many.clone(), too_many]);
}

/// The swap loop passes of `args` priced alone.
fn steps(args: &QuoteArgs) -> u32 {
    quote_now(args)
        .unwrap()
        .hops
        .iter()
        .map(|hop| hop.steps)
        .sum()
}

#[test]
fn finding_d3_quote_many_shares_budget() {
    let market = market();
    let routes = [
        route(&[1, 2, 3], 100),
        route(&[5, 4, 3], 100),
        route(&[1, 2], 100),
    ];
    let (first, second) = (steps(&routes[0]), steps(&routes[1]));
    assert!(first > 0 && second > 0);
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_swap_steps = first.max(second);
        limits.max_quote_steps = first + second;
    });
    // The first two routes spend the whole shared budget: the third gets none.
    let answers = quote_many_now(&routes);
    assert!(answers[0].is_ok() && answers[1].is_ok(), "{answers:?}");
    assert_eq!(
        answers[2],
        Err(SwapFailure::QuoteStepsUsedUp {
            limit: first + second
        })
    );
    assert!(
        quote_now(&routes[2]).is_ok(),
        "alone it has a budget of its own"
    );
}

#[test]
fn a_route_cut_short_by_the_shared_steps_gets_quote_steps_used_up() {
    let market = market();
    let routes = [route(&[1, 2, 3], 100), route(&[5, 4, 3], 100)];
    let (first, second) = (steps(&routes[0]), steps(&routes[1]));
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_swap_steps = first.max(second);
        limits.max_quote_steps = first + second - 1;
    });
    // The second route gets one step fewer than it needs; a swap of it alone runs.
    let answers = quote_many_now(&routes);
    assert!(answers[0].is_ok(), "{answers:?}");
    assert_eq!(
        answers[1],
        Err(SwapFailure::QuoteStepsUsedUp {
            limit: first + second - 1
        })
    );
    assert!(quote_now(&routes[1]).is_ok());
    // A route that needs more than a swap's steps gets TooManySteps with a whole swap's
    // budget, and QuoteStepsUsedUp once fewer shared steps are left.
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_swap_steps = 3;
        limits.max_quote_steps = 5;
    });
    let four_hops = route(&[1, 2, 3, 4, 5], 100);
    assert_eq!(
        quote_many_now(&[four_hops.clone(), four_hops]),
        [
            Err(SwapFailure::TooManySteps { limit: 3 }),
            Err(SwapFailure::QuoteStepsUsedUp { limit: 5 }),
        ]
    );
}

#[test]
fn each_route_of_quote_many_gets_at_most_the_steps_of_a_swap() {
    let market = market();
    set_limits(&market.env, |limits: &mut Limits| {
        limits.max_swap_steps = 3;
        limits.max_quote_steps = 100;
    });
    let four_hops = route(&[1, 2, 3, 4, 5], 100);
    let answers = quote_many_now(&[four_hops.clone(), route(&[1, 2], 100)]);
    let too_many_steps = Err(SwapFailure::TooManySteps { limit: 3 });
    assert_eq!(answers[0], too_many_steps);
    assert!(
        answers[1].is_ok(),
        "the failed route spent three steps only"
    );
    assert_eq!(quote_now(&four_hops), too_many_steps);
    fund(&market.env, alice(), market.tokens[0], 100);
    let swap = exact_input(&[1, 2, 3, 4, 5], 100, 0, dex_balance(), to_dex());
    assert_eq!(
        run(crate::flows::swap(&market.custody, &swap)),
        Err(swapic_dex_api_canister::swap::SwapError::Rejected(
            SwapFailure::TooManySteps { limit: 3 }
        ))
    );
}

/// v4-periphery's V4Quoter pool `key01`: the 0.3% pool 1/2 at price 1 with a full range
/// position made from 1,000,000 of both tokens.
fn quoter_pool() {
    let (custody, env, _icrc) = setup();
    approve(&env, 1);
    approve(&env, 2);
    create_pool(&custody, 1, 2);
    provide(&custody, &env, (1, 2), 1_000_000);
}

/// What 10,000 of the other token costs on the V4Quoter pool, as an exact output quote.
fn exact_output_single(from: u8, to: u8) -> Nat {
    let args = QuoteArgs::ExactOutput {
        token_out: ledger(to),
        path: path(&[from]),
        amount_out: Nat::from(10_000u32),
    };
    quote_now(&args).unwrap().amount_in
}

/// Unlike v3's QuoterV2, which quotes a single pool up to a price limit, v4 quotes the whole
/// amount.
#[test]
fn quoter_quote_exact_output_single_0_to_1() {
    quoter_pool();
    assert_eq!(exact_output_single(1, 2), Nat::from(10_133u32));
}

#[test]
fn quoter_quote_exact_output_single_1_to_0() {
    quoter_pool();
    assert_eq!(exact_output_single(2, 1), Nat::from(10_133u32));
}
