//! The read views on PocketIC, through the candid interface a client uses: get_ticks lists
//! exactly the ticks the positions initialize (TickLens), the pool's active liquidity is the
//! sum of the positions in range (StateView's getLiquidity), and a client computes a
//! position's fee growth inside from get_pool and get_ticks (StateView's getFeeGrowthInside):
//! it equals what the position records when its fees are collected.

use std::collections::BTreeMap;

use candid::{Int, Nat};
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::{LiquidityFailure, PoolView, PositionView, TickView};

use crate::swapic_dex_suite::setup::custody::{with_custody, CustodyEnv};
use crate::swapic_dex_suite::setup::trading::{
    collect_args, full_range, provider, raw, to_dex, Pool, FEE_MEDIUM,
};

/// Every initialized tick of `pool`, page by page.
fn all_ticks(c: &CustodyEnv, pool: &Pool) -> Vec<TickView> {
    let mut ticks: Vec<TickView> = Vec::new();
    loop {
        let args = GetTicksArgs {
            pool: pool.key,
            start_after: ticks.last().map(|tick| tick.tick),
            limit: Some(500),
        };
        let page: Vec<TickView> = c.query("get_ticks", &args);
        if page.is_empty() {
            return ticks;
        }
        ticks.extend(page);
    }
}

fn int(value: &Int) -> i128 {
    i128::try_from(&value.0).expect("the value fits 128 bits")
}

/// The fee growth inside `lower..upper`, as a client computes it from the views with
/// Uniswap's getFeeGrowthInside, modulo 2^256.
fn fee_growth_inside(view: &PoolView, ticks: &[TickView], lower: i32, upper: i32) -> (Nat, Nat) {
    let modulus = Nat::from(1u8).0 << 256u32;
    let tick = |index: i32| {
        ticks
            .iter()
            .find(|tick| tick.tick == index)
            .expect("the tick is initialized")
    };
    let (lower_tick, upper_tick) = (tick(lower), tick(upper));
    let inside = |global: &Nat, lower_outside: &Nat, upper_outside: &Nat| {
        let below = if view.tick >= lower {
            lower_outside.0.clone()
        } else {
            (&global.0 + &modulus - &lower_outside.0) % &modulus
        };
        let above = if view.tick < upper {
            upper_outside.0.clone()
        } else {
            (&global.0 + &modulus - &upper_outside.0) % &modulus
        };
        Nat((&global.0 + &modulus * 2u32 - below - above) % &modulus)
    };
    (
        inside(
            &view.fee_growth_global0_x128,
            &lower_tick.fee_growth_outside0_x128,
            &upper_tick.fee_growth_outside0_x128,
        ),
        inside(
            &view.fee_growth_global1_x128,
            &lower_tick.fee_growth_outside1_x128,
            &upper_tick.fee_growth_outside1_x128,
        ),
    )
}

#[test]
fn a_client_reads_ticks_liquidity_and_fee_growth_inside_from_the_views() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.icrc, FEE_MEDIUM);
        let ranges = [
            full_range(FEE_MEDIUM),
            (-600, 600),
            (-60, 60),
            (-600, -60),
            (120, 600),
        ];
        let ids: Vec<u64> = ranges
            .iter()
            .map(|range| c.provide(&pool, *range, 1_000_000, 1_000_000))
            .collect();
        // Down past tick -60 and back up: the swaps cross ticks and earn fees in both tokens.
        c.move_price(&pool, pool.token0, 2_000_000);
        c.move_price(&pool, pool.token1, 3_000_000);

        let positions: Vec<PositionView> = ids
            .iter()
            .map(|id| c.position(*id).expect("the position is open"))
            .collect();
        assert_eq!(c.positions_of(provider()), positions);

        // TickLens: the initialized ticks are exactly the ends of the positions, each with
        // the liquidity that starts or ends there.
        let mut expected: BTreeMap<i32, (u128, i128)> = BTreeMap::new();
        for position in &positions {
            let liquidity = raw(&position.liquidity);
            let signed = i128::try_from(liquidity).unwrap();
            for (tick, net) in [
                (position.tick_lower, signed),
                (position.tick_upper, -signed),
            ] {
                let entry = expected.entry(tick).or_default();
                entry.0 += liquidity;
                entry.1 += net;
            }
        }
        let ticks = all_ticks(c, &pool);
        let listed: BTreeMap<i32, (u128, i128)> = ticks
            .iter()
            .map(|tick| {
                let used = raw(&tick.liquidity_gross);
                (tick.tick, (used, int(&tick.liquidity_net)))
            })
            .collect();
        assert_eq!(listed, expected);
        let zero = Nat::from(0u8);
        let crossed = |tick: &TickView| {
            tick.fee_growth_outside0_x128 != zero || tick.fee_growth_outside1_x128 != zero
        };
        assert!(ticks.iter().any(crossed), "no tick was crossed");

        // getLiquidity: the active liquidity is the sum of the positions in range.
        let view = c.pool_view(&pool);
        assert_eq!(c.pools(), vec![view.clone()]);
        let active: u128 = positions
            .iter()
            .filter(|position| position.tick_lower <= view.tick && view.tick < position.tick_upper)
            .map(|position| raw(&position.liquidity))
            .sum();
        assert_eq!(raw(&view.liquidity), active);

        // getFeeGrowthInside: a collect records the fee growth inside of the moment, and the
        // client's number from the views is the same.
        let mut earned = 0;
        // A position the swaps never reached owes nothing, so its collect is refused, and the
        // fee growth inside it recorded at opening is still the current one. Every other
        // collect pays what the position's view showed.
        let mut paid = Vec::new();
        for &id in &ids {
            let view = c.position(id).expect("the position is open");
            let owed = (raw(&view.tokens_owed0), raw(&view.tokens_owed1));
            let reply = c.collect_fees(provider().owner, &collect_args(id, to_dex(provider())));
            if owed == (0, 0) {
                let nothing = LiquidityFailure::NothingToCollect { position_id: id };
                assert_eq!(reply, Err(nothing));
            } else {
                let collected = reply.as_ref().map(|ok| (raw(&ok.fees0), raw(&ok.fees1)));
                assert_eq!(collected, Ok(owed), "position {id}");
            }
            paid.push((owed, reply));
            let position = c.position(id).expect("the position is open");
            let inside = fee_growth_inside(
                &c.pool_view(&pool),
                &all_ticks(c, &pool),
                position.tick_lower,
                position.tick_upper,
            );
            let recorded = (
                position.fee_growth_inside0_last_x128.clone(),
                position.fee_growth_inside1_last_x128.clone(),
            );
            assert_eq!(inside, recorded, "position {id}");
            if recorded.0 != zero && recorded.1 != zero {
                earned += 1;
            }
        }
        assert!(earned > 0, "no position earned fees in both tokens");

        // The loop's rule could pass with the view and the collect wrong in the same way, so
        // two positions are pinned: (120, 600), never in range, owes nothing and is refused;
        // the full range position, always in range, is paid fees in both tokens.
        let (owed, reply) = &paid[4];
        assert_eq!(*owed, (0, 0));
        assert_eq!(
            *reply,
            Err(LiquidityFailure::NothingToCollect {
                position_id: ids[4]
            })
        );
        let (owed, reply) = &paid[0];
        assert!(owed.0 > 0 && owed.1 > 0, "{owed:?}");
        let collected = reply.as_ref().map(|ok| (raw(&ok.fees0), raw(&ok.fees1)));
        assert_eq!(collected, Ok(*owed));
    });
}
