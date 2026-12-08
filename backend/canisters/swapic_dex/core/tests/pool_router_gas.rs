//! v3-periphery's `SwapRouter.gas.spec.ts` and its gas snapshot, as value checks: the same
//! pools, warmed up the same way, then each swap with the spec's limits. Every case checks
//! what the spec checks around it (one unit of fee growth in every pool before, every pool
//! still on tick 0 after) plus what each hop paid. Gas itself does not exist here.
//!
//! Differences: the spec warms each pool up with a swap of 1 each way, which pays nothing
//! out. Swapic refuses a swap that pays nothing (`ZeroOutput`), so the warm-up asks for 1 out
//! instead; each such swap leaves the same fee of 1, so the fee growth the spec checks is the
//! same. Token 4 stands in for the spec's WETH9 as a plain token: its pool is in the fixture,
//! and the cases that wrap or unwrap ETH are not ported (no native ETH). The "minimal" case
//! calls the pool without the router; here it runs on the engine.

mod pool_support;

use alloy_primitives::{aliases::U160, U256};
use pool_support::dex::{balance_swap, exact_input, exact_output, Dex, STEPS};
use pool_support::{encode_price_sqrt, max_tick, min_tick, other, wallet, E18};
use swapic_dex_core::ops::SwapFailure;
use swapic_dex_core::pool::{self, StepBudget, SwapAmount};
use swapic_dex_core::route::RouteRequest;
use swapic_dex_core::store::Overlay;
use swapic_dex_core::types::PoolId;

const MEDIUM: u32 = 3_000;

/// The spec's fixture: tokens 1, 2 and 3 are its tokens 0, 1 and 2, token 4 its WETH9. Pools
/// 1-2, 2-3 and 1-4 start at 100005:100000, inside tick 0, with a full range position of
/// 1,000,000 of each token. Then the warm-up, one swap each way on every pool, and the
/// spec's checks: one unit of fee in each token over the pool's liquidity, every tick 0.
fn fixture() -> (Dex, [PoolId; 3]) {
    let mut dex = Dex::new(&[(MEDIUM, 60)], 4);
    let (lp, trader) = (wallet(), other());
    for index in 1..=4 {
        let token = dex.token(index);
        dex.deposit(lp, token, E18);
        dex.deposit(trader, token, E18);
    }
    let pools = [(1, 2), (2, 3), (1, 4)].map(|(a, b)| {
        let price = encode_price_sqrt(100_005, 100_000);
        let pool = dex.create_pool(a, b, MEDIUM, price).unwrap();
        let opened = dex.open_with(lp, pool, (min_tick(60), max_tick(60)), 1_000_000, 1_000_000);
        assert_eq!(opened.liquidity_added, 999_975);
        pool
    });
    for (a, b) in [(1, 2), (2, 1), (2, 3), (3, 2), (1, 4), (4, 1)] {
        let (events, live) = (dex.events.len(), dex.live.clone());
        let spec = dex.swap(&exact_input(a, &[(b, MEDIUM)]), balance_swap(trader, 1, 0));
        assert!(matches!(spec, Err(SwapFailure::ZeroOutput { .. })));
        assert_eq!((dex.events.len(), &dex.live), (events, &live));
        let request = exact_output(&[(a, MEDIUM)], b);
        let swapped = dex.swap(&request, balance_swap(trader, 1, 3)).unwrap();
        assert_eq!((swapped.amount_out, swapped.hops[0].lp_fee), (1, 1));
    }
    let one_fee: U256 = "340290874192793283295456993856614".parse().unwrap();
    for pool in pools {
        let state = dex.pool(pool);
        let growth = (state.fee_growth_global0_x128, state.fee_growth_global1_x128);
        assert_eq!(growth, (one_fee, one_fee));
    }
    on_tick_zero(&dex, pools);
    dex.check();
    (dex, pools)
}

fn on_tick_zero(dex: &Dex, pools: [PoolId; 3]) {
    let ticks: Vec<i32> = pools.iter().map(|pool| dex.pool(*pool).tick).collect();
    assert_eq!(ticks, vec![0, 0, 0]);
}

/// The trader's swap from its DEX balance with the spec's limit (the minimum out for exact
/// input, the maximum in for exact output), then the spec's check after it: every pool still
/// on tick 0. Returns each hop's pool, input and output.
fn swap(
    dex: &mut Dex,
    pools: [PoolId; 3],
    request: &RouteRequest,
    amount: u128,
    limit: u128,
) -> Vec<(PoolId, u128, u128)> {
    let swapped = dex
        .swap(request, balance_swap(other(), amount, limit))
        .unwrap();
    on_tick_zero(dex, pools);
    dex.check();
    swapped
        .hops
        .iter()
        .map(|hop| (hop.pool, hop.amount_in, hop.amount_out))
        .collect()
}

#[test]
fn exact_input_0_to_1() {
    let (mut dex, pools) = fixture();
    let hops = swap(&mut dex, pools, &exact_input(1, &[(2, MEDIUM)]), 2, 1);
    assert_eq!(hops, vec![(pools[0], 2, 1)]);
}

/// The spec sells 2 straight to the pool, down to the lowest price limit; the route gives the
/// same.
#[test]
fn exact_input_0_to_1_minimal() {
    let (mut dex, pools) = fixture();
    let mut throwaway = Overlay::new(&dex.live);
    let limit = U160::from(4_295_128_740_u64);
    let amount = SwapAmount::ExactIn(2);
    let mut budget = StepBudget::new(STEPS);
    let outcome = pool::swap(
        &mut throwaway,
        pools[0],
        true,
        amount,
        Some(limit),
        0,
        &mut budget,
    );
    let outcome = outcome.unwrap();
    assert!(outcome.filled);
    assert_eq!(outcome.tick_after, 0);
    let hops = swap(&mut dex, pools, &exact_input(1, &[(2, MEDIUM)]), 2, 1);
    assert_eq!(
        hops,
        vec![(pools[0], outcome.amount_in, outcome.amount_out)]
    );
    assert_eq!((outcome.amount_in, outcome.amount_out), (2, 1));
}

#[test]
fn exact_input_0_to_1_to_2() {
    let (mut dex, pools) = fixture();
    let request = exact_input(1, &[(2, MEDIUM), (3, MEDIUM)]);
    let hops = swap(&mut dex, pools, &request, 3, 1);
    assert_eq!(hops, vec![(pools[0], 3, 2), (pools[1], 2, 1)]);
}

/// The spec's price limit, the lowest, is not reached: a route of one pool.
#[test]
fn exact_input_single_0_to_1() {
    let (mut dex, pools) = fixture();
    let hops = swap(&mut dex, pools, &exact_input(1, &[(2, MEDIUM)]), 3, 1);
    assert_eq!(hops, vec![(pools[0], 3, 2)]);
}

#[test]
fn exact_output_0_to_1() {
    let (mut dex, pools) = fixture();
    let hops = swap(&mut dex, pools, &exact_output(&[(1, MEDIUM)], 2), 1, 10);
    assert_eq!(hops, vec![(pools[0], 2, 1)]);
}

#[test]
fn exact_output_0_to_1_to_2() {
    let (mut dex, pools) = fixture();
    let request = exact_output(&[(1, MEDIUM), (2, MEDIUM)], 3);
    let hops = swap(&mut dex, pools, &request, 1, 10);
    assert_eq!(hops, vec![(pools[0], 3, 2), (pools[1], 2, 1)]);
}

/// The spec's price limit, the lowest, is not reached: a route of one pool.
#[test]
fn exact_output_single_0_to_1() {
    let (mut dex, pools) = fixture();
    let hops = swap(&mut dex, pools, &exact_output(&[(1, MEDIUM)], 2), 1, 3);
    assert_eq!(hops, vec![(pools[0], 2, 1)]);
}
