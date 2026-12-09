use alloy_primitives::{U160, U256};

use super::liquidity::liquidity_math_failure;
use super::swap::{hop_failure, run_hops};
use super::*;
use crate::math::MathError;
use crate::pool::{self, HopOutcome, InvalidTicks, PoolError, StepBudget, SwapAmount};
use crate::route::{Hop, SwapMode};
use crate::store::testing::{account, fee, ledger, spacing, token_info, NOW};
use crate::store::{apply, MemStore, Overlay, OverlayError};
use crate::tick::TickError;
use crate::types::{FeeTier, IdKind, PoolId, PositionId, TokenId};

/// A medium pool at price 1 with liquidity around the price, built by the engine.
fn pool_store() -> (MemStore, PoolId) {
    let mut store = MemStore::default();
    let mut ov = Overlay::new(&store);
    let config = Config {
        fee_tiers: vec![FeeTier {
            fee: fee(3_000),
            tick_spacing: spacing(60),
        }],
        ..Config::default()
    };
    ov.set_config(config);
    for index in 1..=2 {
        let id = ov.alloc_token_id().unwrap();
        ov.set_token(id, token_info(ledger(index)));
    }
    let commit = Commit {
        now: NOW,
        event: EventId(0),
    };
    let args = CreatePoolArgs {
        token0: ledger(1),
        token1: ledger(2),
        fee: 3_000,
        sqrt_price_x96: U256::from(1u8) << 96,
    };
    let pool = create_pool(&mut ov, &args, commit).unwrap().pool;
    pool::open_position(&mut ov, account(0), pool, -600, 600, 1_000_000_000).unwrap();
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    (store, pool)
}

fn engine_swap<S: Store>(
    ov: &mut Overlay<'_, S>,
    pool: PoolId,
    zero_for_one: bool,
    amount: SwapAmount,
) -> HopOutcome {
    let mut budget = StepBudget::new(1_000);
    pool::swap(ov, pool, zero_for_one, amount, None, 0, &mut budget).unwrap()
}

/// A route through one pool twice runs each hop on the overlay the hop before it wrote, so
/// it equals the two swaps run one after the other. (Validation refuses such a route; the
/// hop loop must be right without it.)
#[test]
fn finding_c2_overlay_hops_see_prior_writes() {
    let (store, pool) = pool_store();
    let there = Hop {
        pool,
        zero_for_one: true,
        token_in: TokenId(0),
        token_out: TokenId(1),
    };
    let back = Hop {
        pool,
        zero_for_one: false,
        token_in: TokenId(1),
        token_out: TokenId(0),
    };
    let amount = 1_000_000;
    let mut together = Overlay::new(&store);
    let mut budget = StepBudget::new(1_000);
    let mode = SwapMode::ExactInput;
    let run = run_hops(&mut together, &[there, back], mode, amount, 0, &mut budget).unwrap();
    let mut apart = Overlay::new(&store);
    let first = engine_swap(&mut apart, pool, true, SwapAmount::ExactIn(amount));
    let second = engine_swap(
        &mut apart,
        pool,
        false,
        SwapAmount::ExactIn(first.amount_out),
    );
    let amounts: Vec<(u128, u128)> = run
        .hops
        .iter()
        .map(|hop| (hop.amount_in, hop.amount_out))
        .collect();
    let expected = vec![
        (amount, first.amount_out),
        (first.amount_out, second.amount_out),
    ];
    assert_eq!(amounts, expected);
    assert_eq!(together.into_changes(), apart.into_changes());
    // The second hop saw the first: on the state before it, the same swap pays less.
    let mut fresh = Overlay::new(&store);
    let unseen = engine_swap(
        &mut fresh,
        pool,
        false,
        SwapAmount::ExactIn(first.amount_out),
    );
    assert!(second.amount_out > unseen.amount_out);
    // A round trip pays the fee twice.
    assert!(run.amount_out < amount);

    // Exact output runs the hops from the last one back.
    let mut together = Overlay::new(&store);
    let mut budget = StepBudget::new(1_000);
    let mode = SwapMode::ExactOutput;
    let run = run_hops(&mut together, &[there, back], mode, amount, 0, &mut budget).unwrap();
    let mut apart = Overlay::new(&store);
    let last = engine_swap(&mut apart, pool, false, SwapAmount::ExactOut(amount));
    let before = engine_swap(&mut apart, pool, true, SwapAmount::ExactOut(last.amount_in));
    assert_eq!((run.amount_in, run.amount_out), (before.amount_in, amount));
    assert_eq!(together.into_changes(), apart.into_changes());
}

#[test]
fn engine_errors_map_to_swap_failures() {
    let pool = PoolId(3);
    let price = U160::from(1u8) << 96;
    let overlay = OverlayError::IdsExhausted(IdKind::Transfer);
    let missing = PoolError::MissingTick { pool, tick: 60 };
    let limit_passed = PoolError::PriceLimitAlreadyExceeded {
        sqrt_price: price,
        limit: price,
    };
    let cases = [
        (limit_passed, SwapFailure::NotEnoughLiquidity { pool }),
        (
            PoolError::PriceLimitOutOfBounds { limit: price },
            SwapFailure::NotEnoughLiquidity { pool },
        ),
        (
            PoolError::TooManySteps { limit: 7 },
            SwapFailure::TooManySteps { limit: 7 },
        ),
        (
            PoolError::ReserveShortfall(pool),
            SwapFailure::ReserveShortfall { pool },
        ),
        (PoolError::AmountOverflow, SwapFailure::AmountTooLarge),
        (
            PoolError::ReserveOverflow(pool),
            SwapFailure::AmountTooLarge,
        ),
        (
            PoolError::Overlay(overlay),
            SwapFailure::Unexpected(Box::new(Unexpected::Overlay(overlay))),
        ),
        (
            missing,
            SwapFailure::Unexpected(Box::new(Unexpected::Pool(missing))),
        ),
    ];
    for (error, failure) in cases {
        assert_eq!(hop_failure(error, pool), failure);
    }
}

/// Each overlay error: a short balance, two overflows, and two a sound state never meets.
fn overlay_errors() -> [OverlayError; 5] {
    let (account, token) = (account(0), TokenId(1));
    [
        OverlayError::InsufficientBalance {
            account,
            token,
            balance: 1,
            required: 2,
        },
        OverlayError::BalanceOverflow { account, token },
        OverlayError::ProtocolFeesOverflow { token },
        OverlayError::InsufficientProtocolFees {
            token,
            fees: 1,
            required: 2,
        },
        OverlayError::IdsExhausted(IdKind::Position),
    ]
}

#[test]
fn overlay_errors_map_to_each_failure() {
    let [short, overflow, fees_overflow, fees_short, exhausted] = overlay_errors();
    let (token, balance, required) = (TokenId(1), 1, 2);
    let unexpected = |error| Box::new(Unexpected::Overlay(error));

    let swap = SwapFailure::InsufficientDexBalance {
        token,
        balance,
        required,
    };
    assert_eq!(SwapFailure::from(short), swap);
    assert_eq!(SwapFailure::from(overflow), SwapFailure::AmountTooLarge);
    assert_eq!(
        SwapFailure::from(fees_overflow),
        SwapFailure::AmountTooLarge
    );
    for error in [fees_short, exhausted] {
        assert_eq!(
            SwapFailure::from(error),
            SwapFailure::Unexpected(unexpected(error))
        );
    }

    let liquidity = LiquidityFailure::InsufficientDexBalance {
        token,
        balance,
        required,
    };
    assert_eq!(LiquidityFailure::from(short), liquidity);
    assert_eq!(
        LiquidityFailure::from(overflow),
        LiquidityFailure::AmountTooLarge
    );
    let too_large = LiquidityFailure::AmountTooLarge;
    assert_eq!(LiquidityFailure::from(fees_overflow), too_large);
    for error in [fees_short, exhausted] {
        let failure = LiquidityFailure::Unexpected(unexpected(error));
        assert_eq!(LiquidityFailure::from(error), failure);
    }

    let credit = FundingFailure::InsufficientBalance {
        token,
        balance,
        required,
    };
    assert_eq!(FundingFailure::from(short), credit);
    assert_eq!(
        FundingFailure::from(overflow),
        FundingFailure::AmountTooLarge
    );
    assert_eq!(
        FundingFailure::from(fees_overflow),
        FundingFailure::AmountTooLarge
    );
    for error in [fees_short, exhausted] {
        let failure = FundingFailure::Unexpected(unexpected(error));
        assert_eq!(FundingFailure::from(error), failure);
    }
}

/// An unexpected overlay error is mapped as the overlay error itself; any other cause stays
/// unexpected (a liquidity call also maps engine errors).
#[test]
fn unexpected_errors_map_to_each_failure() {
    let short = overlay_errors()[0];
    let journal = Unexpected::Journal(JournalError::ZeroAmount);
    let missing = Unexpected::TokenMissing(TokenId(4));
    let engine = Unexpected::Pool(PoolError::ZeroLiquidity);

    assert!(matches!(
        SwapFailure::from(Unexpected::Overlay(short)),
        SwapFailure::InsufficientDexBalance { .. }
    ));
    assert!(matches!(
        FundingFailure::from(Unexpected::Overlay(short)),
        FundingFailure::InsufficientBalance { .. }
    ));
    assert!(matches!(
        LiquidityFailure::from(Unexpected::Overlay(short)),
        LiquidityFailure::InsufficientDexBalance { .. }
    ));
    assert_eq!(
        LiquidityFailure::from(engine),
        LiquidityFailure::ZeroLiquidity
    );
    for cause in [journal, missing] {
        let boxed = Box::new(cause);
        assert_eq!(
            SwapFailure::from(cause),
            SwapFailure::Unexpected(boxed.clone())
        );
        let credit = FundingFailure::Unexpected(boxed.clone());
        assert_eq!(FundingFailure::from(cause), credit);
        let liquidity = LiquidityFailure::Unexpected(boxed.clone());
        assert_eq!(LiquidityFailure::from(cause), liquidity);
        let create = CreatePoolFailure::Unexpected(boxed);
        assert_eq!(CreatePoolFailure::from(cause), create);
    }
    for cause in [engine, Unexpected::Overlay(short)] {
        let create = CreatePoolFailure::Unexpected(Box::new(cause));
        assert_eq!(CreatePoolFailure::from(cause), create);
    }
}

#[test]
fn engine_errors_map_to_liquidity_failures() {
    let (pool, position) = (PoolId(2), PositionId(5));
    let overlay = overlay_errors()[1];
    let overflow = TickError::TickLiquidityOverflow { tick: -60 };
    let net = PoolError::Tick(TickError::LiquidityNetOverflow { tick: -60 });
    let ticks = |invalid| PoolError::InvalidTicks(invalid);
    let cases = [
        (
            PoolError::PoolNotInitialized(pool),
            LiquidityFailure::PoolNotInitialized(pool),
        ),
        (
            PoolError::PositionNotFound(position),
            LiquidityFailure::PositionNotFound(position),
        ),
        (
            ticks(InvalidTicks::TicksMisordered {
                tick_lower: 60,
                tick_upper: 0,
            }),
            LiquidityFailure::TicksMisordered {
                tick_lower: 60,
                tick_upper: 0,
            },
        ),
        (
            ticks(InvalidTicks::TickLowerOutOfBounds {
                tick_lower: -887_280,
            }),
            LiquidityFailure::TickLowerOutOfBounds {
                tick_lower: -887_280,
            },
        ),
        (
            ticks(InvalidTicks::TickUpperOutOfBounds {
                tick_upper: 887_280,
            }),
            LiquidityFailure::TickUpperOutOfBounds {
                tick_upper: 887_280,
            },
        ),
        (
            ticks(InvalidTicks::TickMisaligned {
                tick: -59,
                tick_spacing: 60,
            }),
            LiquidityFailure::TickMisaligned {
                tick: -59,
                tick_spacing: 60,
            },
        ),
        (PoolError::ZeroLiquidity, LiquidityFailure::ZeroLiquidity),
        (
            PoolError::Tick(overflow),
            LiquidityFailure::TickLiquidityOverflow { tick: -60 },
        ),
        (
            PoolError::ReserveShortfall(pool),
            LiquidityFailure::ReserveShortfall(pool),
        ),
        (PoolError::AmountOverflow, LiquidityFailure::AmountTooLarge),
        (
            PoolError::ReserveOverflow(pool),
            LiquidityFailure::AmountTooLarge,
        ),
        (
            PoolError::Overlay(overlay),
            LiquidityFailure::AmountTooLarge,
        ),
        (
            net,
            LiquidityFailure::Unexpected(Box::new(Unexpected::Pool(net))),
        ),
    ];
    for (error, failure) in cases {
        assert_eq!(LiquidityFailure::from(error), failure);
    }
    let math = MathError::CastOverflow;
    let failure = Unexpected::Pool(PoolError::Math(math));
    assert_eq!(
        LiquidityFailure::from(math),
        LiquidityFailure::Unexpected(Box::new(failure))
    );
}

/// Liquidity past `u128` from the desired amounts is an amount too large; the other errors of
/// the liquidity math need a range no position has, so they stay unexpected.
#[test]
fn liquidity_math_errors_map_to_liquidity_failures() {
    assert_eq!(
        liquidity_math_failure(MathError::LiquidityTooLarge),
        LiquidityFailure::AmountTooLarge
    );
    for error in [MathError::MulDivByZero, MathError::MulDivOverflow] {
        let failure = Unexpected::Pool(PoolError::Math(error));
        assert_eq!(
            liquidity_math_failure(error),
            LiquidityFailure::Unexpected(Box::new(failure))
        );
    }
}

#[test]
fn engine_errors_map_to_create_pool_failures() {
    let sqrt_price_x96 = U256::from(1u8) << 160;
    assert_eq!(
        CreatePoolFailure::from(PoolError::InvalidSqrtPrice { sqrt_price_x96 }),
        CreatePoolFailure::InvalidSqrtPrice { sqrt_price_x96 }
    );
    let other = PoolError::AmountOverflow;
    assert_eq!(
        CreatePoolFailure::from(other),
        CreatePoolFailure::Unexpected(Box::new(Unexpected::Pool(other)))
    );
}
