//! Uniswap v3-core `UniswapV3Pool.spec.ts`, ported test by test onto the engine.
//!
//! Where Swapic DEX differs from v3, the ported test checks our rule:
//! - A pool is created at its starting price, so "initialize" tests create the pool, and
//!   "not initialized" means a pool that does not exist.
//! - `burn` pays the principal out at once (rounded down, as v3 books it) instead of adding
//!   it to the owed amounts, so the owed amounts hold fees only. "poke is not allowed on
//!   uninitialized position": v3 owes 3 of token0 after the burn; here the burn pays the 3
//!   and the owed amount stays 0. The limit order tests get v3's collect total as the burn's
//!   principal plus the collect's fees.
//! - Owed fees never wrap. "works well after the cap binds" (v3 owes `MaxUint128`, the
//!   truncation of `1e18 * 2^128 - 1`) and "overflow max uint 128 after poke burns fees owed to
//!   0" (v3 wraps the owed amount to 0) refuse the poke with `FeesOverflow` and write nothing.
//! - The protocol fee is one divisor for both tokens. "fees collected can differ between
//!   token0 and token1" (v3 `setFeeProtocol(8, 5)`) sets 8 before the token0 swap and 5
//!   before the token1 swap. v3's `collectProtocol` leaves 1 wei of each token in the pool;
//!   our protocol fee balances hold the whole share, so they are one more than v3's
//!   transfers (83333333333333, 62500000000000 and 99999999999999). The share is taken per
//!   swap step, so a swap that crosses a bitmap word can give one less than a share of the
//!   swap's whole fee, as in v3.
//! - Flash loans do not exist. The fee overflow scenarios donate fees the way v3's `flash`
//!   does (fee growth += paid * 2^128 / liquidity, wrapping) and check what each position is
//!   owed; collecting `MaxUint128` of both tokens needs reserves past `u128`.
//! - Swaps are paid from a DEX balance, never by a callback. The underpayment tests deposit
//!   into the balance what v3's payer sends: too little or the wrong token is refused with
//!   `InsufficientDexBalance`, and paying more takes only the exact input.

mod pool_support;

use alloy_primitives::{aliases::U160, U256};
use pool_support::dex::{balance_swap, exact_input, exact_output, Dex};
use pool_support::engine::Engine;
use pool_support::{encode_price_sqrt, expand, max_tick, min_tick, other, wallet, E18};
use swapic_dex_core::math::full_math::mul_div;
use swapic_dex_core::math::tick_math::{get_sqrt_price_at_tick, MAX_SQRT_PRICE, MIN_SQRT_PRICE};
use swapic_dex_core::ops::{CreatePoolFailure, SwapFailure};
use swapic_dex_core::pool::{InvalidTicks, PoolError, SwapAmount};
use swapic_dex_core::position::PositionError;
use swapic_dex_core::tick::TickError;
use swapic_dex_core::types::{Config, PositionId};

const MEDIUM: (u32, i32) = (3_000, 60);
const LOW: (u32, i32) = (500, 10);

fn engine(tier: (u32, i32), price: U256) -> Engine {
    Engine::new(tier.0, tier.1, price)
}

/// "after initialization": the medium pool at 1:10 with 3161 of full range liquidity.
fn after_initialization() -> Engine {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 10));
    pool.mint(wallet(), min_tick(60), max_tick(60), 3161)
        .unwrap();
    pool
}

/// v3's `initializeAtZeroTick`: price 1 and 2e18 of full range liquidity.
fn at_zero_tick(tier: (u32, i32)) -> Engine {
    let mut pool = engine(tier, encode_price_sqrt(1, 1));
    let spacing = tier.1;
    pool.mint(wallet(), min_tick(spacing), max_tick(spacing), expand(2))
        .unwrap();
    pool
}

fn u160(value: U256) -> U160 {
    U160::from(value)
}

#[test]
fn constructor_initializes_immutables() {
    let pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let state = pool.state();
    assert_eq!((state.token0.0, state.token1.0), (0, 1));
    assert_eq!(state.tick_spacing.get(), 60);
    assert_eq!(
        pool.max_liquidity_per_tick(),
        11_505_743_598_341_114_571_880_798_222_544_994
    );
}

#[test]
fn fails_if_already_initialized() {
    let mut dex = Dex::new(&[MEDIUM], 2);
    let pool = dex
        .create_pool(1, 2, 3_000, encode_price_sqrt(1, 1))
        .unwrap();
    assert_eq!(
        dex.create_pool(1, 2, 3_000, encode_price_sqrt(1, 1)),
        Err(CreatePoolFailure::PoolAlreadyInitialized { pool_id: pool })
    );
    dex.check();
}

#[test]
fn fails_if_starting_price_is_too_low() {
    for sqrt_price_x96 in [U256::ONE, U256::from(MIN_SQRT_PRICE) - U256::ONE] {
        assert_eq!(
            Engine::try_new(3_000, 60, sqrt_price_x96).err(),
            Some(CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96 })
        );
    }
}

#[test]
fn fails_if_starting_price_is_too_high() {
    for sqrt_price_x96 in [U256::from(MAX_SQRT_PRICE), (U256::ONE << 160) - U256::ONE] {
        assert_eq!(
            Engine::try_new(3_000, 60, sqrt_price_x96).err(),
            Some(CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96 })
        );
    }
}

#[test]
fn can_be_initialized_at_min_sqrt_ratio() {
    let pool = engine(MEDIUM, U256::from(MIN_SQRT_PRICE));
    assert_eq!(pool.state().tick, min_tick(1));
}

#[test]
fn can_be_initialized_at_max_sqrt_ratio_minus_1() {
    let pool = engine(MEDIUM, U256::from(MAX_SQRT_PRICE) - U256::ONE);
    assert_eq!(pool.state().tick, max_tick(1) - 1);
}

#[test]
fn sets_initial_variables() {
    let price = encode_price_sqrt(1, 2);
    let pool = engine(MEDIUM, price);
    assert_eq!(pool.state().sqrt_price_x96, price);
    assert_eq!(pool.state().tick, -6932);
    assert_eq!(pool.state().liquidity, 0);
}

#[test]
fn emits_a_initialized_event_with_the_input_tick() {
    let mut dex = Dex::new(&[MEDIUM], 2);
    let price = encode_price_sqrt(1, 2);
    dex.create_pool(1, 2, 3_000, price).unwrap();
    let Some(swapic_dex_core::events::EventKind::PoolCreated {
        sqrt_price_x96,
        tick,
        ..
    }) = dex.events.last().map(|event| event.kind.clone())
    else {
        panic!("the last event creates the pool");
    };
    assert_eq!((sqrt_price_x96, tick), (price, -6932));
    dex.check();
}

#[test]
fn fails_if_not_initialized() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    pool.pool = swapic_dex_core::types::PoolId(7);
    let missing = pool.pool;
    assert_eq!(
        pool.mint(wallet(), -60, 60, 1),
        Err(PoolError::PoolNotInitialized(missing))
    );
}

#[test]
fn fails_if_tick_lower_greater_than_tick_upper() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), 1, 0, 1),
        Err(PoolError::InvalidTicks(InvalidTicks::TicksMisordered {
            tick_lower: 1,
            tick_upper: 0
        }))
    );
}

#[test]
fn fails_if_tick_lower_less_than_min_tick() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), -887_273, 0, 1),
        Err(PoolError::InvalidTicks(
            InvalidTicks::TickLowerOutOfBounds {
                tick_lower: -887_273
            }
        ))
    );
}

#[test]
fn fails_if_tick_upper_greater_than_max_tick() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), 0, 887_273, 1),
        Err(PoolError::InvalidTicks(
            InvalidTicks::TickUpperOutOfBounds {
                tick_upper: 887_273
            }
        ))
    );
}

#[test]
fn fails_if_amount_exceeds_the_max() {
    let mut pool = after_initialization();
    let max = pool.max_liquidity_per_tick();
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    assert_eq!(
        pool.mint(wallet(), lower, upper, max + 1),
        Err(PoolError::Tick(TickError::TickLiquidityOverflow {
            tick: lower
        }))
    );
    pool.mint(wallet(), lower, upper, max).unwrap();
    pool.check();
}

#[test]
fn fails_if_total_amount_at_tick_exceeds_the_max() {
    let mut pool = after_initialization();
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(wallet(), lower, upper, 1000).unwrap();
    let max = pool.max_liquidity_per_tick();
    for (low, high) in [(lower, upper), (lower + 60, upper), (lower, upper - 60)] {
        assert!(matches!(
            pool.mint(wallet(), low, high, max - 1000 + 1),
            Err(PoolError::Tick(TickError::TickLiquidityOverflow { .. }))
        ));
    }
    pool.mint(wallet(), lower, upper, max - 1000).unwrap();
    pool.check();
}

#[test]
fn fails_if_amount_is_0() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), min_tick(60) + 60, max_tick(60) - 60, 0),
        Err(PoolError::ZeroLiquidity)
    );
}

#[test]
fn initial_balances() {
    assert_eq!(after_initialization().reserves(), (9996, 1000));
}

#[test]
fn initial_tick() {
    assert_eq!(after_initialization().state().tick, -23028);
}

#[test]
fn transfers_token0_only() {
    let mut pool = after_initialization();
    assert_eq!(pool.mint(wallet(), -22980, 0, 10_000), Ok((21549, 0)));
    assert_eq!(pool.reserves(), (9996 + 21549, 1000));
    pool.check();
}

#[test]
fn max_tick_with_max_leverage() {
    let mut pool = after_initialization();
    pool.mint(wallet(), max_tick(60) - 60, max_tick(60), 1 << 102)
        .unwrap();
    assert_eq!(pool.reserves(), (9996 + 828_011_525, 1000));
    pool.check();
}

#[test]
fn works_for_max_tick() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), -22980, max_tick(60), 10_000),
        Ok((31549, 0))
    );
    assert_eq!(pool.reserves(), (9996 + 31549, 1000));
}

#[test]
fn removing_works_above_current_price() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 10_000).unwrap();
    assert_eq!(pool.burn(wallet(), -240, 0, 10_000), Ok((120, 0)));
    assert_eq!(pool.collect(wallet(), -240, 0), Ok((0, 0)));
    pool.check();
}

#[test]
fn adds_liquidity_to_liquidity_gross() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 100).unwrap();
    assert_eq!(
        [
            pool.liquidity_gross(-240),
            pool.liquidity_gross(0),
            pool.liquidity_gross(60),
            pool.liquidity_gross(120)
        ],
        [100, 100, 0, 0]
    );
    pool.mint(wallet(), -240, 60, 150).unwrap();
    assert_eq!(
        [
            pool.liquidity_gross(-240),
            pool.liquidity_gross(0),
            pool.liquidity_gross(60),
            pool.liquidity_gross(120)
        ],
        [250, 100, 150, 0]
    );
    pool.mint(wallet(), 0, 120, 60).unwrap();
    assert_eq!(
        [
            pool.liquidity_gross(-240),
            pool.liquidity_gross(0),
            pool.liquidity_gross(60),
            pool.liquidity_gross(120)
        ],
        [250, 160, 150, 60]
    );
    pool.check();
}

#[test]
fn removes_liquidity_from_liquidity_gross() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 100).unwrap();
    pool.mint(wallet(), -240, 0, 40).unwrap();
    pool.burn(wallet(), -240, 0, 90).unwrap();
    assert_eq!(
        [pool.liquidity_gross(-240), pool.liquidity_gross(0)],
        [50, 50]
    );
    pool.check();
}

#[test]
fn clears_tick_lower_if_last_position_is_removed() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 100).unwrap();
    pool.burn(wallet(), -240, 0, 100).unwrap();
    assert_eq!(pool.tick(-240), None);
}

#[test]
fn clears_tick_upper_if_last_position_is_removed() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 100).unwrap();
    pool.burn(wallet(), -240, 0, 100).unwrap();
    assert_eq!(pool.tick(0), None);
}

#[test]
fn only_clears_the_tick_that_is_not_used_at_all() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -240, 0, 100).unwrap();
    pool.mint(wallet(), -60, 0, 250).unwrap();
    pool.burn(wallet(), -240, 0, 100).unwrap();
    assert_eq!(pool.tick(-240), None);
    let kept = pool.tick(-60).unwrap();
    assert_eq!(kept.liquidity_gross, 250);
    assert_eq!(kept.fee_growth_outside0_x128, U256::ZERO);
    assert_eq!(kept.fee_growth_outside1_x128, U256::ZERO);
    pool.check();
}

#[test]
fn price_within_range_transfers_current_price_of_both_tokens() {
    let mut pool = after_initialization();
    let range = (min_tick(60) + 60, max_tick(60) - 60);
    assert_eq!(pool.mint(wallet(), range.0, range.1, 100), Ok((317, 32)));
    assert_eq!(pool.reserves(), (9996 + 317, 1000 + 32));
}

#[test]
fn initializes_lower_tick() {
    let mut pool = after_initialization();
    pool.mint(wallet(), min_tick(60) + 60, max_tick(60) - 60, 100)
        .unwrap();
    assert_eq!(pool.liquidity_gross(min_tick(60) + 60), 100);
}

#[test]
fn initializes_upper_tick() {
    let mut pool = after_initialization();
    pool.mint(wallet(), min_tick(60) + 60, max_tick(60) - 60, 100)
        .unwrap();
    assert_eq!(pool.liquidity_gross(max_tick(60) - 60), 100);
}

#[test]
fn works_for_min_max_tick() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), min_tick(60), max_tick(60), 10_000),
        Ok((31623, 3163))
    );
    assert_eq!(pool.reserves(), (9996 + 31623, 1000 + 3163));
}

#[test]
fn removing_works_including_current_price() {
    let mut pool = after_initialization();
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(wallet(), lower, upper, 100).unwrap();
    assert_eq!(pool.burn(wallet(), lower, upper, 100), Ok((316, 31)));
    assert_eq!(pool.collect(wallet(), lower, upper), Ok((0, 0)));
    pool.check();
}

#[test]
fn transfers_token1_only() {
    let mut pool = after_initialization();
    assert_eq!(pool.mint(wallet(), -46080, -23040, 10_000), Ok((0, 2162)));
    assert_eq!(pool.reserves(), (9996, 1000 + 2162));
}

#[test]
fn min_tick_with_max_leverage() {
    let mut pool = after_initialization();
    pool.mint(wallet(), min_tick(60), min_tick(60) + 60, 1 << 102)
        .unwrap();
    assert_eq!(pool.reserves(), (9996, 1000 + 828_011_520));
}

#[test]
fn works_for_min_tick() {
    let mut pool = after_initialization();
    assert_eq!(
        pool.mint(wallet(), min_tick(60), -23040, 10_000),
        Ok((0, 3161))
    );
    assert_eq!(pool.reserves(), (9996, 1000 + 3161));
}

#[test]
fn removing_works_below_current_price() {
    let mut pool = after_initialization();
    pool.mint(wallet(), -46080, -46020, 10_000).unwrap();
    assert_eq!(pool.burn(wallet(), -46080, -46020, 10_000), Ok((0, 3)));
    assert_eq!(pool.collect(wallet(), -46080, -46020), Ok((0, 0)));
    pool.check();
}

#[test]
fn protocol_fees_accumulate_as_expected_during_swap() {
    let mut pool = after_initialization();
    pool.divisor = 6;
    pool.mint(wallet(), min_tick(60) + 60, max_tick(60) - 60, E18)
        .unwrap();
    pool.swap_exact0_for1(E18 / 10);
    pool.swap_exact1_for0(E18 / 100);
    assert_eq!(
        pool.protocol_fees(),
        (50_000_000_000_000, 5_000_000_000_000)
    );
    pool.check();
}

#[test]
fn positions_are_protected_before_protocol_fee_is_turned_on() {
    let mut pool = after_initialization();
    pool.mint(wallet(), min_tick(60) + 60, max_tick(60) - 60, E18)
        .unwrap();
    pool.swap_exact0_for1(E18 / 10);
    pool.swap_exact1_for0(E18 / 100);
    assert_eq!(pool.protocol_fees(), (0, 0));
    pool.divisor = 6;
    assert_eq!(pool.protocol_fees(), (0, 0));
}

#[test]
fn poke_is_not_allowed_on_uninitialized_position() {
    let mut pool = after_initialization();
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(other(), lower, upper, E18).unwrap();
    pool.swap_exact0_for1(E18 / 10);
    pool.swap_exact1_for0(E18 / 100);
    assert_eq!(
        pool.poke(wallet(), lower, upper),
        Err(PoolError::PositionNotFound(PositionId(u64::MAX)))
    );
    pool.mint(wallet(), lower, upper, 1).unwrap();
    let checkpoints = |pool: &Engine| {
        let position = pool.position(wallet(), lower, upper).unwrap();
        (
            position.liquidity,
            position.fee_growth_inside0_last_x128,
            position.fee_growth_inside1_last_x128,
            position.tokens_owed0,
            position.tokens_owed1,
        )
    };
    let inside0 = U256::from(102_084_710_076_281_216_349_243_831_104_605_583u128);
    let inside1 = U256::from(10_208_471_007_628_121_634_924_383_110_460_558u128);
    assert_eq!(checkpoints(&pool), (1, inside0, inside1, 0, 0));
    assert_eq!(pool.burn(wallet(), lower, upper, 1), Ok((3, 0)));
    assert_eq!(checkpoints(&pool), (0, inside0, inside1, 0, 0));
    pool.check();
}

#[test]
fn does_not_clear_the_position_fee_growth_snapshot_if_no_more_liquidity() {
    let mut pool = at_zero_tick(MEDIUM);
    let (lower, upper) = (min_tick(60), max_tick(60));
    pool.mint(other(), lower, upper, E18).unwrap();
    pool.swap_exact0_for1(E18);
    pool.swap_exact1_for0(E18);
    pool.burn(other(), lower, upper, E18).unwrap();
    let position = pool.position(other(), lower, upper).unwrap();
    assert_eq!(position.liquidity, 0);
    assert_ne!(position.tokens_owed0, 0);
    assert_ne!(position.tokens_owed1, 0);
    assert_eq!(
        position.fee_growth_inside0_last_x128,
        U256::from(340_282_366_920_938_463_463_374_607_431_768_211u128)
    );
    assert_eq!(
        position.fee_growth_inside1_last_x128,
        U256::from(340_282_366_920_938_576_890_830_247_744_589_365u128)
    );
    pool.check();
}

#[test]
fn clears_the_tick_if_its_the_last_position_using_it() {
    let mut pool = at_zero_tick(MEDIUM);
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(wallet(), lower, upper, 1).unwrap();
    pool.swap_exact0_for1(E18);
    pool.burn(wallet(), lower, upper, 1).unwrap();
    assert_eq!((pool.tick(lower), pool.tick(upper)), (None, None));
    pool.check();
}

#[test]
fn clears_only_the_lower_tick_if_upper_is_still_used() {
    let mut pool = at_zero_tick(MEDIUM);
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(wallet(), lower, upper, 1).unwrap();
    pool.mint(wallet(), lower + 60, upper, 1).unwrap();
    pool.swap_exact0_for1(E18);
    pool.burn(wallet(), lower, upper, 1).unwrap();
    assert_eq!(pool.tick(lower), None);
    assert_ne!(pool.liquidity_gross(upper), 0);
    pool.check();
}

#[test]
fn clears_only_the_upper_tick_if_lower_is_still_used() {
    let mut pool = at_zero_tick(MEDIUM);
    let (lower, upper) = (min_tick(60) + 60, max_tick(60) - 60);
    pool.mint(wallet(), lower, upper, 1).unwrap();
    pool.mint(wallet(), lower, upper - 60, 1).unwrap();
    pool.swap_exact0_for1(E18);
    pool.burn(wallet(), lower, upper, 1).unwrap();
    assert_ne!(pool.liquidity_gross(lower), 0);
    assert_eq!(pool.tick(upper), None);
    pool.check();
}

/// Mints `liquidity` on `range` at tick 0 and returns what each reserve grew by and the
/// active liquidity before and after.
fn mint_beside_price(range: (i32, i32), liquidity: u128) -> ((u128, u128), u128, u128) {
    let mut pool = at_zero_tick(LOW);
    let before = pool.state().liquidity;
    let paid = pool.mint(wallet(), range.0, range.1, liquidity).unwrap();
    pool.check();
    (paid, before, pool.state().liquidity)
}

#[test]
fn mint_to_the_right_of_the_current_price() {
    let (paid, before, after) = mint_beside_price((10, 20), 1000);
    assert!(after >= before);
    assert_eq!(paid, (1, 0));
}

#[test]
fn mint_to_the_left_of_the_current_price() {
    let (paid, before, after) = mint_beside_price((-20, -10), 1000);
    assert!(after >= before);
    assert_eq!(paid, (0, 1));
}

#[test]
fn mint_within_the_current_price() {
    let (paid, before, after) = mint_beside_price((-10, 10), 1000);
    assert!(after >= before);
    assert_eq!(paid, (1, 1));
}

#[test]
fn cannot_remove_more_than_the_entire_position() {
    let mut pool = at_zero_tick(LOW);
    pool.mint(wallet(), -10, 10, expand(1000)).unwrap();
    let before = pool.store.clone();
    assert!(matches!(
        pool.burn(wallet(), -10, 10, expand(1001)),
        Err(PoolError::Tick(TickError::LiquidityGross { tick: -10, .. }))
    ));
    assert!(swapic_dex_core::replay::diff(&before, &pool.store).is_empty());
}

#[test]
fn collect_fees_within_the_current_price_after_swap() {
    let mut pool = at_zero_tick(LOW);
    let (lower, upper) = (-1000, 1000);
    pool.mint(wallet(), lower, upper, expand(100)).unwrap();
    let before = pool.state().liquidity;
    pool.swap_exact0_for1(E18);
    assert!(pool.state().liquidity >= before, "k increases");
    let reserves_before = pool.reserves();
    pool.poke(wallet(), lower, upper).unwrap();
    let (fees0, fees1) = pool.collect(wallet(), lower, upper).unwrap();
    pool.poke(wallet(), lower, upper).unwrap();
    assert_eq!(pool.collect(wallet(), lower, upper), Ok((0, 0)));
    assert!(fees0 > 0);
    assert_eq!(fees1, 0);
    let reserves_after = pool.reserves();
    assert!(reserves_after.0 < reserves_before.0);
    assert_eq!(reserves_after.1, reserves_before.1);
    pool.check();
}

#[test]
fn returns_0_before_initialization() {
    assert_eq!(engine(MEDIUM, encode_price_sqrt(1, 1)).state().liquidity, 0);
}

#[test]
fn returns_initial_liquidity() {
    assert_eq!(at_zero_tick(MEDIUM).state().liquidity, expand(2));
}

#[test]
fn returns_in_supply_in_range() {
    let mut pool = at_zero_tick(MEDIUM);
    pool.mint(wallet(), -60, 60, expand(3)).unwrap();
    assert_eq!(pool.state().liquidity, expand(5));
}

#[test]
fn excludes_supply_at_tick_above_current_tick() {
    let mut pool = at_zero_tick(MEDIUM);
    pool.mint(wallet(), 60, 120, expand(3)).unwrap();
    assert_eq!(pool.state().liquidity, expand(2));
}

#[test]
fn excludes_supply_at_tick_below_current_tick() {
    let mut pool = at_zero_tick(MEDIUM);
    pool.mint(wallet(), -120, -60, expand(3)).unwrap();
    assert_eq!(pool.state().liquidity, expand(2));
}

#[test]
fn updates_correctly_when_exiting_range() {
    let mut pool = at_zero_tick(MEDIUM);
    pool.mint(wallet(), 0, 60, expand(1)).unwrap();
    assert_eq!(pool.state().liquidity, expand(3));
    pool.swap_exact0_for1(1);
    assert_eq!(pool.state().tick, -1);
    assert_eq!(pool.state().liquidity, expand(2));
    pool.check();
}

#[test]
fn updates_correctly_when_entering_range() {
    let mut pool = at_zero_tick(MEDIUM);
    pool.mint(wallet(), -60, 0, expand(1)).unwrap();
    assert_eq!(pool.state().liquidity, expand(2));
    pool.swap_exact0_for1(1);
    assert_eq!(pool.state().tick, -1);
    assert_eq!(pool.state().liquidity, expand(3));
    pool.check();
}

/// A limit order on (0, 120) or (-120, 0) taken by a swap of 2e18: returns the principal the
/// burn pays out and the fees collected after it.
fn limit_order(zero_for_one_order: bool, divisor: u8) -> ((u128, u128), (u128, u128)) {
    let mut pool = at_zero_tick(MEDIUM);
    pool.divisor = divisor;
    let (lower, upper) = if zero_for_one_order {
        (0, 120)
    } else {
        (-120, 0)
    };
    let paid = pool.mint(wallet(), lower, upper, E18).unwrap();
    let expected_paid = if zero_for_one_order {
        (5_981_737_760_509_663, 0)
    } else {
        (0, 5_981_737_760_509_663)
    };
    assert_eq!(paid, expected_paid);
    if zero_for_one_order {
        pool.swap_exact1_for0(expand(2));
    } else {
        pool.swap_exact0_for1(expand(2));
    }
    let principal = pool.burn(wallet(), lower, upper, E18).unwrap();
    let fees = pool.collect(wallet(), lower, upper).unwrap();
    if zero_for_one_order {
        assert!(pool.state().tick >= 120);
    } else {
        assert!(pool.state().tick < -120);
    }
    pool.check();
    (principal, fees)
}

#[test]
fn limit_selling_0_for_1_at_tick_0_thru_1() {
    let (principal, fees) = limit_order(true, 0);
    assert_eq!(principal, (0, 6_017_734_268_818_165));
    assert_eq!(fees, (0, 18_107_525_382_602));
}

#[test]
fn limit_selling_1_for_0_at_tick_0_thru_minus_1() {
    let (principal, fees) = limit_order(false, 0);
    assert_eq!(principal, (6_017_734_268_818_165, 0));
    assert_eq!(fees, (18_107_525_382_602, 0));
}

#[test]
fn fee_is_on_limit_selling_0_for_1_at_tick_0_thru_1() {
    let (principal, fees) = limit_order(true, 6);
    assert_eq!(principal, (0, 6_017_734_268_818_165));
    assert_eq!(fees, (0, 15_089_604_485_501));
}

#[test]
fn fee_is_on_limit_selling_1_for_0_at_tick_0_thru_minus_1() {
    let (principal, fees) = limit_order(false, 6);
    assert_eq!(principal, (6_017_734_268_818_165, 0));
    assert_eq!(fees, (15_089_604_485_501, 0));
}

fn low_pool() -> Engine {
    engine(LOW, encode_price_sqrt(1, 1))
}

#[test]
fn works_with_multiple_lps() {
    let mut pool = low_pool();
    let (min, max) = (min_tick(10), max_tick(10));
    pool.mint(wallet(), min, max, E18).unwrap();
    pool.mint(wallet(), min + 10, max - 10, expand(2)).unwrap();
    pool.swap_exact0_for1(E18);
    pool.poke(wallet(), min, max).unwrap();
    pool.poke(wallet(), min + 10, max - 10).unwrap();
    assert_eq!(
        pool.position(wallet(), min, max).unwrap().tokens_owed0,
        166_666_666_666_667
    );
    assert_eq!(
        pool.position(wallet(), min + 10, max - 10)
            .unwrap()
            .tokens_owed0,
        333_333_333_333_334
    );
    pool.check();
}

/// `type(uint128).max * 2**128 / 1e18`.
fn magic_number() -> U256 {
    U256::from_str_radix(
        "115792089237316195423570985008687907852929702298719625575994",
        10,
    )
    .unwrap()
}

fn large_increase(growth: U256) -> Result<(u128, u128), PoolError> {
    let mut pool = low_pool();
    let (min, max) = (min_tick(10), max_tick(10));
    pool.mint(wallet(), min, max, E18).unwrap();
    pool.set_fee_growth(Some(growth), None);
    pool.poke(wallet(), min, max)?;
    let position = pool.position(wallet(), min, max).unwrap();
    Ok((position.tokens_owed0, position.tokens_owed1))
}

#[test]
fn works_just_before_the_cap_binds() {
    assert_eq!(large_increase(magic_number()), Ok((u128::MAX - 1, 0)));
}

#[test]
fn works_just_after_the_cap_binds() {
    assert_eq!(
        large_increase(magic_number() + U256::ONE),
        Ok((u128::MAX, 0))
    );
}

#[test]
fn works_well_after_the_cap_binds() {
    assert_eq!(
        large_increase(U256::MAX),
        Err(PoolError::Position(PositionError::FeesOverflow))
    );
}

/// "works across overflow boundaries": both fee growths start at `MaxUint256`.
fn across_overflow(swaps: &[bool]) -> (u128, u128) {
    let mut pool = low_pool();
    pool.set_fee_growth(Some(U256::MAX), Some(U256::MAX));
    let (min, max) = (min_tick(10), max_tick(10));
    pool.mint(wallet(), min, max, expand(10)).unwrap();
    for zero_for_one in swaps {
        if *zero_for_one {
            pool.swap_exact0_for1(E18);
        } else {
            pool.swap_exact1_for0(E18);
        }
    }
    pool.poke(wallet(), min, max).unwrap();
    let collected = pool.collect(wallet(), min, max).unwrap();
    pool.check();
    collected
}

#[test]
fn token0() {
    assert_eq!(across_overflow(&[true]), (499_999_999_999_999, 0));
}

#[test]
fn token1() {
    assert_eq!(across_overflow(&[false]), (0, 499_999_999_999_999));
}

#[test]
fn token0_and_token1() {
    assert_eq!(
        across_overflow(&[true, false]),
        (499_999_999_999_999, 500_000_000_000_000)
    );
}

/// "#feeProtocol": the low pool at 1:1 with 1000e18 of full range liquidity.
fn fee_protocol_pool() -> Engine {
    let mut pool = low_pool();
    pool.mint(wallet(), min_tick(10), max_tick(10), expand(1000))
        .unwrap();
    pool
}

/// v3's `swapAndGetFeesOwed`: a swap of `amount`, a poke when asked, and what is owed.
fn swap_and_get_fees_owed(
    pool: &mut Engine,
    amount: u128,
    zero_for_one: bool,
    poke: bool,
) -> (u128, u128) {
    if zero_for_one {
        pool.swap_exact0_for1(amount);
    } else {
        pool.swap_exact1_for0(amount);
    }
    let (min, max) = (min_tick(10), max_tick(10));
    if poke {
        pool.poke(wallet(), min, max).unwrap();
    }
    let position = pool.position(wallet(), min, max).unwrap();
    (position.tokens_owed0, position.tokens_owed1)
}

#[test]
fn is_initially_set_to_0() {
    assert_eq!(Config::default().protocol_fee_divisor, 0);
    let mut pool = fee_protocol_pool();
    swap_and_get_fees_owed(&mut pool, E18, true, true);
    assert_eq!(pool.protocol_fees(), (0, 0));
}

#[test]
fn can_be_changed_by_the_owner() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 6;
    let outcome = pool.swap_exact0_for1(E18);
    assert_eq!(
        outcome.protocol_fee,
        (outcome.protocol_fee + outcome.lp_fee) / 6
    );
    assert_eq!(pool.protocol_fees().0, outcome.protocol_fee);
}

#[test]
fn position_owner_gets_full_fees_when_protocol_fee_is_off() {
    let mut pool = fee_protocol_pool();
    assert_eq!(
        swap_and_get_fees_owed(&mut pool, E18, true, true),
        (499_999_999_999_999, 0)
    );
}

#[test]
fn swap_fees_accumulate_as_expected_0_for_1() {
    let mut pool = fee_protocol_pool();
    for owed in [
        499_999_999_999_999,
        999_999_999_999_998,
        1_499_999_999_999_997,
    ] {
        assert_eq!(
            swap_and_get_fees_owed(&mut pool, E18, true, true),
            (owed, 0)
        );
    }
    pool.check();
}

#[test]
fn swap_fees_accumulate_as_expected_1_for_0() {
    let mut pool = fee_protocol_pool();
    for owed in [
        499_999_999_999_999,
        999_999_999_999_998,
        1_499_999_999_999_997,
    ] {
        assert_eq!(
            swap_and_get_fees_owed(&mut pool, E18, false, true),
            (0, owed)
        );
    }
    pool.check();
}

#[test]
fn position_owner_gets_partial_fees_when_protocol_fee_is_on() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 6;
    assert_eq!(
        swap_and_get_fees_owed(&mut pool, E18, true, true),
        (416_666_666_666_666, 0)
    );
}

#[test]
fn returns_0_if_no_fees() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 6;
    assert_eq!(pool.protocol_fees(), (0, 0));
}

#[test]
fn can_collect_fees() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 6;
    swap_and_get_fees_owed(&mut pool, E18, true, true);
    assert_eq!(pool.protocol_fees(), (83_333_333_333_333, 0));
    pool.check();
}

#[test]
fn fees_collected_can_differ_between_token0_and_token1() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 8;
    swap_and_get_fees_owed(&mut pool, E18, true, false);
    pool.divisor = 5;
    swap_and_get_fees_owed(&mut pool, E18, false, false);
    assert_eq!(
        pool.protocol_fees(),
        (62_500_000_000_000, 99_999_999_999_999)
    );
    pool.check();
}

#[test]
fn fees_collected_by_lp_after_two_swaps_should_be_double_one_swap() {
    let mut pool = fee_protocol_pool();
    swap_and_get_fees_owed(&mut pool, E18, true, true);
    assert_eq!(
        swap_and_get_fees_owed(&mut pool, E18, true, true),
        (999_999_999_999_998, 0)
    );
}

#[test]
fn fees_collected_after_two_swaps_with_fee_turned_on_in_middle_are_fees_from_last_swap_not_confiscatory(
) {
    let mut pool = fee_protocol_pool();
    swap_and_get_fees_owed(&mut pool, E18, true, false);
    pool.divisor = 6;
    assert_eq!(
        swap_and_get_fees_owed(&mut pool, E18, true, true),
        (916_666_666_666_666, 0)
    );
}

#[test]
fn fees_collected_by_lp_after_two_swaps_with_intermediate_withdrawal() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 6;
    let (min, max) = (min_tick(10), max_tick(10));
    assert_eq!(
        swap_and_get_fees_owed(&mut pool, E18, true, true),
        (416_666_666_666_666, 0)
    );
    pool.collect(wallet(), min, max).unwrap();
    assert_eq!(swap_and_get_fees_owed(&mut pool, E18, true, false), (0, 0));
    assert_eq!(pool.protocol_fees(), (166_666_666_666_666, 0));
    pool.poke(wallet(), min, max).unwrap();
    assert_eq!(
        pool.collect(wallet(), min, max),
        Ok((416_666_666_666_666, 0))
    );
    assert_eq!(pool.protocol_fees(), (166_666_666_666_666, 0));
    pool.check();
}

/// The protocol share of one exact input swap of 1e18 at `divisor`.
fn protocol_share(divisor: u8) -> (u128, u128) {
    let mut pool = fee_protocol_pool();
    pool.divisor = divisor;
    let outcome = pool.swap_exact0_for1(E18);
    (outcome.protocol_fee, outcome.lp_fee)
}

#[test]
fn succeeds_for_fee_of_4() {
    let (protocol, lp) = protocol_share(4);
    assert_eq!(protocol, (protocol + lp) / 4);
}

#[test]
fn succeeds_for_fee_of_10() {
    let (protocol, lp) = protocol_share(10);
    assert_eq!(protocol, (protocol + lp) / 10);
}

#[test]
fn sets_protocol_fee() {
    let (protocol, lp) = protocol_share(7);
    assert_eq!(
        (protocol, protocol + lp),
        (71_428_571_428_571, 500_000_000_000_000)
    );
}

#[test]
fn can_change_protocol_fee() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 7;
    let first = pool.swap_exact0_for1(E18);
    pool.divisor = 5;
    let second = pool.swap_exact1_for0(E18);
    assert_eq!(first.protocol_fee, 71_428_571_428_571);
    assert_eq!(second.protocol_fee, 99_999_999_999_999);
}

#[test]
fn can_turn_off_protocol_fee() {
    let mut pool = fee_protocol_pool();
    pool.divisor = 4;
    pool.swap_exact0_for1(E18);
    pool.divisor = 0;
    let off = pool.swap_exact1_for0(E18);
    assert_eq!(off.protocol_fee, 0);
    assert_eq!(pool.protocol_fees().1, 0);
}

fn spacing_12() -> Engine {
    engine((3_000, 12), encode_price_sqrt(1, 1))
}

#[test]
fn mint_can_only_be_called_for_multiples_of_12() {
    let mut pool = spacing_12();
    let misaligned = |tick| {
        Err(PoolError::InvalidTicks(InvalidTicks::TickMisaligned {
            tick,
            tick_spacing: 12,
        }))
    };
    assert_eq!(pool.mint(wallet(), -6, 0, 1), misaligned(-6));
    assert_eq!(pool.mint(wallet(), 0, 6, 1), misaligned(6));
}

#[test]
fn mint_can_be_called_with_multiples_of_12() {
    let mut pool = spacing_12();
    pool.mint(wallet(), 12, 24, 1).unwrap();
    pool.mint(wallet(), -144, -120, 1).unwrap();
    pool.check();
}

#[test]
fn swapping_across_gaps_works_in_1_for_0_direction() {
    let mut pool = spacing_12();
    let liquidity = E18 / 4;
    pool.mint(wallet(), 120_000, 121_200, liquidity).unwrap();
    pool.swap_exact1_for0(E18);
    assert_eq!(
        pool.burn(wallet(), 120_000, 121_200, liquidity),
        Ok((30_027_458_295_511, 996_999_999_999_999_999))
    );
    assert_eq!(pool.state().tick, 120_196);
    pool.check();
}

#[test]
fn swapping_across_gaps_works_in_0_for_1_direction() {
    let mut pool = spacing_12();
    let liquidity = E18 / 4;
    pool.mint(wallet(), -121_200, -120_000, liquidity).unwrap();
    pool.swap_exact0_for1(E18);
    assert_eq!(
        pool.burn(wallet(), -121_200, -120_000, liquidity),
        Ok((996_999_999_999_999_999, 30_027_458_295_511))
    );
    assert_eq!(pool.state().tick, -120_197);
    pool.check();
}

#[test]
fn tick_transition_cannot_run_twice_if_zero_for_one_swap_ends_at_fractional_price_just_below_tick()
{
    let p0 = U256::from(get_sqrt_price_at_tick(-24081).unwrap()) + U256::ONE;
    let mut pool = engine((3_000, 1), p0);
    assert_eq!(pool.state().liquidity, 0);
    assert_eq!(pool.state().tick, -24081);
    let liquidity = expand(1000);
    pool.mint(wallet(), -24082, -24080, liquidity).unwrap();
    assert_eq!(pool.state().liquidity, liquidity);
    pool.mint(wallet(), -24082, -24081, liquidity).unwrap();
    assert_eq!(pool.state().liquidity, liquidity);
    let step = swapic_dex_core::math::swap_math::compute_swap_step(
        u160(p0),
        u160(p0 - U256::ONE),
        liquidity,
        swapic_dex_core::math::swap_math::AmountRemaining::ExactIn(U256::from(3)),
        3_000,
    )
    .unwrap();
    assert_eq!(U256::from(step.sqrt_price_next_x96), p0 - U256::ONE);
    assert_eq!(
        (step.fee_amount, step.amount_in, step.amount_out),
        (U256::ONE, U256::ONE, U256::ZERO)
    );
    let outcome = pool.swap_exact0_for1(3);
    assert_eq!((outcome.amount_in, outcome.amount_out), (3, 0));
    assert_eq!(pool.state().tick, -24082);
    assert_eq!(pool.state().sqrt_price_x96, p0 - U256::ONE);
    assert_eq!(pool.state().liquidity, liquidity * 2);
    pool.check();
}

/// v3's `flash` paying `fee0` and `fee1` on top of nothing: the fees are spread over the
/// active liquidity, with the fee growth wrapping as in Uniswap.
fn donate(pool: &mut Engine, fee0: u128, fee1: u128) {
    let state = pool.state();
    let q128 = U256::ONE << 128;
    let liquidity = U256::from(state.liquidity);
    let grow = |growth: U256, fee: u128| {
        growth.wrapping_add(mul_div(U256::from(fee), q128, liquidity).unwrap())
    };
    pool.set_fee_growth(
        Some(grow(state.fee_growth_global0_x128, fee0)),
        Some(grow(state.fee_growth_global1_x128, fee1)),
    );
}

fn owed(pool: &Engine, owner: swapic_dex_core::types::Account) -> (u128, u128) {
    let position = pool.position(owner, min_tick(60), max_tick(60)).unwrap();
    (position.tokens_owed0, position.tokens_owed1)
}

#[test]
fn up_to_max_uint_128() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let (min, max) = (min_tick(60), max_tick(60));
    pool.mint(wallet(), min, max, 1).unwrap();
    donate(&mut pool, u128::MAX, u128::MAX);
    let state = pool.state();
    assert_eq!(state.fee_growth_global0_x128, U256::from(u128::MAX) << 128);
    assert_eq!(state.fee_growth_global1_x128, U256::from(u128::MAX) << 128);
    pool.poke(wallet(), min, max).unwrap();
    assert_eq!(owed(&pool, wallet()), (u128::MAX, u128::MAX));
}

#[test]
fn overflow_max_uint_128() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let (min, max) = (min_tick(60), max_tick(60));
    pool.mint(wallet(), min, max, 1).unwrap();
    donate(&mut pool, u128::MAX, u128::MAX);
    donate(&mut pool, 1, 1);
    let state = pool.state();
    assert_eq!(state.fee_growth_global0_x128, U256::ZERO);
    assert_eq!(state.fee_growth_global1_x128, U256::ZERO);
    pool.poke(wallet(), min, max).unwrap();
    assert_eq!(owed(&pool, wallet()), (0, 0));
}

#[test]
fn overflow_max_uint_128_after_poke_burns_fees_owed_to_0() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let (min, max) = (min_tick(60), max_tick(60));
    pool.mint(wallet(), min, max, 1).unwrap();
    donate(&mut pool, u128::MAX, u128::MAX);
    pool.poke(wallet(), min, max).unwrap();
    donate(&mut pool, 1, 1);
    assert_eq!(
        pool.poke(wallet(), min, max),
        Err(PoolError::Position(PositionError::FeesOverflow))
    );
    assert_eq!(owed(&pool, wallet()), (u128::MAX, u128::MAX));
}

#[test]
fn two_positions_at_the_same_snapshot() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let (min, max) = (min_tick(60), max_tick(60));
    pool.mint(wallet(), min, max, 1).unwrap();
    pool.mint(other(), min, max, 1).unwrap();
    donate(&mut pool, u128::MAX, 0);
    donate(&mut pool, u128::MAX, 0);
    assert_eq!(
        pool.state().fee_growth_global0_x128,
        U256::from(u128::MAX) << 128
    );
    donate(&mut pool, 2, 0);
    pool.poke(wallet(), min, max).unwrap();
    pool.poke(other(), min, max).unwrap();
    assert_eq!(owed(&pool, wallet()).0, 0);
    assert_eq!(owed(&pool, other()).0, 0);
}

#[test]
fn two_positions_1_wei_of_fees_apart_overflows_exactly_once() {
    let mut pool = engine(MEDIUM, encode_price_sqrt(1, 1));
    let (min, max) = (min_tick(60), max_tick(60));
    pool.mint(wallet(), min, max, 1).unwrap();
    donate(&mut pool, 1, 0);
    pool.mint(other(), min, max, 1).unwrap();
    donate(&mut pool, u128::MAX, 0);
    donate(&mut pool, u128::MAX, 0);
    assert_eq!(pool.state().fee_growth_global0_x128, U256::ZERO);
    donate(&mut pool, 2, 0);
    pool.poke(wallet(), min, max).unwrap();
    pool.poke(other(), min, max).unwrap();
    assert_eq!(owed(&pool, wallet()).0, 1);
    assert_eq!(owed(&pool, other()).0, 0);
}

/// "swap underpayment tests": a pool at 1:1 with about 1e18 of full range liquidity, and a
/// payer whose DEX balance holds `pay0` of token0 and `pay1` of token1.
fn pay_and_swap(
    zero_for_one: bool,
    exact_in: bool,
    pay0: u128,
    pay1: u128,
) -> Result<u128, SwapFailure> {
    let mut dex = Dex::new(&[MEDIUM], 2);
    let pool = dex
        .create_pool(1, 2, 3_000, encode_price_sqrt(1, 1))
        .unwrap();
    let (token0, token1) = (dex.token(1), dex.token(2));
    dex.deposit(other(), token0, E18);
    dex.deposit(other(), token1, E18);
    dex.open_with(other(), pool, (min_tick(60), max_tick(60)), E18, E18);
    let payer = wallet();
    for (token, amount) in [(token0, pay0), (token1, pay1)] {
        if amount > 0 {
            dex.deposit(payer, token, amount);
        }
    }
    let (token_in, token_out) = if zero_for_one { (1, 2) } else { (2, 1) };
    let request = if exact_in {
        exact_input(token_in, &[(token_out, 3_000)])
    } else {
        exact_output(&[(token_in, 3_000)], token_out)
    };
    let limit = if exact_in { 0 } else { 2_000 };
    let paid_in = dex.token(token_in);
    let before = dex.balance(payer, paid_in);
    let result = dex.swap(&request, balance_swap(payer, 1_000, limit));
    dex.check();
    result.map(|swapped| {
        assert_eq!(dex.balance(payer, paid_in), before - swapped.amount_in);
        swapped.amount_in
    })
}

fn underpaid(result: Result<u128, SwapFailure>) -> bool {
    matches!(result, Err(SwapFailure::InsufficientDexBalance { .. }))
}

#[test]
fn underpay_zero_for_one_and_exact_in() {
    assert!(underpaid(pay_and_swap(true, true, 1, 0)));
}

#[test]
fn pay_in_the_wrong_token_zero_for_one_and_exact_in() {
    assert!(underpaid(pay_and_swap(true, true, 0, 2_000)));
}

#[test]
fn overpay_zero_for_one_and_exact_in() {
    assert_eq!(pay_and_swap(true, true, 2_000, 0), Ok(1_000));
}

#[test]
fn underpay_zero_for_one_and_exact_out() {
    assert!(underpaid(pay_and_swap(true, false, 1, 0)));
}

#[test]
fn pay_in_the_wrong_token_zero_for_one_and_exact_out() {
    assert!(underpaid(pay_and_swap(true, false, 0, 2_000)));
}

#[test]
fn overpay_zero_for_one_and_exact_out() {
    assert!(pay_and_swap(true, false, 2_000, 0).unwrap() > 1_000);
}

#[test]
fn underpay_one_for_zero_and_exact_in() {
    assert!(underpaid(pay_and_swap(false, true, 0, 1)));
}

#[test]
fn pay_in_the_wrong_token_one_for_zero_and_exact_in() {
    assert!(underpaid(pay_and_swap(false, true, 2_000, 0)));
}

#[test]
fn overpay_one_for_zero_and_exact_in() {
    assert_eq!(pay_and_swap(false, true, 0, 2_000), Ok(1_000));
}

#[test]
fn underpay_one_for_zero_and_exact_out() {
    assert!(underpaid(pay_and_swap(false, false, 0, 1)));
}

#[test]
fn pay_in_the_wrong_token_one_for_zero_and_exact_out() {
    assert!(underpaid(pay_and_swap(false, false, 2_000, 0)));
}

#[test]
fn overpay_one_for_zero_and_exact_out() {
    assert!(pay_and_swap(false, false, 0, 2_000).unwrap() > 1_000);
}

/// v3 refuses a zero amount with `AS`, v4's manager with `SwapAmountCannotBeZero`; nothing
/// changes, in either direction or mode.
#[test]
fn a_zero_amount_swap_is_refused() {
    let mut pool = at_zero_tick(MEDIUM);
    let before = pool.store.clone();
    for zero_for_one in [true, false] {
        for amount in [SwapAmount::ExactIn(0), SwapAmount::ExactOut(0)] {
            assert_eq!(
                pool.swap(zero_for_one, amount, None),
                Err(PoolError::SwapAmountCannotBeZero)
            );
        }
    }
    assert!(pool.store == before);
}
