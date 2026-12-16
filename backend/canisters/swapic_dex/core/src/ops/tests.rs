use alloy_primitives::{U160, U256};

use super::liquidity::liquidity_math_failure;
use super::swap::{hop_failure, run_hops};
use super::*;
use crate::events::{EventKind, RefundReason, Source};
use crate::journal::{deposit_memo, memo, ErrorText, TransferKind};
use crate::math::MathError;
use crate::pool::{self, HopOutcome, InvalidTicks, PoolError, StepBudget, SwapAmount};
use crate::route::{self, Hop, PathKey, RouteRequest, SwapMode};
use crate::store::testing::{account, fee, ledger, spacing, token_info, NOW};
use crate::store::{apply, Changes, MemStore, Overlay, OverlayError};
use crate::tick::TickError;
use crate::types::{FeeTier, IdKind, PoolId, PositionId, TokenId, TransferId};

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

    // A deposit's credit or refund never takes from a balance: a short one is unexpected.
    assert_eq!(
        DepositFailure::from(overflow),
        DepositFailure::AmountTooLarge
    );
    assert_eq!(
        DepositFailure::from(fees_overflow),
        DepositFailure::AmountTooLarge
    );
    for error in [short, fees_short, exhausted] {
        let failure = DepositFailure::Unexpected(unexpected(error));
        assert_eq!(DepositFailure::from(error), failure);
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
    assert_eq!(
        DepositFailure::from(Unexpected::Overlay(short)),
        DepositFailure::Unexpected(Box::new(Unexpected::Overlay(short)))
    );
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
        let credit = DepositFailure::Unexpected(boxed.clone());
        assert_eq!(DepositFailure::from(cause), credit);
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

// The deposits: one credit for every landed deposit, one refund for those a call could not
// use.

/// The receipt of a deposit of `amount` of `token` from `account(1)` that landed at block 70.
fn landed(token: TokenId, amount: u128) -> DepositReceipt {
    DepositReceipt {
        token,
        from: account(1),
        amount,
        memo: deposit_memo(7),
        block_index: 70,
    }
}

/// `pool_store` with token 0's fee and pause flag, and the pause `switches`, as given, and
/// steps for a swap.
fn deposit_store(fee: u128, token_paused: bool, switches: &[PauseSwitch]) -> MemStore {
    let (mut store, _) = pool_store();
    let mut ov = Overlay::new(&store);
    let row = ov.token(TokenId(0)).unwrap();
    let row = TokenInfo {
        fee,
        paused: token_paused,
        ..row
    };
    ov.set_token(TokenId(0), row);
    let mut config = ov.config();
    for switch in switches {
        config.paused.set(*switch, true);
    }
    config.limits.max_swap_steps = 1_000;
    ov.set_config(config);
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    store
}

/// Stores the record of a deposit of 1,000 of token 0 from `from` for `purpose`, whose answer
/// was lost, and returns its id.
fn lost_deposit(store: &mut MemStore, from: Account, purpose: Purpose) -> TransferId {
    let mut ov = Overlay::new(&*store);
    let id = ov.alloc_transfer_id().unwrap();
    let start = RecordStart {
        purpose,
        event: EventId(1),
        now: NOW,
    };
    let record = TransferRecord::deposit(id, TokenId(0), from, 1_000, start).unwrap();
    ov.set_transfer(id, Some(record));
    let changes = ov.into_changes();
    apply(store, &changes).unwrap();
    id
}

fn deposit_commit() -> Commit {
    Commit {
        now: NOW + 5,
        event: EventId(9),
    }
}

fn slippage() -> RefundReason {
    RefundReason::OperationFailed {
        error: ErrorText::new("slippage"),
    }
}

/// A landed `deposit` call is credited to its payer by the credit every landed deposit takes,
/// and its event names the receipt.
#[test]
fn a_landed_deposit_call_is_credited_to_its_payer() {
    let (store, _) = pool_store();
    let receipt = landed(TokenId(0), 300);
    let mut ov = Overlay::new(&store);
    let deposited = EventKind::Deposited {
        token: TokenId(0),
        from: account(1),
        amount: 300,
        memo: deposit_memo(7),
        block_index: 70,
    };
    assert_eq!(deposit(&mut ov, &receipt), Ok(deposited));
    let changes = ov.into_changes();
    assert_eq!(changes.balances, vec![(account(1), TokenId(0), 300)]);
    let mut ov = Overlay::new(&store);
    let missing = DepositFailure::Unexpected(Box::new(Unexpected::TokenMissing(TokenId(9))));
    assert_eq!(deposit(&mut ov, &landed(TokenId(9), 300)), Err(missing));
    deposit(&mut ov, &receipt).unwrap();
    let past = landed(TokenId(0), u128::MAX);
    assert_eq!(deposit(&mut ov, &past), Err(DepositFailure::AmountTooLarge));
}

/// Deposits a call could not use go straight into refund withdrawals to the wallets they came
/// from, less one fee, and no balance changes for them. A deposit at or below the fee is
/// credited to its payer instead.
#[test]
fn refunds_send_deposits_back_less_one_fee() {
    let (store, _) = pool_store();
    let deposits = [landed(TokenId(0), 1_000), landed(TokenId(1), 10)];
    let mut ov = Overlay::new(&store);
    let refund = refund_deposits(
        &mut ov,
        Purpose::Swap,
        slippage(),
        &deposits,
        deposit_commit(),
    )
    .unwrap();
    let kept = Delivery::DexBalance {
        account: account(1),
        token: TokenId(1),
        amount: 10,
    };
    let [Delivery::Wallet {
        transfer,
        to,
        token,
        amount,
        fee,
    }, second] = refund.refunds[..]
    else {
        panic!("a withdrawal and a credit: {:?}", refund.refunds);
    };
    assert_eq!((to, token, amount, fee), (account(1), TokenId(0), 990, 10));
    assert_eq!(second, kept);
    assert_eq!(refund.withdrawals().collect::<Vec<_>>(), vec![transfer]);
    let record = ov.transfer(transfer).unwrap();
    assert_eq!(record.kind, TransferKind::Withdrawal { to: account(1) });
    assert_eq!(record.owner, Owner::Account(account(1)));
    assert_eq!(
        (record.purpose, record.event),
        (Purpose::Refund, EventId(9))
    );
    assert_eq!(record.in_transit(), Some(1_000));
    let refunded = EventKind::DepositRefunded {
        purpose: Purpose::Swap,
        reason: slippage(),
        refunds: refund.refunds.clone(),
        deposits: deposits.to_vec(),
    };
    assert_eq!(refund.kind(), refunded);
    let changes = ov.into_changes();
    assert_eq!(changes.balances, vec![(account(1), TokenId(1), 10)]);
}

/// A deposit that cannot go back is credited to its payer: at or below the fee, while
/// withdrawals are paused, or while its token is paused.
#[test]
fn a_deposit_that_cannot_go_back_is_credited() {
    let stores = [
        deposit_store(1_000, false, &[]),
        deposit_store(u128::MAX, false, &[]),
        deposit_store(10, false, &[PauseSwitch::Withdrawals]),
        deposit_store(10, true, &[]),
    ];
    let reason = RefundReason::OtherDepositFailed {
        token: TokenId(1),
        transfer: None,
    };
    for store in stores {
        let mut ov = Overlay::new(&store);
        let deposits = [landed(TokenId(0), 1_000)];
        let purpose = Purpose::AddLiquidity;
        let refund = refund_deposits(
            &mut ov,
            purpose,
            reason.clone(),
            &deposits,
            deposit_commit(),
        )
        .unwrap();
        let kept = Delivery::DexBalance {
            account: account(1),
            token: TokenId(0),
            amount: 1_000,
        };
        assert_eq!(refund.refunds, vec![kept]);
        assert_eq!(refund.withdrawals().count(), 0);
        let changes = ov.into_changes();
        assert_eq!(changes.balances, vec![(account(1), TokenId(0), 1_000)]);
        assert!(changes.transfers.is_empty());
    }
}

/// Pool review finding 1: a refund of a call's own deposits refuses the reason `LateSettle`,
/// with deposits or without. Only `settle_deposit` writes that reason, from the journal record
/// alone, so the re-run rebuilds every such refund as it was committed.
#[test]
fn a_refund_of_landed_deposits_refuses_late_settle() {
    let (store, _) = pool_store();
    let late = RefundReason::LateSettle {
        transfer: TransferId(3),
        block_index: 9,
        duplicate: false,
    };
    for deposits in [vec![landed(TokenId(0), 1_000)], Vec::new()] {
        let mut ov = Overlay::new(&store);
        let refused = refund_deposits(
            &mut ov,
            Purpose::Swap,
            late.clone(),
            &deposits,
            deposit_commit(),
        );
        assert_eq!(
            refused.unwrap_err(),
            DepositFailure::LateSettle(TransferId(3))
        );
        assert_eq!(ov.into_changes(), Changes::default());
    }
}

/// A `deposit` call whose answer was lost is credited when it settles, whatever is paused
/// then, and only once: its record is gone after.
#[test]
fn a_settled_deposit_call_is_credited_once_whatever_is_paused() {
    let switches = [PauseSwitch::Deposits, PauseSwitch::Withdrawals];
    let mut store = deposit_store(10, true, &switches);
    let id = lost_deposit(&mut store, account(1), Purpose::Deposit);
    let mut ov = Overlay::new(&store);
    let settled = settle_deposit(&mut ov, id, 42, true, deposit_commit()).unwrap();
    let receipt = DepositReceipt {
        token: TokenId(0),
        from: account(1),
        amount: 1_000,
        memo: memo(id),
        block_index: 42,
    };
    let credited = SettledDeposit::Credited {
        transfer: id,
        deposit: receipt,
        duplicate: true,
    };
    assert_eq!(settled, credited);
    let kind = EventKind::TransferSettled {
        transfer: id,
        block_index: 42,
        duplicate: true,
    };
    assert_eq!(settled.kind(), kind);
    let changes = ov.into_changes();
    assert_eq!(changes.transfers, vec![(id, None)]);
    assert_eq!(changes.balances, vec![(account(1), TokenId(0), 1_000)]);
    apply(&mut store, &changes).unwrap();
    let mut ov = Overlay::new(&store);
    let again = settle_deposit(&mut ov, id, 42, false, deposit_commit());
    assert_eq!(again, Err(DepositFailure::TransferNotFound(id)));
}

/// The deposit of a swap or a liquidity call that lands after its call ended goes back to its
/// wallet less one fee, in the commit that closes its record, and touches no balance.
#[test]
fn a_late_deposit_goes_back_to_its_wallet_less_the_fee() {
    let cases = [
        (10, Purpose::Swap, 990),
        (999, Purpose::Swap, 1),
        (0, Purpose::AddLiquidity, 1_000),
    ];
    for (fee, purpose, lands) in cases {
        let mut store = deposit_store(fee, false, &[]);
        let id = lost_deposit(&mut store, account(1), purpose);
        let mut ov = Overlay::new(&store);
        let settled = settle_deposit(&mut ov, id, 42, false, deposit_commit()).unwrap();
        let SettledDeposit::Refunded(refund) = &settled else {
            panic!("a late deposit is sent back: {settled:?}");
        };
        let [Delivery::Wallet {
            transfer,
            to,
            token,
            amount,
            fee: paid,
        }] = refund.refunds[..]
        else {
            panic!("one withdrawal: {:?}", refund.refunds);
        };
        assert_eq!(
            (to, token, amount, paid),
            (account(1), TokenId(0), lands, fee)
        );
        let refunded = EventKind::DepositRefunded {
            purpose,
            reason: RefundReason::LateSettle {
                transfer: id,
                block_index: 42,
                duplicate: false,
            },
            refunds: refund.refunds.clone(),
            deposits: Vec::new(),
        };
        assert_eq!(settled.kind(), refunded);
        let record = ov.transfer(transfer).unwrap();
        assert_eq!(
            (record.purpose, record.in_transit()),
            (Purpose::Refund, Some(1_000))
        );
        let changes = ov.into_changes();
        assert!(changes.balances.is_empty());
        assert!(changes.transfers.contains(&(id, None)));
    }
}

/// A late deposit that cannot go back is credited to its payer: at or below the fee, while
/// withdrawals are paused, or while its token is paused.
#[test]
fn a_late_deposit_that_cannot_go_back_is_credited() {
    let stores = [
        deposit_store(1_000, false, &[]),
        deposit_store(1_001, false, &[]),
        deposit_store(u128::MAX, false, &[]),
        deposit_store(10, false, &[PauseSwitch::Withdrawals]),
        deposit_store(10, true, &[]),
    ];
    for mut store in stores {
        let id = lost_deposit(&mut store, account(1), Purpose::Swap);
        let mut ov = Overlay::new(&store);
        let settled = settle_deposit(&mut ov, id, 42, false, deposit_commit()).unwrap();
        let SettledDeposit::Refunded(refund) = settled else {
            panic!("a late deposit is a refund");
        };
        let kept = Delivery::DexBalance {
            account: account(1),
            token: TokenId(0),
            amount: 1_000,
        };
        assert_eq!(refund.refunds, vec![kept]);
        let changes = ov.into_changes();
        assert_eq!(changes.balances, vec![(account(1), TokenId(0), 1_000)]);
    }
}

/// Only a deposit record settles as a deposit: a withdrawal's record and a closed one are
/// refused, and nothing is written.
#[test]
fn settle_deposit_refuses_withdrawals_and_closed_records() {
    let (mut store, _) = pool_store();
    let mut ov = Overlay::new(&store);
    let id = ov.alloc_transfer_id().unwrap();
    let start = RecordStart {
        purpose: Purpose::Withdraw,
        event: EventId(1),
        now: NOW,
    };
    let amounts = WithdrawalAmounts {
        amount: 100,
        fee: 10,
    };
    let owner = Owner::Account(account(1));
    let record =
        TransferRecord::withdrawal(id, TokenId(0), account(1), owner, amounts, start).unwrap();
    ov.set_transfer(id, Some(record));
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    for (transfer, failure) in [
        (id, DepositFailure::NotADeposit(id)),
        (
            TransferId(77),
            DepositFailure::TransferNotFound(TransferId(77)),
        ),
    ] {
        let mut ov = Overlay::new(&store);
        let refused = settle_deposit(&mut ov, transfer, 42, false, deposit_commit());
        assert_eq!(refused, Err(failure));
        assert_eq!(ov.into_changes(), Changes::default());
    }
}

/// The old swap refund went to the caller's default account, not to the subaccount that paid.
/// A deposit goes back to the exact account it came from, late or not.
#[test]
fn hardening_72_refund_goes_back_to_the_source_account() {
    let source = account(1);
    let default = account(0);
    assert_eq!(source.owner, default.owner);
    assert_ne!(source, default);
    let mut store = deposit_store(10, false, &[]);
    let id = lost_deposit(&mut store, source, Purpose::Swap);
    let mut ov = Overlay::new(&store);
    let settled = settle_deposit(&mut ov, id, 42, false, deposit_commit()).unwrap();
    let SettledDeposit::Refunded(late) = settled else {
        panic!("a late deposit is a refund");
    };
    let mut ov = Overlay::new(&store);
    let deposits = [landed(TokenId(0), 1_000)];
    let refund = refund_deposits(
        &mut ov,
        Purpose::Swap,
        slippage(),
        &deposits,
        deposit_commit(),
    )
    .unwrap();
    for refunds in [late.refunds, refund.refunds] {
        assert!(matches!(
            refunds[..],
            [Delivery::Wallet { to, amount: 990, .. }] if to == source
        ));
    }
}

/// An exact input of 1,000 of token 0 into token 1 through `pool_store`'s pool, paid by
/// `account(1)`, and its route.
fn wallet_swap(store: &MemStore) -> (route::ValidatedRoute, SwapArgs) {
    let request = RouteRequest::ExactInput {
        token_in: ledger(1),
        path: vec![PathKey {
            intermediary_token: ledger(2),
            fee: 3_000,
        }],
    };
    let args = SwapArgs {
        from: account(1),
        source: Source::Wallet,
        to: Destination::DexBalance(account(1)),
        amount: 1_000,
        limit: 0,
        deadline: None,
        deposit: Some(landed(TokenId(0), 1_000)),
    };
    (route::validate(&request, store).unwrap(), args)
}

/// A swap paid from the wallet credits the landed deposit that pays for exactly this swap,
/// in its own commit, and names it in its event: the route's input token, from the paying
/// account, of the input (exact input) or the most the route may take (exact output). A DEX
/// balance source takes none. Any other deposit is refused as unexpected, nothing written.
#[test]
fn a_wallet_swap_credits_exactly_its_deposit() {
    let store = deposit_store(10, false, &[]);
    let (route, args) = wallet_swap(&store);
    let mut ov = Overlay::new(&store);
    let swapped = swap(&mut ov, &route, &args, deposit_commit()).unwrap();
    assert_eq!(swapped.deposit, args.deposit);
    assert_eq!(swapped.amount_in, 1_000);
    // The deposit paid the input: nothing of token 0 is left in the DEX balance.
    assert_eq!(ov.balance(&account(1), TokenId(0)), 0);
    let mismatch = SwapFailure::Unexpected(Box::new(Unexpected::DepositMismatch));
    let wrong = [
        Some(landed(TokenId(1), 1_000)),
        Some(DepositReceipt {
            from: account(2),
            ..landed(TokenId(0), 1_000)
        }),
        Some(landed(TokenId(0), 999)),
        None,
    ];
    for deposit in wrong {
        let mut ov = Overlay::new(&store);
        let refused = swap(
            &mut ov,
            &route,
            &SwapArgs { deposit, ..args },
            deposit_commit(),
        );
        assert_eq!(refused.unwrap_err(), mismatch);
    }
    let from_balance = SwapArgs {
        source: Source::DexBalance,
        ..args
    };
    let mut ov = Overlay::new(&store);
    let refused = swap(&mut ov, &route, &from_balance, deposit_commit());
    assert_eq!(refused.unwrap_err(), mismatch);
}

/// An open paid from the wallet credits, per pool token, the landed deposit of exactly the
/// desired amount from the paying account, none for a zero amount, and names them in its
/// event. Any other deposits are refused as unexpected.
#[test]
fn a_wallet_open_credits_exactly_its_deposits() {
    let (store, pool) = pool_store();
    let amounts = LiquidityAmounts {
        amount0_desired: 1_000,
        amount1_desired: 1_000,
        amount0_min: 0,
        amount1_min: 0,
    };
    let paid = [
        Some(landed(TokenId(0), 1_000)),
        Some(landed(TokenId(1), 1_000)),
    ];
    let args = OpenPositionArgs {
        owner: account(1),
        source: Source::Wallet,
        pool,
        tick_lower: -600,
        tick_upper: 600,
        amounts,
        deadline: None,
        deposits: paid,
    };
    let mut ov = Overlay::new(&store);
    let added = open_position(&mut ov, &args, deposit_commit()).unwrap();
    assert_eq!(
        added.deposits,
        paid.into_iter().flatten().collect::<Vec<_>>()
    );
    let one_sided = OpenPositionArgs {
        amounts: LiquidityAmounts {
            amount1_desired: 0,
            ..amounts
        },
        tick_lower: 60,
        deposits: [paid[0], None],
        ..args
    };
    let mut ov = Overlay::new(&store);
    let added = open_position(&mut ov, &one_sided, deposit_commit()).unwrap();
    assert_eq!(added.deposits, vec![landed(TokenId(0), 1_000)]);
    let mismatch = LiquidityFailure::Unexpected(Box::new(Unexpected::DepositMismatch));
    let wrong = [
        (Source::Wallet, [paid[0], None]),
        (Source::Wallet, [paid[1], paid[0]]),
        (Source::Wallet, [paid[0], Some(landed(TokenId(1), 999))]),
        (Source::DexBalance, paid),
    ];
    for (source, deposits) in wrong {
        let mut ov = Overlay::new(&store);
        let refused = open_position(
            &mut ov,
            &OpenPositionArgs {
                source,
                deposits,
                ..args
            },
            deposit_commit(),
        );
        assert_eq!(refused.unwrap_err(), mismatch);
    }
}

/// An exact output from a DEX balance checks that balance against the most the route may
/// take before any math runs, as an exact input checks its input first. So a caller without
/// the tokens cannot make the DEX walk the route: an output the pool cannot give is refused
/// for the balance, and so is one the balance covers only below its maximum. A balance that
/// holds the maximum swaps and pays only what the route took.
#[test]
fn fix_review_an_exact_output_checks_the_dex_balance_before_the_math() {
    let mut store = deposit_store(10, false, &[]);
    let mut ov = Overlay::new(&store);
    ov.add_balance(&account(1), TokenId(0), 1_000).unwrap();
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    let request = RouteRequest::ExactOutput {
        token_out: ledger(2),
        path: vec![PathKey {
            intermediary_token: ledger(1),
            fee: 3_000,
        }],
    };
    let route = route::validate(&request, &store).unwrap();
    let args = |amount, limit| SwapArgs {
        from: account(1),
        source: Source::DexBalance,
        to: Destination::DexBalance(account(1)),
        amount,
        limit,
        deadline: None,
        deposit: None,
    };
    let short = |required| SwapFailure::InsufficientDexBalance {
        token: TokenId(0),
        balance: 1_000,
        required,
    };
    for (amount, limit) in [(500, 1_001), (u128::from(u64::MAX), 1_000_000_000_000)] {
        let mut ov = Overlay::new(&store);
        let refused = swap(&mut ov, &route, &args(amount, limit), deposit_commit());
        assert_eq!(refused.unwrap_err(), short(limit));
        assert_eq!(ov.into_changes(), Changes::default(), "nothing written");
    }
    let mut ov = Overlay::new(&store);
    let swapped = swap(&mut ov, &route, &args(500, 1_000), deposit_commit()).unwrap();
    assert!(swapped.amount_in > 500 && swapped.amount_in < 1_000);
    assert_eq!(
        ov.balance(&account(1), TokenId(0)),
        1_000 - swapped.amount_in
    );
}

/// `pool_store` with both tokens' fee set to `fee` and a swap each way, so the position of
/// `account(0)` has fees to collect. Returns the store and that position.
fn owner_store(fee: u128) -> (MemStore, PositionId) {
    let (mut store, pool) = pool_store();
    let mut ov = Overlay::new(&store);
    for token in [TokenId(0), TokenId(1)] {
        let row = ov.token(token).unwrap();
        ov.set_token(token, TokenInfo { fee, ..row });
    }
    let mut config = ov.config();
    config.limits.max_swap_steps = 1_000;
    ov.set_config(config);
    engine_swap(&mut ov, pool, true, SwapAmount::ExactIn(5_000_000));
    engine_swap(&mut ov, pool, false, SwapAmount::ExactIn(5_000_000));
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    let position = PositionId(0);
    assert_eq!(store.position(position).unwrap().owner, account(0));
    (store, position)
}

/// What alice's deliveries to bob's wallet left: each is a credit to alice, or a withdrawal
/// to bob that is alice's record, so a ledger refusal gives `amount + fee` back to alice.
/// Bob's DEX balance gets nothing either way.
fn assert_owner_keeps<S: Store>(ov: &Overlay<'_, S>, deliveries: &[Delivery], credited: bool) {
    let (alice, bob) = (account(0), account(2));
    assert_eq!(deliveries.len(), 2, "{deliveries:?}");
    for delivery in deliveries {
        match *delivery {
            Delivery::DexBalance { account, .. } => {
                assert!(credited, "{delivery:?}");
                assert_eq!(account, alice);
            }
            Delivery::Wallet {
                transfer,
                to,
                token,
                amount,
                fee,
            } => {
                assert!(!credited, "{delivery:?}");
                assert_eq!(to, bob);
                let record = ov.transfer(transfer).unwrap();
                let refused = record.closing_credit(false).unwrap().unwrap();
                let back = crate::journal::Credit {
                    owner: Owner::Account(alice),
                    token,
                    amount: amount + fee,
                };
                assert_eq!(refused, back);
            }
        }
    }
    for token in [TokenId(0), TokenId(1)] {
        assert_eq!(ov.balance(&bob, token), 0);
    }
}

/// Alice removes her position and collects its fees to bob's wallet. Totals at or below a
/// token's fee are credited to alice, the owner, never to bob; totals above it go out as
/// withdrawals owned by alice, so a refusal gives them back to her, not to bob.
#[test]
fn fix_review_a_position_paid_to_another_wallet_stays_its_owners() {
    let (alice, bob) = (account(0), account(2));
    for (fee, credited) in [(u128::from(u64::MAX), true), (10, false)] {
        let (store, position) = owner_store(fee);
        let mut ov = Overlay::new(&store);
        let collect = CollectFeesArgs {
            caller: alice.owner,
            position,
            to: Destination::Wallet(bob),
        };
        let collected = collect_fees(&mut ov, &collect, deposit_commit()).unwrap();
        assert_owner_keeps(&ov, &collected.deliveries, credited);
        let remove = RemoveLiquidityArgs {
            caller: alice.owner,
            position,
            liquidity: None,
            amount0_min: 0,
            amount1_min: 0,
            to: Destination::Wallet(bob),
            deadline: None,
        };
        let removed = remove_liquidity(&mut ov, &remove, deposit_commit()).unwrap();
        assert_owner_keeps(&ov, &removed.deliveries, credited);
    }
}

/// Alice swaps from her DEX balance to bob's wallet: the output's withdrawal is alice's
/// record, so a ledger refusal gives `amount + fee` back to alice, not to bob.
#[test]
fn fix_review_a_swap_paid_to_another_wallet_is_refunded_to_the_payer() {
    let (store, _) = owner_store(10);
    let (route, args) = wallet_swap(&store);
    let (alice, bob) = (account(1), account(2));
    let mut ov = Overlay::new(&store);
    ov.add_balance(&alice, TokenId(0), 1_000).unwrap();
    let args = SwapArgs {
        source: Source::DexBalance,
        to: Destination::Wallet(bob),
        deposit: None,
        ..args
    };
    let swapped = swap(&mut ov, &route, &args, deposit_commit()).unwrap();
    let Delivery::Wallet {
        transfer,
        to,
        token,
        amount,
        fee,
    } = swapped.delivery
    else {
        panic!("{:?}", swapped.delivery);
    };
    assert_eq!(to, bob);
    let record = ov.transfer(transfer).unwrap();
    let back = crate::journal::Credit {
        owner: Owner::Account(alice),
        token,
        amount: amount + fee,
    };
    assert_eq!(record.closing_credit(false).unwrap(), Some(back));
}
