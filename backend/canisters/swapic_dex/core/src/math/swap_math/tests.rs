//! Ports of v4 `SwapMath.t.sol`, v3 `SwapMath.spec.ts` and `SwapMathEchidnaTest.sol`, plus our
//! own checks. The gas tests run the calls they measure and check v4's results, from the
//! oracle; gas itself does not apply.
//!
//! v3 values that differ under v4, checked here with v4's results instead:
//! - "entire input amount taken as fee": v3 gives `amountIn = 0, feeAmount = 10`. v4 keeps the
//!   input left after the fee as `amountIn` when an exact input step runs out before its
//!   target, so it gives `amountIn = 9, feeAmount = 1`, as v4's own
//!   `test_computeSwapStep_notEntireInputAmountTakenAsFee` checks.
//! - v3 marks exact input with a positive amount and exact output with a negative one; v4 the
//!   reverse. Here the side is explicit (`AmountRemaining`), so the v3 tests and the Echidna
//!   invariants use it directly.

use alloy_primitives::{U160, U256};
use proptest::prelude::*;

use super::*;
use crate::math::sqrt_price_math::{
    get_next_sqrt_price_from_input, get_next_sqrt_price_from_output,
};
use crate::math::tests::{
    any_u128, any_u160, any_u256, config, e18, encode, pool_sqrt_price, u160, u256,
};

fn e18_u128(n: u64) -> u128 {
    u128::try_from(e18(n)).unwrap()
}

fn step(price: U160, target: U160, liquidity: u128, amount: AmountRemaining, fee: u32) -> SwapStep {
    compute_swap_step(price, target, liquidity, amount, fee).unwrap()
}

/// The amount in a step's own terms: what the step was asked to spend or receive.
fn magnitude(amount: AmountRemaining) -> U256 {
    match amount {
        AmountRemaining::ExactIn(value) | AmountRemaining::ExactOut(value) => value,
    }
}

/// Any amount, either side.
fn any_amount() -> impl Strategy<Value = AmountRemaining> {
    (any_u256(), any::<bool>()).prop_map(|(value, exact_in)| {
        if exact_in {
            AmountRemaining::ExactIn(value)
        } else {
            AmountRemaining::ExactOut(value)
        }
    })
}

#[test]
fn test_compute_swap_step_exact_amount_in_one_for_zero_that_gets_capped_at_price_target_in() {
    let price_target = encode(101, 100);
    let price = encode(1, 1);
    let liquidity = e18_u128(2);
    let amount = e18(1);
    let result = step(
        price,
        price_target,
        liquidity,
        AmountRemaining::ExactIn(amount),
        600,
    );
    assert_eq!(result.amount_in, u256("9975124224178055"));
    assert_eq!(result.amount_out, u256("9925619580021728"));
    assert_eq!(result.fee_amount, u256("5988667735148"));
    assert!(result.amount_in + result.fee_amount < amount);
    let price_after_whole_input =
        get_next_sqrt_price_from_input(price, liquidity, amount, false).unwrap();
    assert_eq!(result.sqrt_price_next_x96, price_target);
    assert!(result.sqrt_price_next_x96 < price_after_whole_input);
}

#[test]
fn test_compute_swap_step_exact_amount_out_one_for_zero_that_gets_capped_at_price_target_in() {
    let price_target = encode(101, 100);
    let price = encode(1, 1);
    let liquidity = e18_u128(2);
    let amount = e18(1);
    let result = step(
        price,
        price_target,
        liquidity,
        AmountRemaining::ExactOut(amount),
        600,
    );
    assert_eq!(result.amount_in, u256("9975124224178055"));
    assert_eq!(result.amount_out, u256("9925619580021728"));
    assert_eq!(result.fee_amount, u256("5988667735148"));
    assert!(result.amount_out < amount);
    let price_after_whole_output =
        get_next_sqrt_price_from_output(price, liquidity, amount, false).unwrap();
    assert_eq!(result.sqrt_price_next_x96, price_target);
    assert!(result.sqrt_price_next_x96 < price_after_whole_output);
}

#[test]
fn test_compute_swap_step_exact_amount_in_one_for_zero_that_is_fully_spent_in() {
    let price_target = encode(1000, 100);
    let price = encode(1, 1);
    let liquidity = e18_u128(2);
    let amount = e18(1);
    let result = step(
        price,
        price_target,
        liquidity,
        AmountRemaining::ExactIn(amount),
        600,
    );
    assert_eq!(result.amount_in, u256("999400000000000000"));
    assert_eq!(result.amount_out, u256("666399946655997866"));
    assert_eq!(result.fee_amount, u256("600000000000000"));
    assert_eq!(result.amount_in + result.fee_amount, amount);
    let price_after_input_less_fee =
        get_next_sqrt_price_from_input(price, liquidity, amount - result.fee_amount, false)
            .unwrap();
    assert!(result.sqrt_price_next_x96 < price_target);
    assert_eq!(result.sqrt_price_next_x96, price_after_input_less_fee);
}

#[test]
fn test_compute_swap_step_exact_amount_out_one_for_zero_that_is_fully_received_in() {
    let price_target = encode(10000, 100);
    let price = encode(1, 1);
    let liquidity = e18_u128(2);
    let amount = e18(1);
    let result = step(
        price,
        price_target,
        liquidity,
        AmountRemaining::ExactOut(amount),
        600,
    );
    assert_eq!(result.amount_in, u256("2000000000000000000"));
    assert_eq!(result.fee_amount, u256("1200720432259356"));
    assert_eq!(result.amount_out, amount);
    let price_after_whole_output =
        get_next_sqrt_price_from_output(price, liquidity, amount, false).unwrap();
    assert!(result.sqrt_price_next_x96 < price_target);
    assert_eq!(result.sqrt_price_next_x96, price_after_whole_output);
}

#[test]
fn test_compute_swap_step_amount_out_is_capped_at_the_desired_amount_out() {
    let result = step(
        u160("417332158212080721273783715441582"),
        u160("1452870262520218020823638996"),
        159344665391607089467575320103,
        AmountRemaining::ExactOut(U256::ONE),
        1,
    );
    assert_eq!(result.amount_in, U256::ONE);
    assert_eq!(result.fee_amount, U256::ONE);
    assert_eq!(result.amount_out, U256::ONE);
    assert_eq!(
        result.sqrt_price_next_x96,
        u160("417332158212080721273783715441581")
    );
}

#[test]
fn test_compute_swap_step_target_price_of1_uses_partial_input_amount() {
    let amount = u256("3915081100057732413702495386755767");
    let result = step(
        U160::from(2),
        U160::ONE,
        1,
        AmountRemaining::ExactIn(amount),
        1,
    );
    assert_eq!(result.amount_in, u256("39614081257132168796771975168"));
    assert_eq!(result.fee_amount, u256("39614120871253040049813"));
    assert!(result.amount_in + result.fee_amount <= amount);
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, U160::ONE);
}

#[test]
fn test_compute_swap_step_not_entire_input_amount_taken_as_fee() {
    let result = step(
        U160::from(2413),
        u160("79887613182836312"),
        1985041575832132834610021537970,
        AmountRemaining::ExactIn(U256::from(10)),
        1872,
    );
    assert_eq!(result.amount_in, U256::from(9));
    assert_eq!(result.fee_amount, U256::ONE);
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, U160::from(2413));
}

#[test]
fn test_compute_swap_step_zero_for_one_handles_intermediate_insufficient_liquidity_in_exact_output_case(
) {
    let sqrt_p = u160("20282409603651670423947251286016");
    let sqrt_p_target = sqrt_p * U160::from(11) / U160::from(10);
    let result = step(
        sqrt_p,
        sqrt_p_target,
        1024,
        AmountRemaining::ExactOut(U256::from(4)),
        3000,
    );
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, sqrt_p_target);
    assert_eq!(result.amount_in, U256::from(26215));
    assert_eq!(result.fee_amount, U256::from(79));
}

#[test]
fn test_compute_swap_step_one_for_zero_handles_intermediate_insufficient_liquidity_in_exact_output_case(
) {
    let sqrt_p = u160("20282409603651670423947251286016");
    let sqrt_p_target = sqrt_p * U160::from(9) / U160::from(10);
    let result = step(
        sqrt_p,
        sqrt_p_target,
        1024,
        AmountRemaining::ExactOut(U256::from(263000)),
        3000,
    );
    assert_eq!(result.amount_out, U256::from(26214));
    assert_eq!(result.sqrt_price_next_x96, sqrt_p_target);
    assert_eq!(result.amount_in, U256::ONE);
    assert_eq!(result.fee_amount, U256::ONE);
}

// v3 SwapMath.spec.ts. Its exact input amounts are positive, its exact output amounts negative.

#[test]
fn v3_compute_swap_step_exact_amount_in_that_gets_capped_at_price_target_in_one_for_zero() {
    let (price, target, liquidity) = (encode(1, 1), encode(101, 100), e18_u128(2));
    let result = step(
        price,
        target,
        liquidity,
        AmountRemaining::ExactIn(e18(1)),
        600,
    );
    assert_eq!(result.amount_in, u256("9975124224178055"));
    assert_eq!(result.fee_amount, u256("5988667735148"));
    assert_eq!(result.amount_out, u256("9925619580021728"));
    assert!(
        result.amount_in + result.fee_amount < e18(1),
        "entire amount is not used"
    );
    let after_whole_input =
        get_next_sqrt_price_from_input(price, liquidity, e18(1), false).unwrap();
    assert_eq!(
        result.sqrt_price_next_x96, target,
        "price is capped at price target"
    );
    assert!(result.sqrt_price_next_x96 < after_whole_input);
}

#[test]
fn v3_compute_swap_step_exact_amount_out_that_gets_capped_at_price_target_in_one_for_zero() {
    let (price, target, liquidity) = (encode(1, 1), encode(101, 100), e18_u128(2));
    let result = step(
        price,
        target,
        liquidity,
        AmountRemaining::ExactOut(e18(1)),
        600,
    );
    assert_eq!(result.amount_in, u256("9975124224178055"));
    assert_eq!(result.fee_amount, u256("5988667735148"));
    assert_eq!(result.amount_out, u256("9925619580021728"));
    assert!(
        result.amount_out < e18(1),
        "entire amount out is not returned"
    );
    let after_whole_output =
        get_next_sqrt_price_from_output(price, liquidity, e18(1), false).unwrap();
    assert_eq!(
        result.sqrt_price_next_x96, target,
        "price is capped at price target"
    );
    assert!(result.sqrt_price_next_x96 < after_whole_output);
}

#[test]
fn v3_compute_swap_step_exact_amount_in_that_is_fully_spent_in_one_for_zero() {
    let (price, target, liquidity) = (encode(1, 1), encode(1000, 100), e18_u128(2));
    let result = step(
        price,
        target,
        liquidity,
        AmountRemaining::ExactIn(e18(1)),
        600,
    );
    assert_eq!(result.amount_in, u256("999400000000000000"));
    assert_eq!(result.fee_amount, u256("600000000000000"));
    assert_eq!(result.amount_out, u256("666399946655997866"));
    assert_eq!(
        result.amount_in + result.fee_amount,
        e18(1),
        "entire amount is used"
    );
    let after_input_less_fee =
        get_next_sqrt_price_from_input(price, liquidity, e18(1) - result.fee_amount, false)
            .unwrap();
    assert!(
        result.sqrt_price_next_x96 < target,
        "price does not reach price target"
    );
    assert_eq!(result.sqrt_price_next_x96, after_input_less_fee);
}

#[test]
fn v3_compute_swap_step_exact_amount_out_that_is_fully_received_in_one_for_zero() {
    let (price, target, liquidity) = (encode(1, 1), encode(10000, 100), e18_u128(2));
    let result = step(
        price,
        target,
        liquidity,
        AmountRemaining::ExactOut(e18(1)),
        600,
    );
    assert_eq!(result.amount_in, u256("2000000000000000000"));
    assert_eq!(result.fee_amount, u256("1200720432259356"));
    assert_eq!(result.amount_out, e18(1));
    let after_whole_output =
        get_next_sqrt_price_from_output(price, liquidity, e18(1), false).unwrap();
    assert!(
        result.sqrt_price_next_x96 < target,
        "price does not reach price target"
    );
    assert_eq!(result.sqrt_price_next_x96, after_whole_output);
}

#[test]
fn v3_compute_swap_step_amount_out_is_capped_at_the_desired_amount_out() {
    let result = step(
        u160("417332158212080721273783715441582"),
        u160("1452870262520218020823638996"),
        159344665391607089467575320103,
        AmountRemaining::ExactOut(U256::ONE),
        1,
    );
    assert_eq!(result.amount_in, U256::ONE);
    assert_eq!(result.fee_amount, U256::ONE);
    assert_eq!(result.amount_out, U256::ONE);
    assert_eq!(
        result.sqrt_price_next_x96,
        u160("417332158212080721273783715441581")
    );
}

#[test]
fn v3_compute_swap_step_target_price_of_1_uses_partial_input_amount() {
    let amount = u256("3915081100057732413702495386755767");
    let result = step(
        U160::from(2),
        U160::ONE,
        1,
        AmountRemaining::ExactIn(amount),
        1,
    );
    assert_eq!(result.amount_in, u256("39614081257132168796771975168"));
    assert_eq!(result.fee_amount, u256("39614120871253040049813"));
    assert!(result.amount_in + result.fee_amount <= amount);
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, U160::ONE);
}

/// Listed at the top of the file: v3 expects `amountIn = 0, feeAmount = 10`; v4 and this port
/// give `9` and `1`.
#[test]
fn v3_compute_swap_step_entire_input_amount_taken_as_fee() {
    let result = step(
        U160::from(2413),
        u160("79887613182836312"),
        1985041575832132834610021537970,
        AmountRemaining::ExactIn(U256::from(10)),
        1872,
    );
    assert_eq!(result.amount_in, U256::from(9));
    assert_eq!(result.fee_amount, U256::ONE);
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, U160::from(2413));
}

#[test]
fn v3_compute_swap_step_handles_intermediate_insufficient_liquidity_in_zero_for_one_exact_output_case(
) {
    let sqrt_p = u160("20282409603651670423947251286016");
    let target = sqrt_p * U160::from(11) / U160::from(10);
    let result = step(
        sqrt_p,
        target,
        1024,
        AmountRemaining::ExactOut(U256::from(4)),
        3000,
    );
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, target);
    assert_eq!(result.amount_in, U256::from(26215));
    assert_eq!(result.fee_amount, U256::from(79));
}

#[test]
fn v3_compute_swap_step_handles_intermediate_insufficient_liquidity_in_one_for_zero_exact_output_case(
) {
    let sqrt_p = u160("20282409603651670423947251286016");
    let target = sqrt_p * U160::from(9) / U160::from(10);
    let result = step(
        sqrt_p,
        target,
        1024,
        AmountRemaining::ExactOut(U256::from(263000)),
        3000,
    );
    assert_eq!(result.amount_out, U256::from(26214));
    assert_eq!(result.sqrt_price_next_x96, target);
    assert_eq!(result.amount_in, U256::ONE);
    assert_eq!(result.fee_amount, U256::ONE);
}

// Our own edge cases.

#[test]
fn fees_above_the_max_are_refused() {
    for amount in [
        AmountRemaining::ExactIn(U256::ONE),
        AmountRemaining::ExactOut(U256::ONE),
    ] {
        assert_eq!(
            compute_swap_step(encode(1, 1), encode(2, 1), 1, amount, MAX_SWAP_FEE + 1),
            Err(MathError::FeeTooLarge(MAX_SWAP_FEE + 1))
        );
        assert_eq!(
            compute_swap_step(encode(1, 1), encode(2, 1), 1, amount, u32::MAX),
            Err(MathError::FeeTooLarge(u32::MAX))
        );
    }
}

#[test]
fn a_full_fee_takes_all_input_and_cannot_buy_output() {
    let (price, target, liquidity) = (encode(1, 1), encode(2, 1), e18_u128(1));
    let result = step(
        price,
        target,
        liquidity,
        AmountRemaining::ExactIn(e18(1)),
        MAX_SWAP_FEE,
    );
    assert_eq!(result.amount_in, U256::ZERO);
    assert_eq!(result.fee_amount, e18(1));
    assert_eq!(result.amount_out, U256::ZERO);
    assert_eq!(result.sqrt_price_next_x96, price);
    // The target is the current price: nothing to buy, no fee.
    let result = step(
        price,
        price,
        liquidity,
        AmountRemaining::ExactIn(e18(1)),
        MAX_SWAP_FEE,
    );
    assert_eq!(
        result,
        SwapStep {
            sqrt_price_next_x96: price,
            amount_in: U256::ZERO,
            amount_out: U256::ZERO,
            fee_amount: U256::ZERO,
        }
    );
    assert_eq!(
        compute_swap_step(
            price,
            target,
            liquidity,
            AmountRemaining::ExactOut(e18(1)),
            MAX_SWAP_FEE
        ),
        Err(MathError::MulDivByZero)
    );
}

#[test]
fn without_liquidity_the_price_moves_to_the_target_for_free() {
    for amount in [
        AmountRemaining::ExactIn(e18(1)),
        AmountRemaining::ExactOut(e18(1)),
    ] {
        for (price, target) in [(encode(1, 1), encode(2, 1)), (encode(2, 1), encode(1, 1))] {
            let result = step(price, target, 0, amount, 3000);
            assert_eq!(
                result,
                SwapStep {
                    sqrt_price_next_x96: target,
                    amount_in: U256::ZERO,
                    amount_out: U256::ZERO,
                    fee_amount: U256::ZERO,
                }
            );
        }
    }
}

#[test]
fn zero_amounts() {
    let (price, target, liquidity) = (encode(1, 1), encode(2, 1), e18_u128(1));
    let none = SwapStep {
        sqrt_price_next_x96: price,
        amount_in: U256::ZERO,
        amount_out: U256::ZERO,
        fee_amount: U256::ZERO,
    };
    assert_eq!(
        step(
            price,
            target,
            liquidity,
            AmountRemaining::ExactIn(U256::ZERO),
            3000
        ),
        none
    );
    assert_eq!(
        step(
            price,
            target,
            liquidity,
            AmountRemaining::ExactOut(U256::ZERO),
            3000
        ),
        none
    );
}

#[test]
fn zero_prices_error_like_v4() {
    let liquidity = e18_u128(1);
    // Zero for one toward a zero target.
    assert_eq!(
        compute_swap_step(
            encode(1, 1),
            U160::ZERO,
            liquidity,
            AmountRemaining::ExactIn(e18(1)),
            0
        ),
        Err(MathError::InvalidPrice)
    );
    // One for zero from a zero price runs out before the target.
    assert_eq!(
        compute_swap_step(
            U160::ZERO,
            encode(1, 1),
            liquidity,
            AmountRemaining::ExactIn(U256::ONE),
            0
        ),
        Err(MathError::InvalidPriceOrLiquidity)
    );
    // One for zero from a zero price that reaches the target pays token0 from a zero price.
    assert_eq!(
        compute_swap_step(
            U160::ZERO,
            U160::ONE,
            1,
            AmountRemaining::ExactIn(e18(1)),
            0
        ),
        Err(MathError::InvalidPrice)
    );
    assert_eq!(
        compute_swap_step(
            U160::ZERO,
            U160::ONE,
            1,
            AmountRemaining::ExactOut(e18(1)),
            0
        ),
        Err(MathError::InvalidPrice)
    );
}

/// Toward a zero target, all token1 down to price zero is `liquidity * price / 2^96`. Asking
/// for a little less leaves too little room for the next price, which needs the rounded up
/// price drop to stay below the current price: v4 runs out of liquidity there.
#[test]
fn exact_output_toward_a_zero_target_can_run_out_of_liquidity() {
    let price = encode(1, 1);
    let all_out = U256::from(u128::MAX);
    for short_by in [1u8, 2] {
        let amount = AmountRemaining::ExactOut(all_out - U256::from(short_by));
        assert_eq!(
            compute_swap_step(price, U160::ZERO, u128::MAX, amount, 3000),
            Err(MathError::NotEnoughLiquidity)
        );
    }
    // Half of it is an ordinary step: the price halves.
    let half = step(
        price,
        U160::ZERO,
        u128::MAX,
        AmountRemaining::ExactOut(all_out >> 1),
        3000,
    );
    assert_eq!(half.sqrt_price_next_x96, price >> 1);
    assert_eq!(half.amount_out, all_out >> 1);
}

#[test]
fn exact_input_above_int256() {
    // v4 cannot express more than 2^255 of input; the step still works.
    let result = step(
        encode(1, 1),
        encode(2, 1),
        e18_u128(1),
        AmountRemaining::ExactIn(U256::MAX),
        3000,
    );
    assert_eq!(result.sqrt_price_next_x96, encode(2, 1));
}

#[test]
fn price_target_picks_the_nearer_price() {
    let (low, high) = (encode(1, 2), encode(2, 1));
    assert_eq!(get_sqrt_price_target(true, low, high), high);
    assert_eq!(get_sqrt_price_target(true, high, low), high);
    assert_eq!(get_sqrt_price_target(false, low, high), low);
    assert_eq!(get_sqrt_price_target(false, high, low), low);
    assert_eq!(get_sqrt_price_target(true, low, low), low);
    assert_eq!(get_sqrt_price_target(false, high, high), high);
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_fuzz_get_sqrt_price_target(
        zero_for_one in any::<bool>(),
        next in any_u160(),
        limit in any_u160(),
    ) {
        let limit_first = if zero_for_one { next < limit } else { next > limit };
        let expected = if limit_first { limit } else { next };
        prop_assert_eq!(get_sqrt_price_target(zero_for_one, next, limit), expected);
    }

    /// v4 `test_fuzz_computeSwapStep`: exact output fees stay below 100%.
    #[test]
    fn test_fuzz_compute_swap_step(
        sqrt_price_raw in any_u160(),
        sqrt_price_target_raw in any_u160(),
        liquidity in any_u128(),
        amount_remaining in any_amount(),
        fee_pips in 0..=MAX_SWAP_FEE,
    ) {
        let sqrt_price_raw = sqrt_price_raw.max(U160::ONE);
        let sqrt_price_target_raw = sqrt_price_target_raw.max(U160::ONE);
        let fee_pips = match amount_remaining {
            AmountRemaining::ExactOut(_) => fee_pips.min(MAX_SWAP_FEE - 1),
            AmountRemaining::ExactIn(_) => fee_pips,
        };
        let result = step(sqrt_price_raw, sqrt_price_target_raw, liquidity, amount_remaining, fee_pips);
        check_step_invariants(sqrt_price_raw, sqrt_price_target_raw, amount_remaining, &result)?;
    }

    /// Echidna `checkComputeSwapStepInvariants`: fees strictly between 0 and 100%.
    #[test]
    fn echidna_check_compute_swap_step_invariants(
        sqrt_price_raw in any_u160(),
        sqrt_price_target_raw in any_u160(),
        liquidity in any_u128(),
        amount_remaining in any_amount(),
        fee_pips in 1..MAX_SWAP_FEE,
    ) {
        let sqrt_price_raw = sqrt_price_raw.max(U160::ONE);
        let sqrt_price_target_raw = sqrt_price_target_raw.max(U160::ONE);
        let result = step(sqrt_price_raw, sqrt_price_target_raw, liquidity, amount_remaining, fee_pips);
        check_step_invariants(sqrt_price_raw, sqrt_price_target_raw, amount_remaining, &result)?;
    }

    /// Pool prices never error, whatever the liquidity, amount and fee below 100%.
    #[test]
    fn pool_prices_never_error(
        price in pool_sqrt_price(),
        target in pool_sqrt_price(),
        liquidity in any_u128(),
        amount_remaining in any_amount(),
        fee_pips in 0..MAX_SWAP_FEE,
    ) {
        let result = compute_swap_step(price, target, liquidity, amount_remaining, fee_pips);
        prop_assert!(result.is_ok(), "{:?}", result);
    }

    /// Never panics over the whole input space.
    #[test]
    fn never_panics(
        price in any_u160(),
        target in any_u160(),
        liquidity in any_u128(),
        amount_remaining in any_amount(),
        fee_pips in prop_oneof![0..=MAX_SWAP_FEE, any::<u32>()],
    ) {
        let _ = compute_swap_step(price, target, liquidity, amount_remaining, fee_pips);
    }

    /// The input pays for the output: the curve never gives more than the price move is worth.
    #[test]
    fn input_covers_the_output_at_both_prices(
        price in pool_sqrt_price(),
        target in pool_sqrt_price(),
        liquidity in any_u128(),
        amount_remaining in any_amount(),
        fee_pips in 0..MAX_SWAP_FEE,
    ) {
        let result = step(price, target, liquidity, amount_remaining, fee_pips);
        let next = result.sqrt_price_next_x96;
        let zero_for_one = price >= target;
        let (needed_in, max_out) = if zero_for_one {
            (
                crate::math::sqrt_price_math::get_amount0_delta(next, price, liquidity, true).unwrap(),
                crate::math::sqrt_price_math::get_amount1_delta(next, price, liquidity, false).unwrap(),
            )
        } else {
            (
                crate::math::sqrt_price_math::get_amount1_delta(price, next, liquidity, true).unwrap(),
                crate::math::sqrt_price_math::get_amount0_delta(price, next, liquidity, false).unwrap(),
            )
        };
        prop_assert!(result.amount_in >= needed_in);
        prop_assert!(result.amount_out <= max_out);
    }
}

/// The invariants shared by the v4 fuzz test and the Echidna property.
fn check_step_invariants(
    price: U160,
    target: U160,
    amount_remaining: AmountRemaining,
    result: &SwapStep,
) -> Result<(), TestCaseError> {
    prop_assert!(result.amount_in <= U256::MAX - result.fee_amount);
    match amount_remaining {
        AmountRemaining::ExactOut(amount) => prop_assert!(result.amount_out <= amount),
        AmountRemaining::ExactIn(amount) => {
            prop_assert!(result.amount_in + result.fee_amount <= amount)
        }
    }
    if price == target {
        prop_assert_eq!(result.amount_in, U256::ZERO);
        prop_assert_eq!(result.amount_out, U256::ZERO);
        prop_assert_eq!(result.fee_amount, U256::ZERO);
        prop_assert_eq!(result.sqrt_price_next_x96, target);
    }
    // Not reaching the target means the whole amount was used.
    if result.sqrt_price_next_x96 != target {
        match amount_remaining {
            AmountRemaining::ExactOut(_) => {
                prop_assert_eq!(result.amount_out, magnitude(amount_remaining))
            }
            AmountRemaining::ExactIn(_) => prop_assert_eq!(
                result.amount_in + result.fee_amount,
                magnitude(amount_remaining)
            ),
        }
    }
    // The next price lies between the price and the target.
    if target <= price {
        prop_assert!(result.sqrt_price_next_x96 <= price);
        prop_assert!(result.sqrt_price_next_x96 >= target);
    } else {
        prop_assert!(result.sqrt_price_next_x96 >= price);
        prop_assert!(result.sqrt_price_next_x96 <= target);
    }
    Ok(())
}

// Gas tests: v4's eight cases, which v3's eight cases and their snapshot entries repeat. v3
// marks exact input with a positive amount, the opposite of v4; its two "exact out partial"
// cases pass a positive 1000, so they run the "exact in partial" calls.

/// One step from price 1 with 2 ether of liquidity and a 0.06% fee, as every gas test runs.
fn gas_step(target: U160, amount: AmountRemaining) -> Result<SwapStep, MathError> {
    compute_swap_step(encode(1, 1), target, e18_u128(2), amount, 600)
}

fn gas_result(price: &str, amount_in: &str, amount_out: &str, fee_amount: &str) -> SwapStep {
    SwapStep {
        sqrt_price_next_x96: u160(price),
        amount_in: u256(amount_in),
        amount_out: u256(amount_out),
        fee_amount: u256(fee_amount),
    }
}

#[test]
fn test_compute_swap_step_swap_one_for_zero_exact_in_capped() {
    assert_eq!(
        gas_step(encode(101, 100), AmountRemaining::ExactIn(e18(1))),
        Ok(gas_result(
            "79623317895830914510639640423",
            "9975124224178055",
            "9925619580021728",
            "5988667735148"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_zero_for_one_exact_in_capped() {
    assert_eq!(
        gas_step(encode(99, 100), AmountRemaining::ExactIn(e18(1))),
        Ok(gas_result(
            "78831026366734652303669917531",
            "10075630518424151",
            "10025125786760090",
            "6049007715684"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_one_for_zero_exact_out_capped() {
    assert_eq!(
        gas_step(encode(101, 100), AmountRemaining::ExactOut(e18(1))),
        Ok(gas_result(
            "79623317895830914510639640423",
            "9975124224178055",
            "9925619580021728",
            "5988667735148"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_zero_for_one_exact_out_capped() {
    assert_eq!(
        gas_step(encode(99, 100), AmountRemaining::ExactOut(e18(1))),
        Ok(gas_result(
            "78831026366734652303669917531",
            "10075630518424151",
            "10025125786760090",
            "6049007715684"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_one_for_zero_exact_in_partial() {
    assert_eq!(
        gas_step(
            encode(1010, 100),
            AmountRemaining::ExactIn(U256::from(1000))
        ),
        Ok(gas_result(
            "79228162514264377168011126211",
            "999",
            "998",
            "1"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_zero_for_one_exact_in_partial() {
    assert_eq!(
        gas_step(encode(99, 1000), AmountRemaining::ExactIn(U256::from(1000))),
        Ok(gas_result(
            "79228162514264298019076774461",
            "999",
            "998",
            "1"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_one_for_zero_exact_out_partial() {
    assert_eq!(
        gas_step(
            encode(1010, 100),
            AmountRemaining::ExactOut(U256::from(1000))
        ),
        Ok(gas_result(
            "79228162514264377207625207469",
            "1001",
            "1000",
            "1"
        ))
    );
}

#[test]
fn test_compute_swap_step_swap_zero_for_one_exact_out_partial() {
    assert_eq!(
        gas_step(
            encode(99, 1000),
            AmountRemaining::ExactOut(U256::from(1000))
        ),
        Ok(gas_result(
            "79228162514264297979462693203",
            "1001",
            "1000",
            "1"
        ))
    );
}
