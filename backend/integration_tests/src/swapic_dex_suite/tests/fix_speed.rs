//! The speed round: the door, the free swap check in canister_inspect_message; queries by the
//! query route only; and the replies, which stay what they were before the round.

use candid::{encode_one, CandidType};
use swapic_dex_api_canister::swap;
use swapic_dex_api_canister::SwapFailure;

use crate::swapic_dex_suite::setup::custody::{
    alice, default_limits, with_custody, CustodyEnv, Token, FAKE_FEE,
};
use crate::swapic_dex_suite::setup::safety::inspect_refusal;
use crate::swapic_dex_suite::setup::trading::{
    exact_output, from_dex, quote_of, raw, swap_args, to_dex, Pool, FEE_LOWEST, FEE_MEDIUM,
};

/// The most instructions the door may run: a quarter below the 200 M at which
/// canister_inspect_message traps, which would refuse the swap.
const DOOR_BUDGET: u64 = 150_000_000;

/// The tick rows written into pools that do not exist, for a crowded tick map, in chunks of
/// `FILL_CHUNK` a call.
const FILL_ROWS: u32 = 100_000;
const FILL_CHUNK: u32 = 10_000;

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

/// The instructions the door ran, from the reason it refused a swap with: an integration
/// build ends the reason with them.
fn door_instructions(reason: &str) -> u64 {
    reason
        .rsplit_once(" [the door ran ")
        .and_then(|(_, rest)| rest.strip_suffix(" instructions]"))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no instruction count in {reason:?}"))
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

/// The worst route of tests/cost.rs: up a ladder of initialized ticks, then three liquid
/// pools. Returns the token the route starts from, the token it ends with, and its hops for
/// an exact output swap: each hop's input token, in swap order.
fn worst_route(c: &CustodyEnv) -> (Token, Token, Vec<(Token, u32)>) {
    let limits = default_limits();
    let tokens = [c.icrc, c.add_fake(FAKE_FEE), c.add_fake(FAKE_FEE)];
    let ladder_pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
    ladder(c, &ladder_pool, limits.max_swap_steps as i32 / 2 + 100);
    let rest = [ladder_pool.token0, tokens[0], tokens[1], tokens[2]];
    for pair in rest.windows(2) {
        c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
    }
    let start = ladder_pool.token1;
    let mut hops = vec![(start, FEE_LOWEST)];
    hops.extend(rest[..3].iter().map(|token| (*token, FEE_MEDIUM)));
    (start, tokens[2], hops)
}

/// The largest `amount_out` whose quote fits the swap step budget, by bisection.
fn largest_within_budget(c: &CustodyEnv, out: Token, hops: &[(Token, u32)]) -> u128 {
    let (mut fits, mut over) = (1u128, 1u128 << 40);
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        match c.quote(&quote_of(&exact_output(out, hops, middle, 0))) {
            Ok(_) => fits = middle,
            Err(_) => over = middle,
        }
    }
    fits
}

/// What the door runs for an exact output swap of `amount_out` from `payer`'s DEX balance,
/// refused at its very end: its maximum is one unit below what the route takes, so the door
/// ran the whole route. The refusal costs the DEX nothing.
fn door_cost_at_the_end(
    c: &CustodyEnv,
    out: Token,
    hops: &[(Token, u32)],
    amount_out: u128,
) -> (u64, u32) {
    let quote = c
        .quote(&quote_of(&exact_output(out, hops, amount_out, 0)))
        .unwrap();
    let steps: u32 = quote.hops.iter().map(|hop| hop.steps).sum();
    let needed = raw(&quote.amount_in);
    let args = swap_args(
        exact_output(out, hops, amount_out, needed - 1),
        from_dex(alice()),
        to_dex(alice()),
    );
    let (answer, cycles) = c
        .dex
        .ingress_cost(alice().owner, "swap", encode_one(args).unwrap());
    let reason = inspect_refusal(answer);
    let refusal = SwapFailure::TooMuchRequested {
        amount_in: quote.amount_in,
        amount_in_maximum: (needed - 1).into(),
    };
    assert!(reason.contains(&format!("{refusal:?}")), "{reason}");
    assert_eq!(cycles, 0);
    (door_instructions(&reason), steps)
}

/// The door's worst case: an exact output swap from a DEX balance through four hops, with
/// as many steps as `max_swap_steps` allows, nearly all of them crossing a tick, and 100,000
/// tick rows of other pools in the map. Refused at its very end, for the most it may take,
/// the door ran the whole route, and it stays under its budget. With that maximum one unit
/// higher, the door lets the same swap through and the swap runs.
#[test]
fn speed_door_worst_case_fits() {
    with_custody(|c| {
        let limits = default_limits();
        let (start, out, hops) = worst_route(c);
        let amount_out = largest_within_budget(c, out, &hops);
        let payer = alice();
        c.deposit_ok(start, payer, 1 << 40);
        let (small, small_steps) = door_cost_at_the_end(c, out, &hops, amount_out / 10);
        let (empty, steps) = door_cost_at_the_end(c, out, &hops, amount_out);
        fill(c, false);
        let (door, crowded_steps) = door_cost_at_the_end(c, out, &hops, amount_out);
        assert_eq!(crowded_steps, steps);
        println!("speed: the door's worst swap takes {steps} steps");
        println!("speed: door at {small_steps} steps: {small} instructions");
        println!("speed: door at {steps} steps: {empty} instructions");
        println!("speed: door at {steps} steps, 100,000 rows in other pools: {door} instructions");
        println!(
            "speed: a door step: {} instructions",
            (empty - small) / u64::from(steps - small_steps)
        );
        assert!(steps + 10 >= limits.max_swap_steps, "{steps} steps");

        let quote = c
            .quote(&quote_of(&exact_output(out, &hops, amount_out, 0)))
            .unwrap();
        let needed = raw(&quote.amount_in);
        let args = swap_args(
            exact_output(out, &hops, amount_out, needed),
            from_dex(payer),
            to_dex(payer),
        );
        let (reply, cost) = c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
        let ok = reply.expect("the worst swap failed");
        assert_eq!(raw(&ok.amount_in), needed);
        println!("speed: the same swap let through costs the DEX {cost} instructions");
        fill(c, true);
        println!(
            "speed: the door's worst case runs {door} instructions, {}% of its budget",
            u128::from(door) * 100 / u128::from(DOOR_BUDGET)
        );
        assert!(door < DOOR_BUDGET, "the door ran {door} instructions");
    });
}
