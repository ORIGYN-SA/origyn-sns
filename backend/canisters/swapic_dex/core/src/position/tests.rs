//! Port of Uniswap v4-core `Position.t.sol` `test_fuzz_update`, plus our own cases.
//!
//! Difference from v4: v4 returns fees owed as `uint256` and never refuses them; positions
//! here keep fees in `u128` `tokens_owed` and refuse an update whose fees would not fit.

use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::store::testing::account;
use crate::types::PoolId;

fn position(liquidity: u128, last: FeeGrowth) -> PositionState {
    PositionState {
        owner: account(0),
        pool: PoolId(0),
        tick_lower: -60,
        tick_upper: 60,
        liquidity,
        fee_growth_inside0_last_x128: last.token0,
        fee_growth_inside1_last_x128: last.token1,
        tokens_owed0: 0,
        tokens_owed1: 0,
    }
}

fn growth(token0: U256, token1: U256) -> FeeGrowth {
    FeeGrowth { token0, token1 }
}

fn q128(times: u64) -> U256 {
    Q128 * U256::from(times)
}

#[test]
fn zero_change_on_an_empty_position_is_refused() {
    let empty = position(0, FeeGrowth::default());
    assert_eq!(
        update(&empty, 0, FeeGrowth::default()),
        Err(PositionError::EmptyPosition)
    );
    // A zero change with liquidity only collects fees.
    let held = position(2, FeeGrowth::default());
    let (after, earned) = update(&held, 0, growth(q128(3), q128(5))).unwrap();
    assert_eq!(after.liquidity, 2);
    assert_eq!((earned.token0, earned.token1), (6, 10));
    assert_eq!((after.tokens_owed0, after.tokens_owed1), (6, 10));
}

#[test]
fn fees_use_the_liquidity_before_the_change() {
    let held = position(4, FeeGrowth::default());
    let (after, earned) = update(&held, 100, growth(q128(1), q128(2))).unwrap();
    assert_eq!(after.liquidity, 104);
    assert_eq!((earned.token0, earned.token1), (4, 8));
    assert_eq!(checkpoints(&after), growth(q128(1), q128(2)));
    let (after, earned) = update(&after, -104, growth(q128(2), q128(2))).unwrap();
    assert_eq!(after.liquidity, 0);
    assert_eq!((earned.token0, earned.token1), (104, 0));
    assert_eq!((after.tokens_owed0, after.tokens_owed1), (108, 8));
}

#[test]
fn fees_round_down() {
    let held = position(3, FeeGrowth::default());
    // 3 * (2^128 / 2) / 2^128 = 1.5, paid as 1.
    let (_, earned) = update(&held, 0, growth(Q128 / U256::from(2), U256::ZERO)).unwrap();
    assert_eq!(earned.token0, 1);
}

#[test]
fn fees_are_right_across_the_wrap_of_fee_growth() {
    let near_wrap = U256::MAX - U256::from(10);
    let held = position(1 << 64, growth(near_wrap, near_wrap));
    let grown = near_wrap.wrapping_add(q128(7));
    let (_, earned) = update(&held, 0, growth(grown, near_wrap)).unwrap();
    assert_eq!((earned.token0, earned.token1), (7 << 64, 0));
}

#[test]
fn owed_fees_past_u128_are_refused() {
    // Earned in one update: the whole u128 range of liquidity times 2^128 growth.
    let held = position(u128::MAX, FeeGrowth::default());
    assert_eq!(
        update(&held, 0, growth(q128(2), U256::ZERO)),
        Err(PositionError::FeesOverflow)
    );
    // Earned fees that fit, on top of owed fees that already fill u128.
    let full = PositionState {
        tokens_owed1: u128::MAX,
        ..position(1, FeeGrowth::default())
    };
    assert_eq!(
        update(&full, 0, growth(U256::ZERO, Q128)),
        Err(PositionError::FeesOverflow)
    );
    assert!(update(&full, 0, growth(Q128, U256::ZERO)).is_ok());
}

#[test]
fn liquidity_past_u128_or_below_zero_is_refused() {
    let held = position(u128::MAX, FeeGrowth::default());
    assert_eq!(
        update(&held, 1, FeeGrowth::default()),
        Err(PositionError::Liquidity(MathError::LiquidityOverflow))
    );
    let small = position(1, FeeGrowth::default());
    assert_eq!(
        update(&small, -2, FeeGrowth::default()),
        Err(PositionError::Liquidity(MathError::LiquidityUnderflow))
    );
}

#[test]
fn take_owed_pays_everything_once() {
    let owed = PositionState {
        tokens_owed0: 5,
        tokens_owed1: 7,
        ..position(9, FeeGrowth::default())
    };
    let (taken, amount0, amount1) = take_owed(&owed);
    assert_eq!((amount0, amount1), (5, 7));
    assert_eq!((taken.tokens_owed0, taken.tokens_owed1), (0, 0));
    assert_eq!(taken.liquidity, 9);
    assert_eq!(take_owed(&taken).1, 0);
}

fn any_u256() -> impl Strategy<Value = U256> {
    any::<[u64; 4]>().prop_map(U256::from_limbs)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn test_fuzz_update(
        liquidity_delta in any::<i128>(),
        liquidity in any::<u128>(),
        last0 in any_u256(),
        last1 in any_u256(),
        new0 in any_u256(),
        new1 in any_u256(),
    ) {
        let held = position(liquidity, growth(last0, last1));
        let result = update(&held, liquidity_delta, growth(new0, new1));
        if liquidity == 0 && liquidity_delta == 0 {
            prop_assert_eq!(result, Err(PositionError::EmptyPosition));
            return Ok(());
        }
        let Some(expected) = liquidity.checked_add_signed(liquidity_delta) else {
            prop_assert!(matches!(result, Err(PositionError::Liquidity(_))));
            return Ok(());
        };
        let fees = |new: U256, last: U256| {
            let wide = mul_div(new.wrapping_sub(last), U256::from(liquidity), Q128).unwrap();
            u128::try_from(wide).ok()
        };
        match (fees(new0, last0), fees(new1, last1)) {
            (Some(fees0), Some(fees1)) => {
                let (after, earned) = result.unwrap();
                prop_assert_eq!(after.liquidity, expected);
                prop_assert_eq!(checkpoints(&after), growth(new0, new1));
                prop_assert_eq!((earned.token0, earned.token1), (fees0, fees1));
                prop_assert_eq!((after.tokens_owed0, after.tokens_owed1), (fees0, fees1));
            }
            _ => prop_assert_eq!(result, Err(PositionError::FeesOverflow)),
        }
    }
}
