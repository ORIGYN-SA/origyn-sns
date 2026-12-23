//! What the DEX's calls cost it, in instructions, measured on PocketIC from the cycles each
//! call is charged (`CustodyEnv::instructions_of`): a one-hop and a four-hop swap, the worst
//! swap the step budget allows, add and remove, deposit and withdraw, an event append, and
//! quote_many at its cap. A quote costs the DEX only when another canister calls it, since
//! queries take no ingress, so the quotes are measured from a canister
//! (`DexEnv::canister_call`). The step limits' defaults come from these numbers: the worst
//! four-hop swap, paid from a wallet, so with its deposit before its one engine run, stays
//! under 2 B instructions, and at the limits' ceilings, computed from the cost of a step,
//! under 4 B.
//! Each number is written here, and a change that makes one more than 10% worse fails.
//! Giant-nat ingress is left out: the API's nat arguments are refused above 128 or 256 bits
//! before any work, and the ingress fee is per byte.

use swapic_dex_api_canister::create_pool::{self, CreatePoolArgs};
use swapic_dex_api_canister::swap::{self, SwapArgs};
use swapic_dex_api_canister::{
    deposit, open_position, quote, quote_many, remove_liquidity, withdraw, QuoteArgs,
};

use crate::swapic_dex_suite::setup::custody::{
    alice, default_limits, user, with_custody, CustodyEnv, Token, FAKE_FEE,
};
use crate::swapic_dex_suite::setup::gate::caller_canister;
use crate::swapic_dex_suite::setup::trading::{
    amounts, exact_input, from_dex, from_wallet, open_args, price_one, quote_of, remove_args,
    swap_args, to_dex, to_wallet, Pool, FEE_LOWEST, FEE_MEDIUM,
};

/// The most the worst swap may cost at the default limits, and at the ceilings the SNS may
/// raise them to.
const BUDGET: u128 = 2_000_000_000;
const CEILING: u128 = 4_000_000_000;

/// The ceilings of `max_swap_steps` and `max_quote_steps`, fixed in the DEX's code.
const SWAP_STEP_CEILING: u32 = 10_000;
const QUOTE_STEP_CEILING: u32 = 16_000;

/// Checks `measured` against the number this file records for `name`: at most 10% above it.
/// The numbers of `the_calls_cost_what_they_were_measured_at` were measured in CI on
/// 2026-12-20 (pipeline 66273), after the fixes of 2026-12-17; the others on 2026-12-16. All
/// with the default limits, after the deposit-first wallet swaps.
fn recorded(name: &str, measured: u128, recorded: u128) {
    println!("cost: {name}: {measured} instructions (recorded {recorded})");
    assert!(
        measured * 10 <= recorded * 11,
        "{name} costs {measured} instructions, more than 10% above the {recorded} recorded"
    );
}

fn tokens_of(c: &CustodyEnv) -> [Token; 5] {
    [
        c.icrc,
        c.fake,
        c.fake_other,
        c.add_fake(FAKE_FEE),
        c.add_fake(FAKE_FEE),
    ]
}

#[test]
fn the_calls_cost_what_they_were_measured_at() {
    with_custody(|c| {
        let tokens = tokens_of(c);
        for pair in tokens.windows(2) {
            c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
        }
        let payer = alice();
        let token = c.fake;

        // Deposit and withdraw: one ledger call each.
        c.ready_to_deposit(token, payer, 10_000_000);
        let args = CustodyEnv::deposit_args(token, 10_000_000, payer);
        let (reply, cost) =
            c.instructions_of::<_, deposit::Response>(payer.owner, "deposit", &args, 1);
        assert!(reply.is_ok(), "{reply:?}");
        recorded("deposit", cost, 1_533_023);
        let args = CustodyEnv::withdraw_args(token, 1_000, payer, None);
        let (reply, cost) =
            c.instructions_of::<_, withdraw::Response>(payer.owner, "withdraw", &args, 1);
        assert!(reply.is_ok(), "{reply:?}");
        recorded("withdraw", cost, 1_678_325);

        // Swaps from and to a DEX balance, at price 1: two loop passes a hop at most.
        c.deposit_ok(tokens[0], payer, 100_000_000);
        let swap_cost = |hops: usize| {
            let path: Vec<(Token, u32)> =
                tokens[1..=hops].iter().map(|t| (*t, FEE_MEDIUM)).collect();
            let route = exact_input(tokens[0], &path, 1_000_000, 0);
            let args = swap_args(route, from_dex(payer), to_dex(payer));
            let (reply, cost) =
                c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
            assert!(reply.is_ok(), "{reply:?}");
            cost
        };
        recorded("one-hop swap", swap_cost(1), 1_503_864);
        recorded("four-hop swap", swap_cost(4), 2_192_414);
        // The same four hops from a wallet to a wallet: one engine pass, after the deposit,
        // and two ledger calls.
        let path: Vec<(Token, u32)> = tokens[1..].iter().map(|t| (*t, FEE_MEDIUM)).collect();
        c.ready_to_deposit(tokens[0], payer, 1_000_000);
        let route = exact_input(tokens[0], &path, 1_000_000, 0);
        let args = swap_args(route, from_wallet(payer), to_wallet(payer));
        let (reply, cost) = c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 2);
        assert!(reply.is_ok(), "{reply:?}");
        recorded("four-hop swap, wallet to wallet", cost, 2_705_614);

        // Add and remove, from and to a DEX balance.
        let pool = Pool::new(tokens[1], tokens[2], FEE_MEDIUM);
        c.deposit_ok(pool.token0, payer, 1_000_000);
        c.deposit_ok(pool.token1, payer, 1_000_000);
        let args = open_args(
            &pool,
            (-600, 600),
            amounts(1_000_000, 1_000_000),
            from_dex(payer),
        );
        let (opened, cost) =
            c.instructions_of::<_, open_position::Response>(payer.owner, "open_position", &args, 0);
        let id = opened.expect("the open failed").position_id;
        recorded("open a position", cost, 4_010_195);
        let args = remove_args(id, None, to_dex(payer));
        let (removed, cost) = c.instructions_of::<_, remove_liquidity::Response>(
            payer.owner,
            "remove_liquidity",
            &args,
            0,
        );
        assert!(removed.is_ok(), "{removed:?}");
        recorded("remove a position", cost, 2_531_242);

        // An event append: a pool's creation less the same call refused once the pool exists.
        // The refusal comes before the log's exit share is read, so the difference also holds
        // the two reads of it, before the commit and in it, each over the 255 memory sizes of
        // the memory manager.
        let pool = Pool::new(tokens[0], tokens[2], FEE_MEDIUM);
        let args = CreatePoolArgs {
            pool: pool.key,
            sqrt_price_x96: price_one(),
        };
        let creator = user(20);
        let (created, commit) =
            c.instructions_of::<_, create_pool::Response>(creator, "create_pool", &args, 0);
        assert!(created.is_ok(), "{created:?}");
        let (refused, checks) =
            c.instructions_of::<_, create_pool::Response>(creator, "create_pool", &args, 0);
        assert!(refused.is_err(), "{refused:?}");
        recorded("create_pool", commit, 1_123_646);
        recorded(
            "event append (create_pool less its refusal)",
            commit - checks,
            181_989,
        );
    });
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

/// The largest `amount_in` whose quote fits the swap step budget, by bisection.
fn largest_within_budget(c: &CustodyEnv, route: impl Fn(u128) -> QuoteArgs) -> u128 {
    let (mut fits, mut over) = (1u128, 1u128 << 40);
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        match c.quote(&route(middle)) {
            Ok(_) => fits = middle,
            Err(_) => over = middle,
        }
    }
    fits
}

#[test]
fn the_worst_swap_and_quote_many_at_the_step_limits_cost_what_they_were_measured_at() {
    with_custody(|c| {
        let limits = default_limits();
        let tokens = tokens_of(c);
        let ladder_pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
        ladder(c, &ladder_pool, limits.max_swap_steps as i32 / 2 + 100);
        // The rest of a four-hop route: the ladder's token0, then three liquid pools.
        let rest = [ladder_pool.token0, tokens[0], tokens[3], tokens[4]];
        for pair in rest.windows(2) {
            c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
        }
        let start = ladder_pool.token1;
        let mut path = vec![(ladder_pool.token0, FEE_LOWEST)];
        path.extend(rest[1..].iter().map(|token| (*token, FEE_MEDIUM)));
        let payer = alice();

        // One engine pass a step: quotes up the ladder, which another canister calls.
        let caller = caller_canister(&c.dex);
        let one_hop = [(ladder_pool.token0, FEE_LOWEST)];
        let quote_args = |amount| quote_of(&exact_input(start, &one_hop, amount, 0));
        let quoted = |amount| {
            let args = quote_args(amount);
            let (reply, cost): (quote::Response, u128) =
                c.dex.canister_call(&caller, "quote", &args);
            (reply.expect("the quote failed").hops[0].steps, cost)
        };
        let (steps_small, cost_small) = quoted(200_000);
        let (steps_large, cost_large) = quoted(2_000_000);
        let quote_step = (cost_large - cost_small) / u128::from(steps_large - steps_small);
        println!(
            "cost: quotes of {steps_small} and {steps_large} steps: {cost_small}, {cost_large}"
        );
        recorded("a quote step up the ladder", quote_step, 35_399);

        // quote_many at its cap: every route runs up the ladder past its own budget, so the
        // routes spend all of the shared one.
        let past_budget = quote_args(1 << 40);
        let routes = vec![past_budget; limits.max_quote_routes as usize];
        let (replies, quote_many_cost): (quote_many::Response, u128) =
            c.dex.canister_call(&caller, "quote_many", &routes);
        assert!(replies.iter().all(Result::is_err), "{replies:?}");
        recorded("quote_many at its cap", quote_many_cost, 179_288_523);
        assert!(
            quote_many_cost <= BUDGET,
            "quote_many at its cap costs {quote_many_cost}"
        );

        // The worst swap: four hops from a wallet to a wallet, as many steps as the budget
        // allows, nearly all of them initialized ticks of the ladder.
        let worst = |amount| quote_of(&exact_input(start, &path, amount, 0));
        let amount = largest_within_budget(c, worst);
        let quote = c.quote(&worst(amount)).unwrap();
        let steps: u32 = quote.hops.iter().map(|hop| hop.steps).sum();
        let crossed = quote.hops[0].initialized_ticks_crossed;
        println!("cost: the worst swap takes {steps} steps and crosses {crossed} ticks");
        assert!(steps + 10 >= limits.max_swap_steps, "{steps} steps");
        c.ready_to_deposit(start, payer, amount);
        let args: SwapArgs = swap_args(
            exact_input(start, &path, amount, 0),
            from_wallet(payer),
            to_wallet(payer),
        );
        let (reply, worst_cost) =
            c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 2);
        let ok = reply.expect("the worst swap failed");
        recorded(
            "the worst four-hop swap, wallet to wallet",
            worst_cost,
            470_558_775,
        );
        assert!(worst_cost <= BUDGET, "the worst swap costs {worst_cost}");
        let event = c.dex.event_bytes(ok.event_id, 1).blocks.remove(0).len();
        println!(
            "cost: its event has {event} bytes, {} a crossed tick",
            event / crossed as usize
        );

        // The cost of a step is flat (hardening 42), so at the ceilings of the step limits the
        // same calls cost the measured ones scaled by the steps. A ladder that long would make
        // the closing state dump too large for one reply, so these are computed, not run.
        let at_ceiling = worst_cost * u128::from(SWAP_STEP_CEILING) / u128::from(steps);
        let quote_many_at_ceiling =
            quote_many_cost * u128::from(QUOTE_STEP_CEILING) / u128::from(limits.max_quote_steps);
        println!("cost: at the ceilings, the worst swap {at_ceiling}, quote_many {quote_many_at_ceiling}");
        assert!(
            at_ceiling <= CEILING,
            "the worst swap would cost {at_ceiling}"
        );
        assert!(
            quote_many_at_ceiling <= CEILING,
            "quote_many would cost {quote_many_at_ceiling}"
        );
    });
}
