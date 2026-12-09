//! v3-periphery's `QuoterV2.spec.ts` on the quote operation: the same pools, built through
//! the operations, quoted for the same amounts, with the same results, prices after each hop
//! and initialized ticks each hop crossed.
//!
//! Differences from QuoterV2: a quote reports no gas estimate (a hop reports the loop passes
//! it took), so those checks are left out. A route has no price limit: the exact input
//! singles, whose limit is not reached, run as routes and check that the price stayed inside
//! the limit; the exact output singles, which run to their limit, run on the engine.

mod pool_support;

use alloy_primitives::{aliases::U160, U256};
use pool_support::dex::{exact_input, exact_output, Dex};
use pool_support::{encode_price_sqrt, max_tick, min_tick, wallet, E18};
use swapic_dex_core::ops::Quote;
use swapic_dex_core::pool::{self, StepBudget, SwapAmount};
use swapic_dex_core::store::Overlay;
use swapic_dex_core::types::PoolId;

const MEDIUM: u32 = 3_000;

fn full() -> (i32, i32) {
    (min_tick(60), max_tick(60))
}

/// QuoterV2's `quotes` fixture; tokens 1, 2 and 3 are its tokens 0, 1 and 2. Pools 1-2 and
/// 2-3 hold a full range position of 1,000,000 of each token; pool 1-3 also holds 100 of
/// each on (-60, 60) and on (-120, 120). Returns the DEX and pools 1-2 and 1-3.
fn fixture() -> (Dex, PoolId, PoolId) {
    let mut dex = Dex::new(&[(MEDIUM, 60)], 3);
    let owner = wallet();
    for index in 1..=3 {
        let token = dex.token(index);
        dex.deposit(owner, token, E18);
    }
    let mut pools = Vec::new();
    for (a, b) in [(1, 2), (2, 3), (1, 3)] {
        let pool = dex
            .create_pool(a, b, MEDIUM, encode_price_sqrt(1, 1))
            .unwrap();
        dex.open_with(owner, pool, full(), 1_000_000, 1_000_000);
        pools.push(pool);
    }
    dex.open_with(owner, pools[2], (-60, 60), 100, 100);
    dex.open_with(owner, pools[2], (-120, 120), 100, 100);
    (dex, pools[0], pools[2])
}

/// QuoterV2's `createPoolWithZeroTickInitialized` on pool 1-3, after the fixture: another full
/// range position, and 100 of each token on (0, 60) and on (-120, 0).
fn zero_tick_initialized(dex: &mut Dex, pool: PoolId) {
    let owner = wallet();
    dex.open_with(owner, pool, full(), 1_000_000, 1_000_000);
    dex.open_with(owner, pool, (0, 60), 100, 100);
    dex.open_with(owner, pool, (-120, 0), 100, 100);
}

/// An exact input quote through the tokens of `path`, every pool medium.
fn quote_input(dex: &Dex, path: &[u8], amount: u128) -> Quote {
    let hops: Vec<(u8, u32)> = path[1..].iter().map(|token| (*token, MEDIUM)).collect();
    dex.quote(&exact_input(path[0], &hops), amount).unwrap()
}

/// An exact output quote through the tokens of `path`, in swap order.
fn quote_output(dex: &Dex, path: &[u8], amount: u128) -> Quote {
    let last = path.len() - 1;
    let hops: Vec<(u8, u32)> = path[..last].iter().map(|token| (*token, MEDIUM)).collect();
    dex.quote(&exact_output(&hops, path[last]), amount).unwrap()
}

/// The price after each hop, in swap order.
fn prices_after(quote: &Quote) -> Vec<U256> {
    quote.hops.iter().map(|hop| hop.sqrt_price_after).collect()
}

/// The initialized ticks each hop crossed, in swap order.
fn ticks_crossed(quote: &Quote) -> Vec<u32> {
    quote
        .hops
        .iter()
        .map(|hop| hop.initialized_ticks_crossed)
        .collect()
}

fn prices(texts: &[&str]) -> Vec<U256> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

#[test]
fn quote_exact_input_0_to_2_cross_2_tick() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3], 10_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(
        prices_after(&quote),
        prices(&["78461846509168490764501028180"])
    );
    assert_eq!(quote.amount_out, 9_871);
}

/// The swap ends on tick -120, an initialized tick.
#[test]
fn quote_exact_input_0_to_2_cross_2_tick_where_after_is_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3], 6_200);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(
        prices_after(&quote),
        prices(&["78757224507315167622282810783"])
    );
    assert_eq!(quote.amount_out, 6_143);
}

#[test]
fn quote_exact_input_0_to_2_cross_1_tick() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3], 4_000);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(
        prices_after(&quote),
        prices(&["78926452400586371254602774705"])
    );
    assert_eq!(quote.amount_out, 3_971);
}

#[test]
fn quote_exact_input_0_to_2_cross_0_tick_starting_tick_not_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3], 10);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79227483487511329217250071027"])
    );
    assert_eq!(quote.amount_out, 8);
}

#[test]
fn quote_exact_input_0_to_2_cross_0_tick_starting_tick_initialized() {
    let (mut dex, _, pool) = fixture();
    zero_tick_initialized(&mut dex, pool);
    let quote = quote_input(&dex, &[1, 3], 10);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79227817515327498931091950511"])
    );
    assert_eq!(quote.amount_out, 8);
}

#[test]
fn quote_exact_input_2_to_0_cross_2() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[3, 1], 10_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(
        prices_after(&quote),
        prices(&["80001962924147897865541384515"])
    );
    assert_eq!(quote.amount_out, 9_871);
}

/// The swap ends on tick 120, an initialized tick.
#[test]
fn quote_exact_input_2_to_0_cross_2_where_tick_after_is_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[3, 1], 6_250);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79705728824507063507279123685"])
    );
    assert_eq!(quote.amount_out, 6_190);
}

#[test]
fn quote_exact_input_2_to_0_cross_0_tick_starting_tick_initialized() {
    let (mut dex, _, pool) = fixture();
    zero_tick_initialized(&mut dex, pool);
    let quote = quote_input(&dex, &[3, 1], 200);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79235729830182478001034429156"])
    );
    assert_eq!(quote.amount_out, 198);
}

#[test]
fn quote_exact_input_2_to_0_cross_0_tick_starting_tick_not_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[3, 1], 103);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79235858216754624215638319723"])
    );
    assert_eq!(quote.amount_out, 101);
}

#[test]
fn quote_exact_input_2_to_1() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[3, 2], 10_000);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(
        prices_after(&quote),
        prices(&["80018067294531553039351583520"])
    );
    assert_eq!(quote.amount_out, 9_871);
}

#[test]
fn quote_exact_input_0_to_2_to_1() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3, 2], 10_000);
    assert_eq!(ticks_crossed(&quote), [2, 0]);
    assert_eq!(
        prices_after(&quote),
        prices(&[
            "78461846509168490764501028180",
            "80007846861567212939802016351"
        ])
    );
    assert_eq!(quote.amount_out, 9_745);
}

/// QuoterV2 quotes 2% below the price as the limit; the swap stops before it.
#[test]
fn quote_exact_input_single_0_to_2() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[1, 3], 10_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(quote.amount_out, 9_871);
    let after = quote.hops[0].sqrt_price_after;
    assert_eq!(after, prices(&["78461846509168490764501028180"])[0]);
    assert!(after > encode_price_sqrt(100, 102));
}

/// QuoterV2 quotes 2% above the price as the limit; the swap stops before it.
#[test]
fn quote_exact_input_single_2_to_0() {
    let (dex, _, _) = fixture();
    let quote = quote_input(&dex, &[3, 1], 10_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(quote.amount_out, 9_871);
    let after = quote.hops[0].sqrt_price_after;
    assert_eq!(after, prices(&["80001962924147897865541384515"])[0]);
    assert!(after < encode_price_sqrt(102, 100));
}

#[test]
fn quote_exact_output_0_to_2_cross_2_tick() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[1, 3], 15_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(quote.amount_in, 15_273);
    assert_eq!(
        prices_after(&quote),
        prices(&["78055527257643669242286029831"])
    );
}

/// The swap ends on tick -120, an initialized tick.
#[test]
fn quote_exact_output_0_to_2_cross_2_where_tick_after_is_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[1, 3], 6_143);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(
        prices_after(&quote),
        prices(&["78757225449310403327341205211"])
    );
    assert_eq!(quote.amount_in, 6_200);
}

#[test]
fn quote_exact_output_0_to_2_cross_1_tick() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[1, 3], 4_000);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(quote.amount_in, 4_029);
    assert_eq!(
        prices_after(&quote),
        prices(&["78924219757724709840818372098"])
    );
}

#[test]
fn quote_exact_output_0_to_2_cross_0_tick_starting_tick_initialized() {
    let (mut dex, _, pool) = fixture();
    zero_tick_initialized(&mut dex, pool);
    let quote = quote_output(&dex, &[1, 3], 100);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(quote.amount_in, 102);
    assert_eq!(
        prices_after(&quote),
        prices(&["79224329176051641448521403903"])
    );
}

#[test]
fn quote_exact_output_0_to_2_cross_0_tick_starting_tick_not_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[1, 3], 10);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(quote.amount_in, 12);
    assert_eq!(
        prices_after(&quote),
        prices(&["79227408033628034983534698435"])
    );
}

#[test]
fn quote_exact_output_2_to_0_cross_2_ticks() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[3, 1], 15_000);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(quote.amount_in, 15_273);
    assert_eq!(
        prices_after(&quote),
        prices(&["80418414376567919517220409857"])
    );
}

/// The swap ends on tick 120, an initialized tick.
#[test]
fn quote_exact_output_2_to_0_cross_2_where_tick_after_is_initialized() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[3, 1], 6_223);
    assert_eq!(ticks_crossed(&quote), [2]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79708304437530892332449657932"])
    );
    assert_eq!(quote.amount_in, 6_283);
}

#[test]
fn quote_exact_output_2_to_0_cross_1_tick() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[3, 1], 6_000);
    assert_eq!(ticks_crossed(&quote), [1]);
    assert_eq!(
        prices_after(&quote),
        prices(&["79690640184021170956740081887"])
    );
    assert_eq!(quote.amount_in, 6_055);
}

#[test]
fn quote_exact_output_2_to_1() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[3, 2], 9_871);
    assert_eq!(ticks_crossed(&quote), [0]);
    assert_eq!(
        prices_after(&quote),
        prices(&["80018020393569259756601362385"])
    );
    assert_eq!(quote.amount_in, 10_000);
}

/// QuoterV2 lists the prices and the ticks crossed in its path's order, last pool first;
/// ours are in swap order.
#[test]
fn quote_exact_output_0_to_2_to_1() {
    let (dex, _, _) = fixture();
    let quote = quote_output(&dex, &[1, 3, 2], 9_745);
    assert_eq!(ticks_crossed(&quote), [2, 0]);
    assert_eq!(
        prices_after(&quote),
        prices(&[
            "78461888503179331029803316753",
            "80007838904387594703933785072"
        ])
    );
    assert_eq!(quote.amount_in, 10_000);
}

/// An exact output of `u128::MAX` on pool 1-2 with QuoterV2's limit, on the engine: the
/// input to reach the limit, the price it stops at and the initialized ticks it crossed.
fn to_limit(dex: &Dex, pool: PoolId, zero_for_one: bool, limit: U256) -> (u128, U160, u32) {
    let mut throwaway = Overlay::new(&dex.live);
    let outcome = pool::swap(
        &mut throwaway,
        pool,
        zero_for_one,
        SwapAmount::ExactOut(u128::MAX),
        Some(limit.to::<U160>()),
        0,
        &mut StepBudget::new(1_000),
    )
    .unwrap();
    assert!(!outcome.filled);
    let crossed = outcome.initialized_ticks_crossed;
    (outcome.amount_in, outcome.sqrt_price_after, crossed)
}

#[test]
fn quote_exact_output_single_0_to_1() {
    let (dex, pool, _) = fixture();
    let (amount_in, after, crossed) = to_limit(&dex, pool, true, encode_price_sqrt(100, 102));
    assert_eq!(amount_in, 9_981);
    assert_eq!(crossed, 0);
    assert_eq!(
        U256::from(after),
        prices(&["78447570448055484695608110440"])[0]
    );
}

#[test]
fn quote_exact_output_single_1_to_0() {
    let (dex, pool, _) = fixture();
    let (amount_in, after, crossed) = to_limit(&dex, pool, false, encode_price_sqrt(102, 100));
    assert_eq!(amount_in, 9_981);
    assert_eq!(crossed, 0);
    assert_eq!(
        U256::from(after),
        prices(&["80016521857016594389520272648"])[0]
    );
}
