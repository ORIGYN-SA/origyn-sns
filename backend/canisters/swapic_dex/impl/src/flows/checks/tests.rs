use candid::{Nat, Principal};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
use swapic_dex_api_canister::create_pool::{CreatePoolArgs, CreatePoolError};
use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::{CommonError, LiquidityFailure, QuoteArgs, SwapFailure};
use swapic_dex_core::events::{DepositReceipt, Source};
use swapic_dex_core::ops::{self, Destination, LiquidityAmounts};
use swapic_dex_core::route::{self, RouteRequest};
use swapic_dex_core::store::{MemStore, StoreMut};
use swapic_dex_core::types::{
    Account, EventId, PauseSwitch, PoolId, PositionId, PositionState, TokenId, TokenInfo,
};

use super::*;
use crate::flows::testkit::{
    alice, amounts, approve_info, bob, dex_balance, exact_input, exact_output, key, market,
    open_args, path, pause_token, set_paused, to_dex, to_wallet, wallet, Market, FULL_RANGE,
    PRICE_ONE,
};
use crate::state::read_state;
use crate::testing::{ledger, token_info, user, DEX, START};
use crate::wire::nat_from_u256;

fn checked_swap(args: &SwapArgs) -> Result<CheckedSwap, Refusal<SwapFailure>> {
    read_state(|state| check_swap(&state.store, user(1), DEX, START, args))
}

fn refused<F>(failure: impl Into<F>) -> Result<(), Refusal<F>> {
    Err(Refusal::Failure(failure.into()))
}

fn amount_error<F>(argument: AmountArgument, problem: AmountProblem) -> Result<(), Refusal<F>> {
    Err(Refusal::Amount(AmountError { argument, problem }))
}

/// The refusal of a check, with its value dropped.
fn refusal_of<T, F>(result: Result<T, Refusal<F>>) -> Result<(), Refusal<F>> {
    result.map(|_| ())
}

fn validated(request: &RouteRequest) -> route::ValidatedRoute {
    read_state(|state| route::validate(request, &state.store)).unwrap()
}

fn too_large() -> Nat {
    Nat::from(MAX_SWAP_AMOUNT) + 1u8
}

fn past_u128() -> Nat {
    Nat::from(u128::MAX) + 1u8
}

/// What a wallet source deposits is never 0, on routes of every length: exact input's input
/// is refused at 0 (`AmountZero`) and an exact output's maximum input at 0
/// (`TooMuchRequested`); at 1 each passes and deposits 1.
#[test]
fn fix_review_no_swap_that_passes_its_checks_deposits_nothing() {
    let _market = market();
    let zero_maximum = SwapFailure::TooMuchRequested {
        amount_in: Nat::from(1u8),
        amount_in_maximum: Nat::from(0u8),
    };
    for ledgers in [&[1, 2][..], &[1, 2, 3], &[1, 2, 3, 4], &[1, 2, 3, 4, 5]] {
        let input = exact_input(ledgers, 0, 0, wallet(), to_dex());
        assert_eq!(
            refusal_of(checked_swap(&input)),
            amount_error(AmountArgument::AmountIn, AmountProblem::Zero)
        );
        let output = exact_output(ledgers, 10, 0, wallet(), to_dex());
        assert_eq!(
            refusal_of(checked_swap(&output)),
            refused(zero_maximum.clone())
        );
        for args in [
            exact_input(ledgers, 1, 0, wallet(), to_dex()),
            exact_output(ledgers, 10, 1, wallet(), to_dex()),
        ] {
            assert_eq!(checked_swap(&args).unwrap().deposit_amount(), 1);
        }
    }
}

#[test]
fn an_exact_input_swap_gives_the_core_arguments() {
    let Market { tokens, .. } = market();
    let args = exact_input(&[1, 2, 3], 1_000, 900, wallet(), to_wallet());
    let checked = checked_swap(&args).unwrap();
    let route = validated(&RouteRequest::ExactInput {
        token_in: ledger(1),
        path: vec![
            route::PathKey {
                intermediary_token: ledger(2),
                fee: 3_000,
            },
            route::PathKey {
                intermediary_token: ledger(3),
                fee: 3_000,
            },
        ],
    });
    assert_eq!(
        checked,
        CheckedSwap {
            route,
            ledger_in: ledger(1),
            ledger_out: ledger(3),
            args: ops::SwapArgs {
                from: alice(),
                source: Source::Wallet,
                to: Destination::Wallet(alice()),
                amount: 1_000,
                limit: 900,
                deadline: None,
                deposit: None,
            },
        }
    );
    assert_eq!(checked.deposit_amount(), 1_000);
    assert_eq!(
        (checked.route.token_in(), checked.route.token_out()),
        (tokens[0], tokens[2])
    );
}

#[test]
fn an_exact_output_swap_deposits_its_maximum_input() {
    let Market { tokens, .. } = market();
    let args = exact_output(&[1, 2, 3], 500, 700, dex_balance(), to_dex());
    let checked = checked_swap(&args).unwrap();
    assert_eq!(
        (checked.ledger_in, checked.ledger_out),
        (ledger(1), ledger(3))
    );
    assert_eq!(
        (checked.route.token_in(), checked.route.token_out()),
        (tokens[0], tokens[2])
    );
    assert_eq!((checked.args.amount, checked.args.limit), (500, 700));
    assert_eq!(checked.args.source, Source::DexBalance);
    assert_eq!(checked.args.to, Destination::DexBalance(alice()));
    assert_eq!(checked.deposit_amount(), 700);
}

#[test]
fn the_deadline_is_checked_before_the_switches() {
    let Market { env, .. } = market();
    set_paused(&env, PauseSwitch::Swaps, true);
    let mut args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    args.deadline = Some(START - 1);
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::DeadlinePassed {
            deadline: START - 1,
            now: START
        })
    );
    args.deadline = Some(START);
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::Paused(api::PauseSwitch::Swaps))
    );
}

#[test]
fn a_wallet_needs_its_switch_and_a_dex_balance_does_not() {
    let Market { env, .. } = market();
    let wallet_in = exact_input(&[1, 2], 1_000, 0, wallet(), to_dex());
    let wallet_out = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_wallet());
    let dex_only = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    set_paused(&env, PauseSwitch::Deposits, true);
    assert_eq!(
        refusal_of(checked_swap(&wallet_in)),
        refused(CommonError::Paused(api::PauseSwitch::Deposits))
    );
    assert!(checked_swap(&wallet_out).is_ok());
    set_paused(&env, PauseSwitch::Deposits, false);
    set_paused(&env, PauseSwitch::Withdrawals, true);
    assert_eq!(
        refusal_of(checked_swap(&wallet_out)),
        refused(CommonError::Paused(api::PauseSwitch::Withdrawals))
    );
    assert!(checked_swap(&wallet_in).is_ok());
    assert!(checked_swap(&dex_only).is_ok());
}

#[test]
fn a_paused_route_token_refuses_the_swap_before_its_amounts() {
    let Market { env, tokens, .. } = market();
    pause_token(&env, tokens[1], true);
    let args = exact_input(&[1, 2, 3], 0, 0, dex_balance(), to_dex());
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::TokenPaused { token: ledger(2) })
    );
    let args = exact_output(&[3, 2], 0, 0, dex_balance(), to_dex());
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::TokenPaused { token: ledger(2) })
    );
}

#[test]
fn hardening_64_an_amount_error_names_its_argument() {
    let _market = market();
    let cases = [
        (
            exact_input(&[1, 2], 0, 0, dex_balance(), to_dex()),
            AmountArgument::AmountIn,
            AmountProblem::Zero,
        ),
        (
            exact_output(&[1, 2], 0, 10, dex_balance(), to_dex()),
            AmountArgument::AmountOut,
            AmountProblem::Zero,
        ),
    ];
    for (args, argument, problem) in cases {
        assert_eq!(
            refusal_of(checked_swap(&args)),
            amount_error(argument, problem)
        );
    }
    let input = |amount_in: Nat, amount_out_minimum: Nat| SwapArgs {
        route: api::SwapRoute::ExactInput(api::ExactInputParams {
            token_in: ledger(1),
            path: path(&[2]),
            amount_in,
            amount_out_minimum,
        }),
        ..exact_input(&[1, 2], 1, 0, dex_balance(), to_dex())
    };
    let output = |amount_out: Nat, amount_in_maximum: Nat| SwapArgs {
        route: api::SwapRoute::ExactOutput(api::ExactOutputParams {
            token_out: ledger(2),
            path: path(&[1]),
            amount_out,
            amount_in_maximum,
        }),
        ..exact_output(&[1, 2], 1, 1, dex_balance(), to_dex())
    };
    let max = || Nat::from(MAX_SWAP_AMOUNT);
    let one = || Nat::from(1u8);
    let cases = [
        (input(too_large(), one()), AmountArgument::AmountIn),
        (input(max(), past_u128()), AmountArgument::AmountOutMinimum),
        (output(too_large(), one()), AmountArgument::AmountOut),
        (output(one(), too_large()), AmountArgument::AmountInMaximum),
    ];
    for (args, argument) in cases {
        assert_eq!(
            refusal_of(checked_swap(&args)),
            amount_error(argument, AmountProblem::TooLarge)
        );
    }
    assert!(
        checked_swap(&input(max(), max())).is_ok(),
        "i128::MAX is still an amount"
    );
}

#[test]
fn a_refusal_names_no_argument_in_the_reply() {
    let zero: Refusal<SwapFailure> = Refusal::Amount(AmountError {
        argument: AmountArgument::Amount1Min,
        problem: AmountProblem::Zero,
    });
    let large: Refusal<LiquidityFailure> = Refusal::Amount(AmountError {
        argument: AmountArgument::Liquidity,
        problem: AmountProblem::TooLarge,
    });
    let other: Refusal<SwapFailure> = SwapFailure::EmptyPath.into();
    assert_eq!(zero.into_failure(), SwapFailure::AmountZero);
    assert_eq!(large.into_failure(), LiquidityFailure::AmountTooLarge);
    assert_eq!(other.into_failure(), SwapFailure::EmptyPath);
}

#[test]
fn a_subaccount_that_is_not_32_bytes_is_refused() {
    let _market = market();
    let short = Some(vec![1; 31]);
    let from = api::Source::Wallet {
        subaccount: short.clone(),
    };
    let args = exact_input(&[1, 2], 1_000, 0, from, to_dex());
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::InvalidSubaccount)
    );
    let to = api::Destination::Wallet {
        account: Some(api::Account {
            owner: user(2),
            subaccount: short,
        }),
    };
    let args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to);
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(CommonError::InvalidSubaccount)
    );
}

#[test]
fn the_destination_defaults_to_the_paying_account() {
    let _market = market();
    let from = api::Source::DexBalance {
        subaccount: Some(vec![7; 32]),
    };
    let checked = checked_swap(&exact_input(&[1, 2], 1_000, 0, from, to_dex())).unwrap();
    let own = Account::new(user(1), Some([7; 32]));
    assert_eq!(checked.args.from, own);
    assert_eq!(checked.args.to, Destination::DexBalance(own));
    let to = api::Destination::Wallet {
        account: Some(api::Account {
            owner: user(2),
            subaccount: None,
        }),
    };
    let checked = checked_swap(&exact_input(&[1, 2], 1_000, 0, dex_balance(), to)).unwrap();
    assert_eq!(checked.args.to, Destination::Wallet(bob()));
}

#[test]
fn a_destination_no_one_can_use_is_refused() {
    let Market { env, .. } = market();
    let minting = Account::new(user(9), None);
    approve_info(
        &env,
        TokenInfo {
            minting_account: Some(minting),
            ..token_info(ledger(6))
        },
    );
    let owners = [
        (Principal::anonymous(), &[1, 2][..]),
        (DEX, &[1, 2][..]),
        (user(9), &[5, 6][..]),
    ];
    for (owner, ledgers) in owners {
        let account = api::Account {
            owner,
            subaccount: None,
        };
        for to in [
            api::Destination::Wallet {
                account: Some(account.clone()),
            },
            api::Destination::DexBalance {
                account: Some(account.clone()),
            },
        ] {
            let args = exact_input(ledgers, 1_000, 0, dex_balance(), to);
            assert_eq!(
                refusal_of(checked_swap(&args)),
                refused(CommonError::RecipientNotAllowed {
                    recipient: account.clone()
                }),
                "{owner}"
            );
        }
    }
}

#[test]
fn route_errors_come_after_every_other_check() {
    let Market { env, .. } = market();
    approve_info(&env, token_info(ledger(7)));
    let cases = [
        (
            exact_input(&[1], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::EmptyPath,
        ),
        (
            exact_input(&[1, 2, 3, 4, 5, 1], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::PathTooLong { max: 4, len: 5 },
        ),
        (
            exact_input(&[1, 8], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::TokenNotApproved { token: ledger(8) },
        ),
        (
            exact_input(&[1, 2, 1], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::RepeatedToken { token: ledger(1) },
        ),
        (
            exact_input(&[2, 7], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::PoolNotInitialized { pool: key(2, 7) },
        ),
        (
            exact_output(&[7, 2], 1_000, 0, dex_balance(), to_dex()),
            SwapFailure::PoolNotInitialized { pool: key(2, 7) },
        ),
    ];
    for (args, failure) in cases {
        assert_eq!(
            refusal_of(checked_swap(&args)),
            refused(failure.clone()),
            "{failure:?}"
        );
    }
    let mut args = exact_input(&[1, 2], 1_000, 0, dex_balance(), to_dex());
    let api::SwapRoute::ExactInput(params) = &mut args.route else {
        unreachable!()
    };
    params.path[0].fee = 42;
    assert_eq!(
        refusal_of(checked_swap(&args)),
        refused(SwapFailure::FeeTierNotFound { fee: 42 })
    );
}

fn checked_quote(args: &QuoteArgs) -> Result<CheckedQuote, Refusal<SwapFailure>> {
    read_state(|state| check_quote(&state.store, args))
}

fn quote_in(ledgers: &[u8], amount_in: Nat) -> QuoteArgs {
    let (first, rest) = ledgers.split_first().unwrap();
    QuoteArgs::ExactInput {
        token_in: ledger(*first),
        path: path(rest),
        amount_in,
    }
}

fn quote_out(ledgers: &[u8], amount_out: Nat) -> QuoteArgs {
    let (last, rest) = ledgers.split_last().unwrap();
    QuoteArgs::ExactOutput {
        token_out: ledger(*last),
        path: path(rest),
        amount_out,
    }
}

#[test]
fn a_quote_is_checked_as_a_swap_of_its_route() {
    let Market { env, tokens, .. } = market();
    let checked = checked_quote(&quote_in(&[1, 2, 3], Nat::from(500u16))).unwrap();
    assert_eq!(checked.amount, 500);
    assert_eq!(checked.route.tokens(), &tokens[..3]);
    let checked = checked_quote(&quote_out(&[3, 2], Nat::from(400u16))).unwrap();
    assert_eq!(checked.amount, 400);
    assert_eq!(checked.route.tokens(), &[tokens[2], tokens[1]]);
    assert_eq!(
        refusal_of(checked_quote(&quote_in(&[1, 2], Nat::from(0u8)))),
        amount_error(AmountArgument::AmountIn, AmountProblem::Zero)
    );
    assert_eq!(
        refusal_of(checked_quote(&quote_out(&[1, 2], too_large()))),
        amount_error(AmountArgument::AmountOut, AmountProblem::TooLarge)
    );
    assert_eq!(
        refusal_of(checked_quote(&quote_in(&[1], Nat::from(5u8)))),
        refused(SwapFailure::EmptyPath)
    );
    pause_token(&env, tokens[2], true);
    assert_eq!(
        refusal_of(checked_quote(&quote_in(&[1, 2, 3], Nat::from(0u8)))),
        refused(CommonError::TokenPaused { token: ledger(3) })
    );
    set_paused(&env, PauseSwitch::Swaps, true);
    assert_eq!(
        refusal_of(checked_quote(&quote_in(&[1, 2], Nat::from(5u8)))),
        refused(CommonError::Paused(api::PauseSwitch::Swaps))
    );
}

#[test]
fn a_price_past_256_bits_is_an_invalid_price() {
    let huge = Nat(candid::Nat::from(1u8).0 << 256u32);
    let args = CreatePoolArgs {
        pool: key(1, 2),
        sqrt_price_x96: huge.clone(),
    };
    assert_eq!(
        check_create_pool(&args),
        Err(CreatePoolError::InvalidSqrtPrice {
            sqrt_price_x96: huge
        })
    );
    let args = CreatePoolArgs {
        pool: key(2, 1),
        sqrt_price_x96: nat_from_u256(PRICE_ONE),
    };
    assert_eq!(
        check_create_pool(&args),
        Ok(ops::CreatePoolArgs {
            token0: ledger(2),
            token1: ledger(1),
            fee: 3_000,
            sqrt_price_x96: PRICE_ONE,
        }),
        "the key's order is the core operation's to check"
    );
}

fn checked_open(
    args: &api::open_position::OpenPositionArgs,
) -> Result<CheckedLiquidity, Refusal<LiquidityFailure>> {
    read_state(|state| check_open_position(&state.store, user(1), START, args))
}

#[test]
fn an_open_position_gives_the_core_arguments_and_the_pool_tokens() {
    let Market { tokens, .. } = market();
    let args = open_args((2, 3), 100, 200, wallet());
    let checked = checked_open(&args).unwrap();
    let pool =
        read_state(|state| ops::pool_for_key(&state.store, ledger(2), ledger(3), 3_000).unwrap());
    let core = ops::OpenPositionArgs {
        owner: alice(),
        source: Source::Wallet,
        pool,
        tick_lower: FULL_RANGE.0,
        tick_upper: FULL_RANGE.1,
        amounts: LiquidityAmounts {
            amount0_desired: 100,
            amount1_desired: 200,
            amount0_min: 0,
            amount1_min: 0,
        },
        deadline: None,
        deposits: [None, None],
    };
    assert_eq!(
        checked,
        CheckedLiquidity {
            add: CheckedAdd::Open(core),
            tokens: [(tokens[1], ledger(2)), (tokens[2], ledger(3))],
        }
    );
    assert_eq!(checked.add.source(), Source::Wallet);
    assert_eq!(checked.add.from(), alice());
    assert_eq!(checked.add.amounts(), core.amounts);
    let receipt = provisional_receipt(tokens[1], alice(), 100);
    assert_eq!(
        receipt,
        DepositReceipt {
            token: tokens[1],
            from: alice(),
            amount: 100,
            memo: [0; 16],
            block_index: 0,
        }
    );
    assert_eq!(
        checked.add.with_deposits([Some(receipt), None]),
        CheckedAdd::Open(ops::OpenPositionArgs {
            deposits: [Some(receipt), None],
            ..core
        })
    );
}

#[test]
fn an_open_position_is_checked_in_order() {
    let Market { env, tokens, .. } = market();
    let mut args = open_args((1, 2), 100, 100, wallet());
    args.deadline = Some(START - 1);
    assert_eq!(
        refusal_of(checked_open(&args)),
        refused(CommonError::DeadlinePassed {
            deadline: START - 1,
            now: START
        })
    );
    args.deadline = None;
    set_paused(&env, PauseSwitch::AddLiquidity, true);
    assert_eq!(
        refusal_of(checked_open(&args)),
        refused(CommonError::Paused(api::PauseSwitch::AddLiquidity))
    );
    set_paused(&env, PauseSwitch::AddLiquidity, false);
    let keys = [
        (
            key(2, 1),
            LiquidityFailure::PoolNotInitialized { pool: key(2, 1) },
        ),
        (
            key(1, 3),
            LiquidityFailure::PoolNotInitialized { pool: key(1, 3) },
        ),
        (
            key(1, 8),
            LiquidityFailure::TokenNotApproved { token: ledger(8) },
        ),
        (
            api::PoolKey {
                fee: 42,
                ..key(1, 2)
            },
            LiquidityFailure::PoolNotInitialized {
                pool: api::PoolKey {
                    fee: 42,
                    ..key(1, 2)
                },
            },
        ),
    ];
    for (pool, failure) in keys {
        let args = api::open_position::OpenPositionArgs {
            pool,
            ..args.clone()
        };
        assert_eq!(refusal_of(checked_open(&args)), refused(failure));
    }
    pause_token(&env, tokens[1], true);
    assert_eq!(
        refusal_of(checked_open(&args)),
        refused(CommonError::TokenPaused { token: ledger(2) })
    );
    pause_token(&env, tokens[1], false);
    set_paused(&env, PauseSwitch::Deposits, true);
    assert_eq!(
        refusal_of(checked_open(&args)),
        refused(CommonError::Paused(api::PauseSwitch::Deposits))
    );
    let from_balance = open_args((1, 2), 100, 100, dex_balance());
    assert!(checked_open(&from_balance).is_ok());
    let ticks = [
        (
            (-60, -120),
            LiquidityFailure::TicksMisordered {
                tick_lower: -60,
                tick_upper: -120,
            },
        ),
        (
            (-887_280, 60),
            LiquidityFailure::TickLowerOutOfBounds {
                tick_lower: -887_280,
            },
        ),
        (
            (-60, 887_280),
            LiquidityFailure::TickUpperOutOfBounds {
                tick_upper: 887_280,
            },
        ),
        (
            (-61, 60),
            LiquidityFailure::TickMisaligned {
                tick: -61,
                tick_spacing: 60,
            },
        ),
    ];
    for ((tick_lower, tick_upper), failure) in ticks {
        let args = api::open_position::OpenPositionArgs {
            tick_lower,
            tick_upper,
            ..from_balance.clone()
        };
        assert_eq!(refusal_of(checked_open(&args)), refused(failure));
    }
    let mut args = from_balance.clone();
    args.amounts.amount1_min = past_u128();
    assert_eq!(
        refusal_of(checked_open(&args)),
        amount_error(AmountArgument::Amount1Min, AmountProblem::TooLarge)
    );
    let args = api::open_position::OpenPositionArgs {
        from: api::Source::DexBalance {
            subaccount: Some(vec![0; 33]),
        },
        ..from_balance
    };
    assert_eq!(
        refusal_of(checked_open(&args)),
        refused(CommonError::InvalidSubaccount)
    );
}

/// A change to liquidity amounts.
type AmountsChange = fn(&mut api::LiquidityAmounts);

#[test]
fn every_liquidity_amount_names_its_argument() {
    let _market = market();
    let base = open_args((1, 2), 100, 100, dex_balance());
    let cases: [(AmountsChange, AmountArgument); 4] = [
        (
            |a| a.amount0_desired = past_u128(),
            AmountArgument::Amount0Desired,
        ),
        (
            |a| a.amount1_desired = past_u128(),
            AmountArgument::Amount1Desired,
        ),
        (|a| a.amount0_min = past_u128(), AmountArgument::Amount0Min),
        (|a| a.amount1_min = past_u128(), AmountArgument::Amount1Min),
    ];
    for (change, argument) in cases {
        let mut args = base.clone();
        change(&mut args.amounts);
        assert_eq!(
            refusal_of(checked_open(&args)),
            amount_error(argument, AmountProblem::TooLarge)
        );
    }
    // Liquidity amounts stop at i128::MAX, as swap amounts do.
    let mut args = base.clone();
    args.amounts = amounts(MAX_SWAP_AMOUNT, MAX_SWAP_AMOUNT);
    assert!(checked_open(&args).is_ok(), "i128::MAX is still an amount");
    let cases: [(AmountsChange, AmountArgument); 4] = [
        (
            |a| a.amount0_desired = too_large(),
            AmountArgument::Amount0Desired,
        ),
        (
            |a| a.amount1_desired = too_large(),
            AmountArgument::Amount1Desired,
        ),
        (|a| a.amount0_min = too_large(), AmountArgument::Amount0Min),
        (|a| a.amount1_min = too_large(), AmountArgument::Amount1Min),
    ];
    for (change, argument) in cases {
        let mut args = base.clone();
        change(&mut args.amounts);
        assert_eq!(
            refusal_of(checked_open(&args)),
            amount_error(argument, AmountProblem::TooLarge)
        );
    }
}

fn checked_add(args: &AddLiquidityArgs) -> Result<CheckedLiquidity, Refusal<LiquidityFailure>> {
    read_state(|state| check_add_liquidity(&state.store, user(2), START, args))
}

fn add_args(position_id: u64, from: api::Source) -> AddLiquidityArgs {
    AddLiquidityArgs {
        position_id,
        amounts: amounts(10, 10),
        from,
        deadline: None,
    }
}

#[test]
fn any_account_of_the_owner_may_add_to_a_position() {
    let Market { env, tokens, .. } = market();
    // The market's first position is bob's, in the pool of ledger(1) and ledger(2).
    let from = api::Source::Wallet {
        subaccount: Some(vec![3; 32]),
    };
    let checked = checked_add(&add_args(0, from)).unwrap();
    assert_eq!(
        checked,
        CheckedLiquidity {
            add: CheckedAdd::Add(ops::AddLiquidityArgs {
                from: Account::new(user(2), Some([3; 32])),
                source: Source::Wallet,
                position: PositionId(0),
                amounts: LiquidityAmounts {
                    amount0_desired: 10,
                    amount1_desired: 10,
                    amount0_min: 0,
                    amount1_min: 0,
                },
                deadline: None,
                deposits: [None, None],
            }),
            tokens: [(tokens[0], ledger(1)), (tokens[1], ledger(2))],
        }
    );
    assert_eq!(checked.add.source(), Source::Wallet);
    assert_eq!(checked.add.from(), Account::new(user(2), Some([3; 32])));
    assert_eq!(checked.add.amounts().amount0_desired, 10);
    let receipt = provisional_receipt(tokens[0], bob(), 10);
    assert!(matches!(
        checked.add.with_deposits([None, Some(receipt)]),
        CheckedAdd::Add(ops::AddLiquidityArgs { deposits: [None, Some(r)], .. }) if r == receipt
    ));
    let mut args = add_args(0, wallet());
    args.deadline = Some(START - 1);
    assert_eq!(
        refusal_of(checked_add(&args)),
        refused(CommonError::DeadlinePassed {
            deadline: START - 1,
            now: START
        })
    );
    let args = add_args(9, wallet());
    assert_eq!(
        refusal_of(checked_add(&args)),
        refused(LiquidityFailure::PositionNotFound { position_id: 9 })
    );
    let args = add_args(0, wallet());
    let by_alice = read_state(|state| check_add_liquidity(&state.store, user(1), START, &args));
    assert_eq!(
        refusal_of(by_alice),
        refused(LiquidityFailure::NotOwner {
            position_id: 0,
            owner: api::Account {
                owner: user(2),
                subaccount: None
            },
        })
    );
    pause_token(&env, tokens[0], true);
    assert_eq!(
        refusal_of(checked_add(&args)),
        refused(CommonError::TokenPaused { token: ledger(1) })
    );
    pause_token(&env, tokens[0], false);
    set_paused(&env, PauseSwitch::Deposits, true);
    assert_eq!(
        refusal_of(checked_add(&args)),
        refused(CommonError::Paused(api::PauseSwitch::Deposits))
    );
    let mut args = add_args(0, dex_balance());
    args.amounts.amount0_min = past_u128();
    assert_eq!(
        refusal_of(checked_add(&args)),
        amount_error(AmountArgument::Amount0Min, AmountProblem::TooLarge)
    );
    let args = add_args(
        0,
        api::Source::DexBalance {
            subaccount: Some(Vec::new()),
        },
    );
    assert_eq!(
        refusal_of(checked_add(&args)),
        refused(CommonError::InvalidSubaccount)
    );
    set_paused(&env, PauseSwitch::AddLiquidity, true);
    assert_eq!(
        refusal_of(checked_add(&add_args(0, dex_balance()))),
        refused(CommonError::Paused(api::PauseSwitch::AddLiquidity))
    );
}

fn remove_args(liquidity: Option<u128>, to: api::Destination) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        position_id: 0,
        liquidity: liquidity.map(Nat::from),
        amount0_min: Nat::from(1u8),
        amount1_min: Nat::from(2u8),
        to,
        deadline: None,
    }
}

fn checked_remove(
    args: &RemoveLiquidityArgs,
) -> Result<ops::RemoveLiquidityArgs, Refusal<LiquidityFailure>> {
    read_state(|state| check_remove_liquidity(&state.store, user(2), DEX, START, args))
}

fn owned_liquidity() -> u128 {
    read_state(|state| state.store.position(PositionId(0)))
        .unwrap()
        .liquidity
}

#[test]
fn a_removal_is_checked_against_the_position() {
    let Market { env, tokens, .. } = market();
    assert_eq!(
        checked_remove(&remove_args(None, to_wallet())),
        Ok(ops::RemoveLiquidityArgs {
            caller: user(2),
            position: PositionId(0),
            liquidity: None,
            amount0_min: 1,
            amount1_min: 2,
            to: Destination::Wallet(bob()),
            deadline: None,
        })
    );
    let owned = owned_liquidity();
    let checked = checked_remove(&remove_args(Some(owned), to_dex())).unwrap();
    assert_eq!(checked.liquidity, Some(owned));
    assert_eq!(checked.to, Destination::DexBalance(bob()));
    assert_eq!(
        refusal_of(checked_remove(&remove_args(Some(0), to_dex()))),
        amount_error(AmountArgument::Liquidity, AmountProblem::Zero)
    );
    assert_eq!(
        refusal_of(checked_remove(&remove_args(Some(owned + 1), to_dex()))),
        refused(LiquidityFailure::LiquidityAboveOwned {
            liquidity: Nat::from(owned + 1),
            owned: Nat::from(owned),
        })
    );
    let mut args = remove_args(None, to_dex());
    args.liquidity = Some(past_u128());
    assert_eq!(
        refusal_of(checked_remove(&args)),
        amount_error(AmountArgument::Liquidity, AmountProblem::TooLarge)
    );
    let mut args = remove_args(None, to_dex());
    args.amount0_min = past_u128();
    assert_eq!(
        refusal_of(checked_remove(&args)),
        amount_error(AmountArgument::Amount0Min, AmountProblem::TooLarge)
    );
    let mut args = remove_args(None, to_dex());
    args.amount1_min = past_u128();
    assert_eq!(
        refusal_of(checked_remove(&args)),
        amount_error(AmountArgument::Amount1Min, AmountProblem::TooLarge)
    );
    let to_dex_itself = api::Destination::Wallet {
        account: Some(api::Account {
            owner: DEX,
            subaccount: None,
        }),
    };
    assert_eq!(
        refusal_of(checked_remove(&remove_args(None, to_dex_itself))),
        refused(CommonError::RecipientNotAllowed {
            recipient: api::Account {
                owner: DEX,
                subaccount: None
            }
        })
    );
    let mut args = remove_args(None, to_dex());
    args.deadline = Some(START - 1);
    assert_eq!(
        refusal_of(checked_remove(&args)),
        refused(CommonError::DeadlinePassed {
            deadline: START - 1,
            now: START
        })
    );
    let by_alice = read_state(|state| {
        check_remove_liquidity(
            &state.store,
            user(1),
            DEX,
            START,
            &remove_args(None, to_dex()),
        )
    });
    assert!(matches!(
        refusal_of(by_alice),
        Err(Refusal::Failure(LiquidityFailure::NotOwner {
            position_id: 0,
            ..
        }))
    ));
    pause_token(&env, tokens[1], true);
    assert_eq!(
        refusal_of(checked_remove(&remove_args(None, to_dex()))),
        refused(CommonError::TokenPaused { token: ledger(2) })
    );
    set_paused(&env, PauseSwitch::Withdrawals, true);
    assert_eq!(
        refusal_of(checked_remove(&remove_args(None, to_wallet()))),
        refused(CommonError::Paused(api::PauseSwitch::Withdrawals))
    );
    set_paused(&env, PauseSwitch::RemoveLiquidity, true);
    assert_eq!(
        refusal_of(checked_remove(&remove_args(None, to_dex()))),
        refused(CommonError::Paused(api::PauseSwitch::RemoveLiquidity))
    );
}

fn checked_collect(
    to: api::Destination,
) -> Result<ops::CollectFeesArgs, Refusal<LiquidityFailure>> {
    let args = CollectFeesArgs { position_id: 0, to };
    read_state(|state| check_collect_fees(&state.store, user(2), DEX, &args))
}

#[test]
fn a_collection_is_checked_against_the_position() {
    let Market { env, .. } = market();
    assert_eq!(
        checked_collect(to_wallet()),
        Ok(ops::CollectFeesArgs {
            caller: user(2),
            position: PositionId(0),
            to: Destination::Wallet(bob()),
        })
    );
    let anonymous = api::Destination::DexBalance {
        account: Some(api::Account {
            owner: Principal::anonymous(),
            subaccount: None,
        }),
    };
    assert!(matches!(
        refusal_of(checked_collect(anonymous)),
        Err(Refusal::Failure(
            LiquidityFailure::RecipientNotAllowed { .. }
        ))
    ));
    let args = CollectFeesArgs {
        position_id: 7,
        to: to_dex(),
    };
    assert_eq!(
        refusal_of(read_state(|state| check_collect_fees(
            &state.store,
            user(2),
            DEX,
            &args
        ))),
        refused(LiquidityFailure::PositionNotFound { position_id: 7 })
    );
    set_paused(&env, PauseSwitch::RemoveLiquidity, true);
    assert_eq!(
        refusal_of(checked_collect(to_dex())),
        refused(CommonError::Paused(api::PauseSwitch::RemoveLiquidity))
    );
}

/// A store whose position 0 of `alice()` is in pool 0, and whose pool 0, when written,
/// holds the tokens 0 and 1; token rows are written only for `tokens`.
fn broken_store(pool: bool, tokens: &[u32]) -> MemStore {
    let mut store = MemStore::default();
    store.write_position(
        PositionId(0),
        Some(PositionState {
            owner: alice(),
            pool: PoolId(0),
            tick_lower: -60,
            tick_upper: 60,
            liquidity: 1,
            fee_growth_inside0_last_x128: Default::default(),
            fee_growth_inside1_last_x128: Default::default(),
            tokens_owed0: 0,
            tokens_owed1: 0,
        }),
    );
    if pool {
        let state = swapic_dex_core::types::PoolState {
            token0: TokenId(0),
            token1: TokenId(1),
            fee: swapic_dex_core::types::Fee::new(3_000).unwrap(),
            tick_spacing: swapic_dex_core::types::TickSpacing::new(60).unwrap(),
            sqrt_price_x96: PRICE_ONE,
            tick: 0,
            liquidity: 1,
            fee_growth_global0_x128: Default::default(),
            fee_growth_global1_x128: Default::default(),
            reserve0: 1,
            reserve1: 1,
            created_event: EventId(0),
        };
        store.write_pool(PoolId(0), state);
    }
    for token in tokens {
        store.write_token(TokenId(*token), token_info(ledger(10 + *token as u8)));
    }
    store
}

#[test]
fn a_position_whose_rows_are_missing_is_an_internal_error() {
    for (pool, tokens) in [(false, &[0, 1][..]), (true, &[1][..]), (true, &[0][..])] {
        let store = broken_store(pool, tokens);
        let args = add_args(0, dex_balance());
        let refusal = refusal_of(check_add_liquidity(&store, user(1), START, &args));
        assert!(
            matches!(
                refusal,
                Err(Refusal::Failure(LiquidityFailure::InternalError { .. }))
            ),
            "{refusal:?}"
        );
    }
    let store = broken_store(true, &[0, 1]);
    assert!(check_add_liquidity(&store, user(1), START, &add_args(0, dex_balance())).is_ok());
}
