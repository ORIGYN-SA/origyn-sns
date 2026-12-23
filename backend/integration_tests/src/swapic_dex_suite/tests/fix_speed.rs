//! The speed round on PocketIC: the door, the free swap check in canister_inspect_message,
//! and its instruction budget; queries by the query route only, which other canisters may
//! still call; what each refusal at the gate costs the DEX; and the replies, which stay what
//! they were before the round.

use std::cell::RefCell;

use candid::{encode_args, encode_one, CandidType, Nat, Principal};
use sha2::{Digest, Sha256};
use swapic_dex_api_canister::swap::{self, SwapArgs, SwapOk};
use swapic_dex_api_canister::{
    get_config, quote, quote_many, HopResult, Limits, PauseState, QuoteArgs, SwapFailure, SwapRoute,
};

use crate::swapic_dex_suite::setup::custody::{
    alice, default_limits, user, with_custody, with_custody_limits, CustodyEnv, Token, FAKE_FEE,
};
use crate::swapic_dex_suite::setup::gate::{
    caller_canister, door_refusal, query_only, would_fail, OVER_BUDGET,
};
use crate::swapic_dex_suite::setup::safety::{
    guard_refusal, huge_nat, inspect_refusal, instructions, MAX_INGRESS_ARG_BYTES,
};
use crate::swapic_dex_suite::setup::trading::{
    exact_input, exact_output, from_dex, from_wallet, provider, quote_of, raw, swap_args, to_dex,
    Pool, FEE_LOWEST, FEE_MEDIUM,
};

/// The most instructions the door may run, `limits::door::DOOR_BUDGET` in the DEX.
const DOOR_BUDGET: u64 = 190_000_000;

/// The instructions at which canister_inspect_message traps.
const INSPECT_LIMIT: u64 = 200_000_000;

/// The door's worst case at the default limits, measured on 2026-12-16: 5,000 steps of an
/// exact input swap through four hops, nearly every one crossing a tick, with 100,000 tick
/// rows of other pools.
const DOOR_WORST_CASE: u64 = 180_450_029;

/// The tick rows written into pools that do not exist, for a crowded tick map, in chunks of
/// `FILL_CHUNK` a call.
const FILL_ROWS: u32 = 100_000;
const FILL_CHUNK: u32 = 10_000;

/// Checks `measured` against the number this file records for `name`: at most 10% above it.
fn recorded(name: &str, measured: u128, recorded: u128) {
    println!("cost: {name}: {measured} instructions (recorded {recorded})");
    assert!(
        measured * 10 <= recorded * 11,
        "{name} costs {measured} instructions, more than 10% above the {recorded} recorded"
    );
}

#[derive(CandidType)]
struct FillTicksArgs {
    pool: u32,
    first_tick: i32,
    count: u32,
    remove: bool,
}

/// Writes `FILL_ROWS` tick rows into ten pools that do not exist, or takes them out again.
/// The rows have no event, so a test takes them out before its closing checks.
fn fill(c: &CustodyEnv, remove: bool) {
    for chunk in 0..FILL_ROWS / FILL_CHUNK {
        let args = FillTicksArgs {
            pool: u32::MAX - chunk,
            first_tick: 0,
            count: FILL_CHUNK,
            remove,
        };
        let written: Result<u64, String> =
            c.update(c.dex.debug_caller(), "debug_fill_ticks", &args);
        assert_eq!(written, Ok(u64::from(FILL_CHUNK)));
    }
}

/// Sets the door's budget, or with `None` puts the default back.
fn set_door_budget(c: &CustodyEnv, budget: Option<u64>) {
    let now: u64 = c.update(c.dex.debug_caller(), "debug_set_door_budget", &budget);
    assert_eq!(now, budget.unwrap_or(DOOR_BUDGET));
}

/// Opens the provider's positions `[k, k + half]` for `k` in `0..half` in a spacing-1 pool:
/// `2 * half` initialized ticks from tick 0 up, every one a liquidity change, so every step
/// of a swap up the ladder crosses one.
fn ladder(c: &CustodyEnv, pool: &Pool, half: i32) {
    let per_position = 1_000;
    c.fund_provider(pool, per_position * half as u128, per_position);
    let ranges: Vec<(i32, i32)> = (0..half).map(|k| (k, k + half)).collect();
    c.ladder(pool, &ranges, per_position, per_position);
}

/// How a route's amount is fixed: the input of an exact input swap or the output of an exact
/// output swap.
#[derive(Clone, Copy, Debug)]
enum Mode {
    ExactInput,
    ExactOutput,
}

/// The worst route of tests/cost.rs: up a ladder of initialized ticks, then three liquid
/// pools. Its tokens are in swap order, and `fees[i]` is the tier of the hop from `tokens[i]`
/// to `tokens[i + 1]`.
struct Route {
    tokens: [Token; 5],
    fees: [u32; 4],
}

impl Route {
    /// The token the route starts from.
    fn start(&self) -> Token {
        self.tokens[0]
    }

    /// The route for `amount` in or out, by `mode`, with `limit`: the minimum out of an exact
    /// input swap, the most an exact output swap may take.
    fn of(&self, mode: Mode, amount: u128, limit: u128) -> SwapRoute {
        let hops = |tokens: &[Token]| -> Vec<(Token, u32)> {
            tokens.iter().copied().zip(self.fees).collect()
        };
        match mode {
            Mode::ExactInput => {
                exact_input(self.tokens[0], &hops(&self.tokens[1..]), amount, limit)
            }
            Mode::ExactOutput => {
                exact_output(self.tokens[4], &hops(&self.tokens[..4]), amount, limit)
            }
        }
    }
}

/// The worst route, its ladder `half` positions long.
fn worst_route(c: &CustodyEnv, half: i32) -> Route {
    let tokens = [c.icrc, c.add_fake(FAKE_FEE), c.add_fake(FAKE_FEE)];
    let ladder_pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
    ladder(c, &ladder_pool, half);
    let rest = [ladder_pool.token0, tokens[0], tokens[1], tokens[2]];
    for pair in rest.windows(2) {
        c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
    }
    Route {
        tokens: [ladder_pool.token1, rest[0], rest[1], rest[2], rest[3]],
        fees: [FEE_LOWEST, FEE_MEDIUM, FEE_MEDIUM, FEE_MEDIUM],
    }
}

/// The largest amount whose quote by `mode` fits the swap step budget, by bisection.
fn largest_within_budget(c: &CustodyEnv, route: &Route, mode: Mode) -> u128 {
    let (mut fits, mut over) = (1u128, 1u128 << 40);
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        match c.quote(&quote_of(&route.of(mode, middle, 0))) {
            Ok(_) => fits = middle,
            Err(_) => over = middle,
        }
    }
    fits
}

/// What the door runs for a swap of `amount` by `mode` from `alice()`'s DEX balance, refused
/// at its very end: its limit is one unit short of what the route gives or takes, so the door
/// ran the whole route. Returns the instructions the door ran, the count when its meter was
/// last asked, and the route's steps. The refusal costs the DEX nothing.
fn door_cost_at_the_end(
    c: &CustodyEnv,
    route: &Route,
    mode: Mode,
    amount: u128,
) -> (u64, u64, u32) {
    let quote = c.quote(&quote_of(&route.of(mode, amount, 0))).unwrap();
    let steps: u32 = quote.hops.iter().map(|hop| hop.steps).sum();
    let (limit, failure) = match mode {
        Mode::ExactInput => {
            let short = raw(&quote.amount_out) + 1;
            let failure = SwapFailure::TooLittleReceived {
                amount_out: quote.amount_out,
                amount_out_minimum: short.into(),
            };
            (short, failure)
        }
        Mode::ExactOutput => {
            let short = raw(&quote.amount_in) - 1;
            let failure = SwapFailure::TooMuchRequested {
                amount_in: quote.amount_in,
                amount_in_maximum: short.into(),
            };
            (short, failure)
        }
    };
    let args = swap_args(
        route.of(mode, amount, limit),
        from_dex(alice()),
        to_dex(alice()),
    );
    let (answer, cycles) = c
        .dex
        .ingress_cost(alice().owner, "swap", encode_one(args).unwrap());
    let refusal = door_refusal(answer);
    assert_eq!(refusal.reason, would_fail(&failure));
    assert_eq!(cycles, 0);
    (refusal.ran, refusal.last_check, steps)
}

/// The door's worst case: a swap from a DEX balance through four hops, with as many steps as
/// `max_swap_steps` allows, nearly all of them crossing a tick, and 100,000 tick rows of other
/// pools in the map, by exact input and by exact output. Exact input runs about 1,000
/// instructions more a step. Refused at its very end, for one unit short of its limit, the
/// door ran the whole route, within its budget, so the door checks every swap at the default
/// limits to the end. What the door ran after its meter's last ask, the end of the route, fits
/// between the budget and the 200 M at which canister_inspect_message traps. With the limit
/// met, the door lets the dearest swap through and the swap runs.
#[test]
fn speed_door_worst_case_fits_its_budget() {
    with_custody(|c| {
        let limits = default_limits();
        let route = worst_route(c, limits.max_swap_steps as i32 / 2 + 100);
        let payer = alice();
        c.deposit_ok(route.start(), payer, 1 << 40);
        let modes = [Mode::ExactOutput, Mode::ExactInput]
            .map(|mode| (mode, largest_within_budget(c, &route, mode)));
        let mut steps_of = Vec::new();
        for (mode, amount) in modes {
            let (small, _, small_steps) = door_cost_at_the_end(c, &route, mode, amount / 10);
            let (empty, _, steps) = door_cost_at_the_end(c, &route, mode, amount);
            assert!(
                steps + 10 >= limits.max_swap_steps,
                "{mode:?}: {steps} steps"
            );
            println!(
                "speed: {mode:?}: the door at {small_steps} steps: {small} instructions, at \
                 {steps} steps: {empty}, {} a step",
                (empty - small) / u64::from(steps - small_steps)
            );
            steps_of.push(steps);
        }
        fill(c, false);
        let mut worst = (0, Mode::ExactInput, 0);
        for ((mode, amount), steps) in modes.into_iter().zip(steps_of) {
            let (door, last_check, crowded_steps) = door_cost_at_the_end(c, &route, mode, amount);
            assert_eq!(crowded_steps, steps);
            let end = door - last_check;
            println!(
                "speed: {mode:?}: the door at {steps} steps, 100,000 rows in other pools: {door} \
                 instructions, {}% of its budget; {end} after the meter's last ask",
                u128::from(door) * 100 / u128::from(DOOR_BUDGET)
            );
            assert!(
                door < DOOR_BUDGET,
                "{mode:?}: the door ran {door} instructions"
            );
            assert!(
                DOOR_BUDGET + end < INSPECT_LIMIT,
                "{mode:?}: the end of the route takes {end} instructions"
            );
            if door > worst.0 {
                worst = (door, mode, amount);
            }
        }
        let (door, mode, amount) = worst;
        recorded(
            "the door's worst case",
            u128::from(door),
            u128::from(DOOR_WORST_CASE),
        );

        let quote = c.quote(&quote_of(&route.of(mode, amount, 0))).unwrap();
        let limit = match mode {
            Mode::ExactInput => raw(&quote.amount_out),
            Mode::ExactOutput => raw(&quote.amount_in),
        };
        let args = swap_args(
            route.of(mode, amount, limit),
            from_dex(payer),
            to_dex(payer),
        );
        let (reply, cost) = c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
        let ok = reply.expect("the worst swap failed");
        assert_eq!(
            (ok.amount_in, ok.amount_out),
            (quote.amount_in, quote.amount_out)
        );
        println!("speed: {mode:?}: the same swap let through costs the DEX {cost} instructions");
        fill(c, true);
    });
}

/// With its budget lowered below what a long swap needs, the door stops checking it and
/// refuses it, though the swap would run: it never lets through a swap it did not check to
/// the end, and the refusal costs the DEX nothing. It stops soon after the budget. A short
/// swap still passes, and with the budget back, the long swap passes and runs.
#[test]
fn speed_door_refuses_a_swap_over_its_budget_for_free() {
    with_custody(|c| {
        let route = worst_route(c, 300);
        let amount_out = largest_within_budget(c, &route, Mode::ExactOutput) / 2;
        let payer = alice();
        c.deposit_ok(route.start(), payer, 1 << 40);
        let quote = c
            .quote(&quote_of(&route.of(Mode::ExactOutput, amount_out, 0)))
            .unwrap();
        let steps: u32 = quote.hops.iter().map(|hop| hop.steps).sum();
        assert!(steps > 300, "{steps} steps");
        let long = swap_args(
            route.of(Mode::ExactOutput, amount_out, raw(&quote.amount_in)),
            from_dex(payer),
            to_dex(payer),
        );
        let budget = 5_000_000;
        set_door_budget(c, Some(budget));
        let refusal = c.changes_nothing(|| {
            let (answer, cycles) =
                c.dex
                    .ingress_cost(payer.owner, "swap", encode_one(&long).unwrap());
            assert_eq!(cycles, 0);
            door_refusal(answer)
        });
        assert_eq!(refusal.reason, OVER_BUDGET);
        let past = refusal.ran - budget;
        println!(
            "speed: with a budget of {budget}, the door stopped at {} and ran {} instructions, \
             {past} past its budget",
            refusal.last_check, refusal.ran
        );
        assert!(refusal.last_check >= budget);
        assert!(DOOR_BUDGET + past < INSPECT_LIMIT, "{past} past the budget");

        // The first hop alone, up the ladder: the hops name each one's input token.
        let short = swap_args(
            exact_input(route.start(), &[(route.tokens[1], FEE_LOWEST)], 1_000, 0),
            from_dex(payer),
            to_dex(payer),
        );
        assert!(c.swap(payer.owner, &short).is_ok());
        set_door_budget(c, None);
        let quote = c
            .quote(&quote_of(&route.of(Mode::ExactOutput, amount_out, 0)))
            .unwrap();
        let long = swap_args(
            route.of(Mode::ExactOutput, amount_out, raw(&quote.amount_in)),
            from_dex(payer),
            to_dex(payer),
        );
        let ok = c.swap(payer.owner, &long).expect("the long swap failed");
        assert_eq!(ok.amount_in, quote.amount_in);
    });
}

/// Five tokens in a row of four liquid pools of the medium tier.
fn chain(c: &CustodyEnv) -> [Token; 5] {
    let tokens = [
        c.icrc,
        c.fake,
        c.fake_other,
        c.add_fake(FAKE_FEE),
        c.add_fake(FAKE_FEE),
    ];
    for pair in tokens.windows(2) {
        c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
    }
    tokens
}

/// Sends `args` from `payer` by ingress: the door refuses it with `reason`, the DEX pays
/// nothing, and nothing changes.
#[track_caller]
fn refused_for_free(c: &CustodyEnv, args: &SwapArgs, reason: &str) {
    let refusal = c.changes_nothing(|| {
        let (answer, cycles) = c
            .dex
            .ingress_cost(alice().owner, "swap", encode_one(args).unwrap());
        assert_eq!(cycles, 0, "{reason}");
        door_refusal(answer)
    });
    assert_eq!(refusal.reason, reason);
}

/// A swap from a DEX balance that would fail is refused by the door, with the failure the
/// swap would answer, and the DEX pays nothing: every check of the swap, its route, its
/// slippage limits, and the balance it may take. A swap that runs still passes.
#[test]
fn speed_door_refuses_a_failing_swap_for_free() {
    let limits = Limits {
        max_swap_steps: 3,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        let tokens = chain(c);
        let payer = alice();
        let balance = 10_000_000;
        c.deposit_ok(tokens[0], payer, balance);
        let one_hop = [(tokens[1], FEE_MEDIUM)];
        let from_dex = |route: SwapRoute| swap_args(route, from_dex(payer), to_dex(payer));
        let runs = from_dex(exact_input(tokens[0], &one_hop, 1_000_000, 0));

        c.set_paused(PauseState {
            swaps: true,
            ..PauseState::default()
        });
        let paused = SwapFailure::Paused(swapic_dex_api_canister::PauseSwitch::Swaps);
        refused_for_free(c, &runs, &would_fail(&paused));
        c.set_paused(PauseState::default());

        c.pause_token(tokens[1], true);
        let token_paused = SwapFailure::TokenPaused {
            token: tokens[1].ledger,
        };
        refused_for_free(c, &runs, &would_fail(&token_paused));
        c.pause_token(tokens[1], false);

        let no_pool = from_dex(exact_input(tokens[0], &[(tokens[2], FEE_MEDIUM)], 1_000, 0));
        let not_initialized = SwapFailure::PoolNotInitialized {
            pool: Pool::new(tokens[0], tokens[2], FEE_MEDIUM).key,
        };
        refused_for_free(c, &no_pool, &would_fail(&not_initialized));

        let unknown = Principal::from_slice(&[0x4c, 1]);
        let mut not_approved = runs.clone();
        if let SwapRoute::ExactInput(params) = &mut not_approved.route {
            params.path[0].intermediary_token = unknown;
        }
        let token_not_approved = SwapFailure::TokenNotApproved { token: unknown };
        refused_for_free(c, &not_approved, &would_fail(&token_not_approved));

        let zero = from_dex(exact_input(tokens[0], &one_hop, 0, 0));
        refused_for_free(c, &zero, &would_fail(&SwapFailure::AmountZero));

        let four_hops: Vec<(Token, u32)> = tokens[1..]
            .iter()
            .map(|token| (*token, FEE_MEDIUM))
            .collect();
        let long = from_dex(exact_input(tokens[0], &four_hops, 1_000_000, 0));
        let too_many = SwapFailure::TooManySteps { limit: 3 };
        refused_for_free(c, &long, &would_fail(&too_many));

        let quoted = c
            .quote(&quote_of(&exact_input(tokens[0], &one_hop, 1_000_000, 0)))
            .unwrap();
        let minimum = raw(&quoted.amount_out) + 1;
        let too_little = SwapFailure::TooLittleReceived {
            amount_out: quoted.amount_out.clone(),
            amount_out_minimum: minimum.into(),
        };
        let wants_more = from_dex(exact_input(tokens[0], &one_hop, 1_000_000, minimum));
        refused_for_free(c, &wants_more, &would_fail(&too_little));

        // Exact output: the hops name each one's input token, in swap order.
        let back = [(tokens[0], FEE_MEDIUM)];
        let needed = c
            .quote(&quote_of(&exact_output(tokens[1], &back, 500_000, 0)))
            .unwrap()
            .amount_in;
        let maximum = raw(&needed) - 1;
        let too_much = SwapFailure::TooMuchRequested {
            amount_in: needed.clone(),
            amount_in_maximum: maximum.into(),
        };
        let gives_less = from_dex(exact_output(tokens[1], &back, 500_000, maximum));
        refused_for_free(c, &gives_less, &would_fail(&too_much));

        let short = SwapFailure::InsufficientDexBalance {
            token: tokens[0].ledger,
            balance: balance.into(),
            required: (balance + 1).into(),
        };
        let more_than_held = from_dex(exact_input(tokens[0], &one_hop, balance + 1, 0));
        refused_for_free(c, &more_than_held, &would_fail(&short));
        // Exact output: the balance must hold the maximum, though the swap would take less.
        assert!(raw(&needed) < balance);
        let maximum_not_held = from_dex(exact_output(tokens[1], &back, 500_000, balance + 1));
        refused_for_free(c, &maximum_not_held, &would_fail(&short));

        let now = c.pic().get_time().as_nanos_since_unix_epoch();
        let late = SwapArgs {
            deadline: Some(now - 1),
            ..runs.clone()
        };
        let refusal = c.changes_nothing(|| {
            let (answer, cycles) =
                c.dex
                    .ingress_cost(payer.owner, "swap", encode_one(&late).unwrap());
            assert_eq!(cycles, 0);
            door_refusal(answer)
        });
        assert!(
            refusal.reason.starts_with(&format!(
                "swap: the swap would fail, so the DEX refused it before it ran: DeadlinePassed \
                 {{ deadline: {}, now: ",
                now - 1
            )),
            "{}",
            refusal.reason
        );

        assert_eq!(c.balance(payer, tokens[0]), balance);
        let ok = c.swap(payer.owner, &runs).expect("the swap failed");
        assert_eq!(ok.amount_out, quoted.amount_out);
        // The swap moved the price: the exact output swap takes what it takes now.
        let needed = c
            .quote(&quote_of(&exact_output(tokens[1], &back, 500_000, 0)))
            .unwrap()
            .amount_in;
        let exact_out = from_dex(exact_output(tokens[1], &back, 500_000, raw(&needed)));
        assert!(c.swap(payer.owner, &exact_out).is_ok());
    });
}

/// Another canister may still call `quote` and `quote_many`, as replicated calls, which never
/// meet canister_inspect_message: each answers as the query does, and the DEX pays.
#[test]
fn eff_canisters_may_still_call_quote_many() {
    with_custody(|c| {
        let tokens = chain(c);
        let caller = caller_canister(&c.dex);
        let hops: Vec<(Token, u32)> = tokens[1..]
            .iter()
            .map(|token| (*token, FEE_MEDIUM))
            .collect();
        let routes: Vec<QuoteArgs> = (1..=4)
            .map(|n| quote_of(&exact_input(tokens[0], &hops[..n], 1_000_000, 0)))
            .chain([quote_of(&exact_input(
                tokens[0],
                &[(tokens[2], FEE_MEDIUM)],
                1_000,
                0,
            ))])
            .collect();
        let by_query = c.quote_many(&routes);
        assert!(by_query[..4].iter().all(Result::is_ok), "{by_query:?}");
        assert!(by_query[4].is_err(), "{by_query:?}");
        let (by_canister, cost): (quote_many::Response, u128) =
            c.dex.canister_call(&caller, "quote_many", &routes);
        assert_eq!(by_canister, by_query);
        println!("cost: quote_many of five routes from a canister: {cost} instructions");
        assert!(cost > 0);
        let (one, _): (quote::Response, u128) = c.dex.canister_call(&caller, "quote", &routes[3]);
        assert_eq!(one, c.quote(&routes[3]));
    });
}

/// Each kind of refusal at canister_inspect_message costs the DEX nothing, next to the same
/// call let through, whose cost is recorded: an anonymous swap and the same swap signed; an
/// unknown method; an argument over 4 KB, and one of 4 KB that the method's own limit
/// refuses; a query sent by the paid route and the same query from a canister; and a failing
/// swap, refused by the door, and the same swap from a canister, which the swap refuses.
#[test]
fn eff_gate_refusals_cost_the_dex_nothing() {
    with_custody(|c| {
        let tokens = chain(c);
        let caller = caller_canister(&c.dex);
        let payer = alice();
        c.deposit_ok(tokens[0], payer, 10_000_000);
        let one_hop = [(tokens[1], FEE_MEDIUM)];
        let args = swap_args(
            exact_input(tokens[0], &one_hop, 1_000, 0),
            from_dex(payer),
            to_dex(payer),
        );
        let (answer, cycles) =
            c.dex
                .ingress_cost(Principal::anonymous(), "swap", encode_one(&args).unwrap());
        assert_eq!(
            inspect_refusal(answer),
            "anonymous callers cannot call swap"
        );
        assert_eq!(cycles, 0);
        let (reply, cost) = c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
        assert!(reply.is_ok(), "{reply:?}");
        recorded("the same swap signed", cost, 1_444_889);

        let (answer, cycles) =
            c.dex
                .ingress_cost(user(1), "cross_chain_swap", encode_args(()).unwrap());
        assert_eq!(
            inspect_refusal(answer),
            "the DEX has no method \"cross_chain_swap\""
        );
        assert_eq!(cycles, 0);

        for method in ["swap", "withdraw"] {
            let (answer, cycles) =
                c.dex
                    .ingress_cost(user(1), method, huge_nat(MAX_INGRESS_ARG_BYTES + 1));
            assert_eq!(
                inspect_refusal(answer),
                format!(
                    "{method}: the argument has 4097 bytes; ingress arguments have at most 4096"
                )
            );
            assert_eq!(cycles, 0);
        }
        let too_long = "the argument has 4096 bytes; this method takes at most 804";
        let (answer, cycles) = c
            .dex
            .ingress_cost(user(1), "swap", huge_nat(MAX_INGRESS_ARG_BYTES));
        assert_eq!(door_refusal(answer).reason, format!("swap: {too_long}"));
        assert_eq!(cycles, 0);
        let (answer, cycles) =
            c.dex
                .ingress_cost(user(1), "withdraw", huge_nat(MAX_INGRESS_ARG_BYTES));
        assert_eq!(guard_refusal(answer), too_long);
        let cost = instructions(cycles, "withdraw", MAX_INGRESS_ARG_BYTES);
        recorded("4 KB refused by withdraw's own limit", cost, 270_007);

        let (answer, cycles) = c.dex.ingress_cost(
            Principal::anonymous(),
            "get_config",
            encode_args(()).unwrap(),
        );
        assert_eq!(inspect_refusal(answer), query_only("get_config"));
        assert_eq!(cycles, 0);
        let (config, cost): (get_config::Response, u128) =
            c.dex.canister_call(&caller, "get_config", &());
        assert_eq!(config, c.dex.config());
        recorded("get_config from a canister", cost, 311_231);

        let limits = default_limits();
        let ladder_pool = c.create_pool(tokens[0], tokens[2], FEE_LOWEST);
        ladder(c, &ladder_pool, 2_600);
        let start = ladder_pool.token1;
        let past_budget = quote_of(&exact_input(
            start,
            &[(ladder_pool.token0, FEE_LOWEST)],
            1 << 40,
            0,
        ));
        let routes = vec![past_budget; limits.max_quote_routes as usize];
        let (answer, cycles) = c.dex.ingress_cost(
            Principal::anonymous(),
            "quote_many",
            encode_one(&routes).unwrap(),
        );
        assert_eq!(inspect_refusal(answer), query_only("quote_many"));
        assert_eq!(cycles, 0);
        let (replies, cost): (quote_many::Response, u128) =
            c.dex.canister_call(&caller, "quote_many", &routes);
        assert!(replies.iter().all(Result::is_err), "{replies:?}");
        recorded("quote_many at its cap from a canister", cost, 179_314_081);

        let fails = swap_args(
            exact_input(tokens[0], &[(tokens[2], FEE_MEDIUM)], 1_000, 0),
            from_dex(payer),
            to_dex(payer),
        );
        let failure = SwapFailure::PoolNotInitialized {
            pool: Pool::new(tokens[0], tokens[2], FEE_MEDIUM).key,
        };
        let (answer, cycles) = c
            .dex
            .ingress_cost(payer.owner, "swap", encode_one(&fails).unwrap());
        assert_eq!(door_refusal(answer).reason, would_fail(&failure));
        assert_eq!(cycles, 0);
        let (reply, cost): (swap::Response, u128) = c.dex.canister_call(&caller, "swap", &fails);
        assert_eq!(reply, Err(swap::SwapError::Rejected(failure)));
        recorded("the same failing swap from a canister", cost, 719_592);
    });
}

// The replies.

/// The ticks of the ladder of `speed_replies_unchanged`: `2 * LADDER_HALF` initialized ticks
/// from tick 0 up.
const LADDER_HALF: i32 = 2_600;

/// The crossings of the swaps whose replies are checked.
const CROSSINGS: [u32; 6] = [0, 1, 10, 100, 1_000, 4_999];

/// The tick every swap starts from.
const START_TICK: i32 = 100;

/// The SHA-256 of the debug text of each swap reply at 0ab55802, before the speed round: for
/// a source from the DEX balance, then from a wallet, two swaps for each of `CROSSINGS`.
const SWAP_REPLIES: [&str; 24] = [
    "5c195ba43c4d7815c222988246abb40211dbf08b1ad94e8af374693318fb4685",
    "d049c1c7c15b3e7affabd4a55b6f3d85750065b6c66d40bbeb0805b09903373d",
    "d8f2374540c86e58b1a78a8356247f20907840c4ae1c30f0077504e66cbf8ae2",
    "b42c5b11eac87320c47cbb4b2852762eea22bde46af82ceeaa73fef92e331e6d",
    "881007d5fbe488b248f47c760138886a4ad3111a94d11376f497b2aee1e39a8f",
    "d638d838d25f203b2b7cfffea6e77231fe47dbdb43ad7c3b6bdf8905d3163d2d",
    "1880c0b11b890518c87f17c9d7c93d988c7c7857e3814feb4f65f51e6cde459c",
    "24c6fd411fe31ac371b405b248224af53a4ead1939912f3ad1a28639ac1cdf12",
    "f8bc6d24b44cc7373b4db4417d7377c439f7459da44f1e3ea9485813d3f9a458",
    "4f6a45d4b7e48770af4fd6b4e12dd5662ca50dee73d590d270af386d534ccb7c",
    "b94ddfb86d4c4a29f05870d73e8e0d2cbdf3520a9bc763831ad5f397616fdbf5",
    "dbe66ee429650da9052c6dd864e5a77cb64b68ab71fe723a5873e91d3946a831",
    "fc509c55e9354f1187abaa3afeb63305375053d0b9f7b8d3de175fd340a0178f",
    "158909ae65e09daf9ee24a9012a6cf7b744d62e16670e5fc0317055c5f507185",
    "bbb864bde0cc0d24b9fe2574f59200189ecdae0c1ccc22d127aa6719f45c89f4",
    "2169b9ca0e46d78b0869cdfd7018af0d65d70397cb1f41cc70a2421b988dad83",
    "1588ef446ed21090816804bbe5a4fb53a4c7451a55877b6fd9294b62fc489d22",
    "c5a534f4678ede08aec5f4628f8e06cc1ee05dce7468e469c049ceca6e34b4cf",
    "a3ba880349acba8d948d338a515e7ea973e9d757728fcfdd5bd53d6cf4d5bdbc",
    "4e00fd7f8ff81b23afac30aeabaa0cd048aeeb2b32cd5643002d2f81f798e61a",
    "5e064c4b541e3b610fd7d04ee03b087c98698ff7e56126776a46ce4bcd4efbed",
    "bc3baf3361086206469a2d6ec1cb8e37c90a0d50a124b144aae49946e76c01f2",
    "b70c38b4a534e3262c80b4d9fb6917ed1605b40f8fa2c459a7afa776e70dc8fa",
    "d882477d9fe0bcb7fef10628ce08a24897bf90ef95cb9376b3cafa89fd5b328f",
];

/// The SHA-256 of the debug text of the quotes of 100 and 4,999 crossings at 0ab55802.
const QUOTE_REPLIES: [&str; 2] = [
    "43a4ff7adc87873e97768aa6c66fb459a6e09739d4c1d06eadad1db607704d2d",
    "242d8fc6ea1dc52427219c0f22b4095b55baf0c0e9fc678df3cc64d6d36b9db9",
];

/// Checks that `reply`'s debug text has the SHA-256 `expected`.
#[track_caller]
fn same_reply(what: &str, reply: &impl std::fmt::Debug, expected: &str) {
    let text = format!("{reply:?}");
    let digest: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, expected, "{what} changed: {text}");
}

/// A ladder of `LADDER_HALF` positions of a million each, on tier 100, and the price it
/// starts from.
struct Ladder {
    pool: Pool,
    start: RefCell<Option<Nat>>,
}

impl Ladder {
    fn hop(&self) -> [(Token, u32); 1] {
        [(self.pool.token0, FEE_LOWEST)]
    }

    fn quote_args(&self, amount: u128) -> QuoteArgs {
        quote_of(&exact_input(self.pool.token1, &self.hop(), amount, 0))
    }

    fn crossed(&self, c: &CustodyEnv, hop: &HopResult) -> u32 {
        (hop.tick_after - c.pool_view(&self.pool).tick) as u32
    }

    /// The least amount whose swap up the ladder reaches `crossings` ticks above the price.
    fn first_amount_crossing(&self, c: &CustodyEnv, crossings: u32) -> u128 {
        let target = c.pool_view(&self.pool).tick + crossings as i32;
        let (mut below, mut at) = (0u128, 1u128 << 40);
        while at - below > 1 {
            let middle = below + (at - below) / 2;
            let reached = match c.quote(&self.quote_args(middle)) {
                Ok(ok) => ok.hops[0].tick_after >= target,
                Err(SwapFailure::TooManySteps { .. }) => true,
                Err(_) => false,
            };
            if reached {
                at = middle;
            } else {
                below = middle;
            }
        }
        at
    }

    /// An amount whose swap crosses exactly `crossings` initialized ticks.
    fn amount_crossing(&self, c: &CustodyEnv, crossings: u32) -> u128 {
        let amount = if crossings == 0 {
            self.first_amount_crossing(c, 1) / 2
        } else {
            let first = self.first_amount_crossing(c, crossings);
            let next = self.first_amount_crossing(c, crossings + 1);
            first + (next - first) / 2
        };
        let quoted = c.quote(&self.quote_args(amount)).unwrap();
        assert_eq!(self.crossed(c, &quoted.hops[0]), crossings);
        amount
    }

    /// The provider swaps back down the ladder, then puts the start price back. The exact
    /// output swaps back take at most what the provider's DEX balance holds, as the door
    /// requires; they take far less.
    fn undo(&self, c: &CustodyEnv, ok: &SwapOk) {
        let hop = &ok.hops[0];
        let on_curve = raw(&hop.amount_in) - raw(&hop.lp_fee) - raw(&hop.protocol_fee) - 10;
        let halves = if hop.steps > 2_000 {
            vec![on_curve / 2, on_curve - on_curve / 2]
        } else {
            vec![on_curve]
        };
        for amount in halves {
            let route = exact_output(
                self.pool.token1,
                &[(self.pool.token0, FEE_LOWEST)],
                amount,
                1 << 50,
            );
            let args = swap_args(route, from_dex(provider()), to_dex(provider()));
            let reply = c.swap(provider().owner, &args);
            assert!(reply.is_ok(), "the swap back failed: {reply:?}");
        }
        self.restore_price(c);
    }

    fn restore_price(&self, c: &CustodyEnv) {
        let target = self.start.borrow().clone().expect("no start price");
        let now = c.pool_view(&self.pool).sqrt_price_x96;
        if now == target {
            return;
        }
        let up = now < target;
        let (token_in, token_out) = if up {
            (self.pool.token1, self.pool.token0)
        } else {
            (self.pool.token0, self.pool.token1)
        };
        let route = |amount| exact_input(token_in, &[(token_out, FEE_LOWEST)], amount, 0);
        let past = |amount: u128| match c.quote(&quote_of(&route(amount))) {
            Ok(ok) if up => ok.hops[0].sqrt_price_x96_after >= target,
            Ok(ok) => ok.hops[0].sqrt_price_x96_after <= target,
            Err(SwapFailure::ZeroOutput { .. }) => false,
            Err(_) => true,
        };
        let (mut below, mut at) = (0u128, 1u128 << 32);
        assert!(past(at), "the start price is out of reach");
        while at - below > 1 {
            let middle = below + (at - below) / 2;
            if past(middle) {
                at = middle;
            } else {
                below = middle;
            }
        }
        let args = swap_args(route(at), from_dex(provider()), to_dex(provider()));
        let reply = c.swap(provider().owner, &args);
        assert!(reply.is_ok(), "the price was not restored: {reply:?}");
    }
}

/// The swap and quote replies of the measurement before the speed round, on the same calls:
/// swaps up a ladder of initialized ticks crossing 0 to 4,999 ticks, from a DEX balance and
/// from a wallet, each twice with the provider undoing it in between, and two quotes. Each
/// reply's debug text has the SHA-256 recorded at 0ab55802, so every amount, price, tick,
/// event id and balance in it is the same. quote_many at its cap answers what the lower
/// default `max_quote_steps` gives.
#[test]
fn speed_replies_unchanged() {
    with_custody(|c| {
        let limits = default_limits();
        let pool = c.create_pool(c.fake, c.add_fake(FAKE_FEE), FEE_LOWEST);
        let per_position = 1_000_000;
        c.fund_provider(&pool, per_position * LADDER_HALF as u128, per_position);
        let ranges: Vec<(i32, i32)> = (0..LADDER_HALF).map(|k| (k, k + LADDER_HALF)).collect();
        c.ladder(&pool, &ranges, per_position, per_position);
        let ladder = Ladder {
            pool,
            start: RefCell::new(None),
        };
        let payer = alice();
        let start = ladder.pool.token1;
        c.deposit_ok(ladder.pool.token0, provider(), 1 << 60);
        c.deposit_ok(start, payer, 1 << 60);
        c.deposit_ok(start, provider(), 1 << 60);
        let up = ladder.amount_crossing(c, START_TICK as u32);
        let route = exact_input(start, &ladder.hop(), up, 0);
        let reply = c.swap(
            provider().owner,
            &swap_args(route, from_dex(provider()), to_dex(provider())),
        );
        assert!(reply.is_ok(), "{reply:?}");
        assert_eq!(c.pool_view(&ladder.pool).tick, START_TICK);
        *ladder.start.borrow_mut() = Some(c.pool_view(&ladder.pool).sqrt_price_x96);

        let amounts: Vec<(u32, u128)> = CROSSINGS
            .iter()
            .map(|crossings| (*crossings, ladder.amount_crossing(c, *crossings)))
            .collect();
        let mut expected = SWAP_REPLIES.iter();
        for wallet in [false, true] {
            for (crossings, amount) in &amounts {
                let route = exact_input(start, &ladder.hop(), *amount, 0);
                let source = if wallet {
                    from_wallet(payer)
                } else {
                    from_dex(payer)
                };
                let args = swap_args(route, source, to_dex(payer));
                for _ in 0..2 {
                    if wallet {
                        c.ready_to_deposit(start, payer, *amount);
                    }
                    let ok = c.swap(payer.owner, &args).expect("the swap failed");
                    assert_eq!(ok.hops[0].tick_after - START_TICK, *crossings as i32);
                    let what = format!("the swap of {crossings} crossings, wallet {wallet}");
                    same_reply(&what, &ok, expected.next().unwrap());
                    ladder.undo(c, &ok);
                    assert_eq!(c.pool_view(&ladder.pool).tick, START_TICK);
                }
            }
        }

        for (crossings, expected) in [100, 4_999].into_iter().zip(QUOTE_REPLIES) {
            let amount = amounts
                .iter()
                .find(|(n, _)| *n == crossings)
                .map(|(_, amount)| *amount)
                .unwrap();
            let ok = c
                .quote(&ladder.quote_args(amount))
                .expect("the quote failed");
            same_reply(
                &format!("the quote of {crossings} crossings"),
                &ok,
                expected,
            );
        }

        // At 0ab55802, with 10,000 shared steps: two routes ran out of their own 5,000 steps,
        // and eight of the shared ones. Now the first route spends all 5,000 shared steps.
        let routes = vec![ladder.quote_args(1 << 40); limits.max_quote_routes as usize];
        let replies = c.quote_many(&routes);
        let mut now = vec![Err(SwapFailure::TooManySteps { limit: 5_000 })];
        now.extend(vec![Err(SwapFailure::QuoteStepsUsedUp { limit: 5_000 }); 9]);
        assert_eq!(replies, now);
    });
}
