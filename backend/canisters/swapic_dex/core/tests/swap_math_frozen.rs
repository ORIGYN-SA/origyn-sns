//! The swap math of a released version is frozen.
//!
//! A swap's event stores no crossed tick rows, so the replay rebuilds every past swap by
//! running the swap math again on the state before it. A version whose math gives any swap a
//! different result would rebuild a different state from the same log. This test runs a
//! fixed scenario of swaps and pins each one's payload and every row it writes, crossed tick
//! rows included: exact input and exact output, one to four hops, both directions, all four
//! fee tiers, ladders of narrow positions that the swaps cross by the dozen, a protocol fee,
//! and a pool whose fee growth wraps past 2^256.
//!
//! When it fails, the swap math changed (or the stored form of a swap's payload or rows,
//! which needs a layout version of its own). A math change needs a new version, and the
//! replay must keep the old math for the events written before it. Never update the pinned
//! values of a released version to make this pass.

mod pool_support;

use alloy_primitives::U256;
use pool_support::dex::{balance_swap, exact_input, exact_output, Dex};
use pool_support::{account, encode_price_sqrt, max_tick, min_tick, E18};
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::ops;
use swapic_dex_core::route::{RouteRequest, SwapMode};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{Account, PoolId};

const TIERS: [(u32, i32); 4] = [(100, 1), (500, 10), (3_000, 60), (10_000, 200)];

/// What the test tells whoever breaks it.
const FROZEN: &str = "the swap math changed: a math change needs a new version, and the replay must keep the old math for the events written before it";

/// Narrow positions on each side of a pool's price.
const RUNGS: i32 = 30;

/// One swap's result as pinned: amount in, amount out, crossed ticks, and the SHA-256 of
/// its payload and every row it wrote, both as CBOR.
type Pinned = (&'static str, u128, u128, usize, &'static str);

const PINNED: [Pinned; 11] = [
    (
        "1 hop in, 0 for 1, 0.05%",
        30000000000000000000,
        29688924091794901727,
        19,
        "f347cc0792c1690d084f9678b41fbfd8f7518a9f7e38e557cf792b431bee0ca8",
    ),
    (
        "1 hop out, 1 for 0, 0.05%",
        44801765591340506757,
        45000000000000000000,
        30,
        "75eb463d0100977bd682c0a8f348189c4ff8f1b96c47ce08e435258d9787e5dd",
    ),
    (
        "1 hop in, 1 for 0, 0.01%",
        12000000000000000000,
        11991949715603315082,
        11,
        "6bb4b8e7ead1012483aece7c548a43978ef7292cf78d0a9f56298f3959168954",
    ),
    (
        "4 hops in",
        20000000000000000000,
        12458705205376606913,
        39,
        "b57082057f3e921185f322ba7456116a072b22b22f5e232b3040708749b21d5f",
    ),
    (
        "4 hops out",
        9446901123333440726,
        15000000000000000000,
        29,
        "e71f5580a4103b6accc3dbc7e7338a1cf68630d849ec10ac98b628639045d62f",
    ),
    (
        "2 hops in",
        25000000000000000000,
        12288782928375754710,
        13,
        "0ddd74070e7052166f18156bf8cf07d84b32830a14e5b1ddf0c05c4acc82ca48",
    ),
    (
        "3 hops out",
        12530943091822876257,
        8000000000000000000,
        15,
        "f3eb9b2850967650439bfdfe5637e987df1005961a328d5e7baa90aee8f73f15",
    ),
    (
        "wrap in, 0 for 1, 0.3%",
        40000000000000000000,
        38724625599209394764,
        10,
        "d871c4bea648db99120fa0942a94634bd439ae99530394a543c5b59468145218",
    ),
    (
        "wrap out, 1 for 0, 0.3%",
        69748629422578412090,
        70000000000000000000,
        17,
        "8635ba02b534f0fc84dbe02510f6f1cf29bba052eda77efdfef85cb2a7f75ca9",
    ),
    (
        "4 hops in, protocol fee",
        18000000000000000000,
        25724939119153514600,
        49,
        "53ff4113e707b9e92e1679bc7bbf4b3a833dd269fc992a122abf3bc6d70e7a6f",
    ),
    (
        "wrap in, protocol fee",
        35000000000000000000,
        32515413559600067184,
        8,
        "fee62d8c14797644f225accbde65eaf82e1989499391f11cafa12bd77a3836b2",
    ),
];

struct Scenario {
    dex: Dex,
    trader: Account,
    /// The pool whose fee growth starts just below 2^256.
    wrapping: PoolId,
    results: Vec<(&'static str, u128, u128, usize, String)>,
}

impl Scenario {
    /// Runs the swap on an overlay to see every row it writes, then through the log, and
    /// keeps its result. No minimum out; the most in is the trader's whole balance.
    fn swap(&mut self, label: &'static str, request: &RouteRequest, amount: u128) {
        let route = self.dex.route(request);
        let limit = match route.mode() {
            SwapMode::ExactInput => 0,
            SwapMode::ExactOutput => self.dex.balance(self.trader, route.token_in()),
        };
        let args = balance_swap(self.trader, amount, limit);
        let mut overlay = Overlay::new(&self.dex.live);
        let swapped = ops::swap(&mut overlay, &route, &args, self.dex.next_commit()).unwrap();
        let written: Changes = overlay.into_changes();
        assert_eq!(self.dex.swap(request, args).unwrap(), swapped, "{label}");
        let mut bytes = minicbor::to_vec(EventKind::Swapped(Box::new(swapped.clone()))).unwrap();
        bytes.extend(minicbor::to_vec(&written).unwrap());
        let hash: String = events::hash(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.results.push((
            label,
            swapped.amount_in,
            swapped.amount_out,
            written.ticks.len(),
            hash,
        ));
    }
}

/// Where the wrapping pool's fee growth starts.
fn near_wrap() -> U256 {
    U256::MAX - U256::from(10_u128.pow(30))
}

/// A pool of `token0`/`token1` at `fee` and the square root price `price`, with a full range
/// position and `RUNGS` one-spacing positions on each side of the price, all from `lp`.
fn pool(dex: &mut Dex, lp: Account, (token0, token1, fee): (u8, u8, u32), price: U256) -> PoolId {
    let pool = dex.create_pool(token0, token1, fee, price).unwrap();
    open_ladder(dex, lp, pool);
    pool
}

fn open_ladder(dex: &mut Dex, lp: Account, pool: PoolId) {
    let state = dex.pool(pool);
    let spacing = state.tick_spacing.get();
    let full = (min_tick(spacing), max_tick(spacing));
    dex.open_with(lp, pool, full, 1_000 * E18, 1_000 * E18);
    let base = state.tick.div_euclid(spacing) * spacing;
    for rung in -RUNGS..RUNGS {
        let lower = base + rung * spacing;
        dex.open_with(lp, pool, (lower, lower + spacing), E18, E18);
    }
}

fn scenario() -> Scenario {
    let mut dex = Dex::new(&TIERS, 5);
    let (lp, trader) = (account(1), account(2));
    for index in 1..=5 {
        let token = dex.token(index);
        dex.deposit(lp, token, 1_000_000 * E18);
        dex.deposit(trader, token, 1_000_000 * E18);
    }
    pool(&mut dex, lp, (1, 2, 500), encode_price_sqrt(1, 1));
    pool(&mut dex, lp, (2, 3, 3_000), encode_price_sqrt(2, 1));
    pool(&mut dex, lp, (3, 4, 10_000), encode_price_sqrt(1, 3));
    pool(&mut dex, lp, (4, 5, 100), encode_price_sqrt(1, 1));
    // A pool whose fee growth starts just below 2^256: the swaps below wrap it.
    let wrapping = dex
        .create_pool(1, 2, 3_000, encode_price_sqrt(1, 1))
        .unwrap();
    let mut state = dex.pool(wrapping);
    state.fee_growth_global0_x128 = near_wrap();
    state.fee_growth_global1_x128 = near_wrap();
    let limits = dex.live.config().limits;
    dex.record(
        pool_support::dex::governance(),
        EventKind::LimitsSet { limits },
        |ov| ov.set_pool(wrapping, state),
    );
    open_ladder(&mut dex, lp, wrapping);
    Scenario {
        dex,
        trader,
        wrapping,
        results: Vec::new(),
    }
}

/// The pinned scenario: every swap's result equals what this version's math gave.
#[test]
fn the_swap_math_is_frozen() {
    let mut run = scenario();
    let s = &mut run;
    s.swap(
        "1 hop in, 0 for 1, 0.05%",
        &exact_input(1, &[(2, 500)]),
        30 * E18,
    );
    s.swap(
        "1 hop out, 1 for 0, 0.05%",
        &exact_output(&[(2, 500)], 1),
        45 * E18,
    );
    s.swap(
        "1 hop in, 1 for 0, 0.01%",
        &exact_input(5, &[(4, 100)]),
        12 * E18,
    );
    s.swap(
        "4 hops in",
        &exact_input(1, &[(2, 500), (3, 3_000), (4, 10_000), (5, 100)]),
        20 * E18,
    );
    s.swap(
        "4 hops out",
        &exact_output(&[(5, 100), (4, 10_000), (3, 3_000), (2, 500)], 1),
        15 * E18,
    );
    s.swap(
        "2 hops in",
        &exact_input(3, &[(2, 3_000), (1, 500)]),
        25 * E18,
    );
    s.swap(
        "3 hops out",
        &exact_output(&[(2, 3_000), (3, 10_000), (4, 100)], 5),
        8 * E18,
    );
    s.swap(
        "wrap in, 0 for 1, 0.3%",
        &exact_input(1, &[(2, 3_000)]),
        40 * E18,
    );
    s.swap(
        "wrap out, 1 for 0, 0.3%",
        &exact_output(&[(2, 3_000)], 1),
        70 * E18,
    );
    let wrapped = s.dex.pool(s.wrapping);
    assert!(
        wrapped.fee_growth_global0_x128 < near_wrap(),
        "token0's growth wrapped"
    );
    assert!(
        wrapped.fee_growth_global1_x128 < near_wrap(),
        "token1's growth wrapped"
    );
    s.dex.set_config(|config| config.protocol_fee_divisor = 4);
    s.swap(
        "4 hops in, protocol fee",
        &exact_input(5, &[(4, 100), (3, 10_000), (2, 3_000), (1, 500)]),
        18 * E18,
    );
    s.swap(
        "wrap in, protocol fee",
        &exact_input(2, &[(1, 3_000)]),
        35 * E18,
    );
    run.dex.check();
    for (label, amount_in, amount_out, crossed, hash) in &run.results {
        println!("(\"{label}\", {amount_in}, {amount_out}, {crossed}, \"{hash}\"),");
    }
    let pinned: Vec<(&str, u128, u128, usize, String)> = PINNED
        .iter()
        .map(|(label, amount_in, amount_out, crossed, hash)| {
            (
                *label,
                *amount_in,
                *amount_out,
                *crossed,
                (*hash).to_owned(),
            )
        })
        .collect();
    assert_eq!(run.results, pinned, "{FROZEN}");
}
