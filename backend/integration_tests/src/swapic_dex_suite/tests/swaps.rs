//! Swaps through the DEX's pools: one to four hops, exact input and exact output, from a DEX
//! balance or a wallet to a DEX balance or a wallet. A failing swap sent by ingress is refused
//! by the door before any deposit, for free. Called by a canister, which never meets the door,
//! from a DEX balance every refusal comes before anything moves, and from a wallet the deadline
//! and the pauses are refused before the deposit and the rest after it; a deposit that cannot
//! be used goes back, and dust at or below the fee stays in the DEX balance; the protocol fees
//! swaps accrue go out by a CollectProtocolFees proposal.
//! findings.rs holds the rest of the list: leftovers of an exact output (hardening
//! 65), the minimum on what lands (66), pending and failed withdrawals of the output (73), a
//! price that moves during the deposit (finding n1) and the tick ladder (finding 17).

use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::swap::{SwapArgs, SwapError, SwapOk};
use swapic_dex_api_canister::{
    Credit, Delivery, Limits, QuoteArgs, SettingsAction, SwapFailure, TreasuryAction, Withdrawal,
    WithdrawalStatus,
};
use swapic_dex_core::events::{EventKind, RefundReason, Source as PaidFrom};
use swapic_dex_core::journal::Purpose;

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, default_limits, sub, user, wire, with_custody, with_custody_limits, CustodyEnv,
    Token, FAKE_FEE, REAL_FEE,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;
use crate::swapic_dex_suite::setup::gate::{
    canister_payer, door_refused, would_fail, CanisterPayer, WOULD_FAIL,
};
use crate::swapic_dex_suite::setup::governance::assert_executed;
use crate::swapic_dex_suite::setup::trading::{
    core_account, exact_input, exact_output, from_dex, from_wallet, nat, path, provider, quote_of,
    raw, reserve, swap_args, to_dex, to_wallet, Pool, DEPTH, FEE_MEDIUM,
};

/// One swap of the table: its mode, where it is paid from and where its output goes.
#[derive(Clone, Copy, Debug)]
struct Case {
    exact_output: bool,
    from_wallet: bool,
    to_wallet: bool,
}

/// Every balance one swap can move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Books {
    payer_wallet: u128,
    payer_balance: u128,
    recipient_wallet: u128,
    recipient_balance: u128,
    dex_in: u128,
    dex_out: u128,
    reserve_in: u128,
    reserve_out: u128,
}

fn books(
    c: &CustodyEnv,
    pool: &Pool,
    (token_in, token_out): (Token, Token),
    payer: Account,
    recipient: Account,
) -> Books {
    let view = c.pool_view(pool);
    Books {
        payer_wallet: c.wallet(token_in, payer),
        payer_balance: c.balance(payer, token_in),
        recipient_wallet: c.wallet(token_out, recipient),
        recipient_balance: c.balance(recipient, token_out),
        dex_in: c.dex_wallet(token_in),
        dex_out: c.dex_wallet(token_out),
        reserve_in: reserve(&view, token_in),
        reserve_out: reserve(&view, token_out),
    }
}

/// Runs one swap of the table from `payer` to `recipient` and checks every balance it moves
/// against the quote taken just before it.
fn run_case(c: &CustodyEnv, pool: &Pool, payer: Account, recipient: Account, case: Case) {
    let (token_in, token_out) = (pool.token0, pool.token1);
    let fee_out = if case.to_wallet { token_out.fee } else { 0 };
    // What the route takes (`used`), makes (`made`) and what the payer puts up (`paid`).
    let (route, used, made, paid) = if case.exact_output {
        let landed = 500_000;
        let quoted = c.quote(&QuoteArgs::ExactOutput {
            token_out: token_out.ledger,
            path: path(&[(token_in, pool.fee())]),
            amount_out: nat(landed + fee_out),
        });
        let used = raw(&quoted.expect("the quote failed").amount_in);
        let maximum = used + 3 * token_in.fee;
        let route = exact_output(token_out, &[(token_in, pool.fee())], landed, maximum);
        (route, used, landed + fee_out, maximum)
    } else {
        let amount_in = 1_000_000;
        let route = exact_input(token_in, &[(token_out, pool.fee())], amount_in, 0);
        let made = raw(&c
            .quote(&quote_of(&route))
            .expect("the quote failed")
            .amount_out);
        let route = exact_input(
            token_in,
            &[(token_out, pool.fee())],
            amount_in,
            made - fee_out,
        );
        (route, amount_in, made, amount_in)
    };
    let landed = made - fee_out;
    let from = if case.from_wallet {
        c.ready_to_deposit(token_in, payer, paid);
        from_wallet(payer)
    } else {
        c.deposit_ok(token_in, payer, paid);
        from_dex(payer)
    };
    let to = if case.to_wallet {
        to_wallet(recipient)
    } else {
        to_dex(recipient)
    };
    let tokens = (token_in, token_out);
    let before = books(c, pool, tokens, payer, recipient);

    let ok = c
        .swap(payer.owner, &swap_args(route, from, to))
        .unwrap_or_else(|error| panic!("{case:?}: {error:?}"));

    let after = books(c, pool, tokens, payer, recipient);
    assert_eq!(raw(&ok.amount_in), used, "{case:?}");
    assert_eq!(raw(&ok.amount_out), landed, "{case:?}");
    // An exact output paid from a wallet sends the unused input back, less its fee.
    let unused = paid - used;
    let refund = (case.exact_output && case.from_wallet).then(|| unused - token_in.fee);
    let expected = Books {
        payer_wallet: match case.from_wallet {
            true => before.payer_wallet - paid - token_in.fee + refund.unwrap_or(0),
            false => before.payer_wallet,
        },
        payer_balance: match case.from_wallet {
            true => before.payer_balance,
            false => before.payer_balance - used,
        },
        recipient_wallet: before.recipient_wallet + if case.to_wallet { landed } else { 0 },
        recipient_balance: before.recipient_balance + if case.to_wallet { 0 } else { landed },
        dex_in: before.dex_in + if case.from_wallet { used } else { 0 },
        dex_out: before.dex_out - if case.to_wallet { made } else { 0 },
        reserve_in: before.reserve_in + used,
        reserve_out: before.reserve_out - made,
    };
    assert_eq!(after, expected, "{case:?}");

    let delivery = match case.to_wallet {
        true => Delivery::Wallet(Withdrawal {
            transfer_id: withdrawal_id(&ok.delivery),
            to: wire(recipient),
            token: token_out.ledger,
            amount: nat(landed),
            fee: nat(token_out.fee),
            status: completed(&ok.delivery),
        }),
        false => Delivery::DexBalance(Credit {
            account: wire(recipient),
            token: token_out.ledger,
            amount: nat(landed),
            balance_after: nat(after.recipient_balance),
        }),
    };
    assert_eq!(ok.delivery, delivery, "{case:?}");
    match (&ok.refund, refund) {
        (None, None) => {}
        (Some(Delivery::Wallet(sent)), Some(amount)) => {
            assert_eq!(sent.to, wire(payer));
            assert_eq!(sent.amount, nat(amount));
            assert_eq!(sent.fee, nat(token_in.fee));
            assert!(matches!(sent.status, WithdrawalStatus::Completed { .. }));
        }
        other => panic!("{case:?}: unexpected refund {other:?}"),
    }
    let swapped = c.picked_since(ok.event_id, |kind| match kind {
        EventKind::Swapped(swapped) => Some(swapped),
        _ => None,
    });
    let swapped = &swapped[0];
    assert_eq!(swapped.from, core_account(payer));
    let deposit = swapped.deposit.as_ref();
    if case.from_wallet {
        assert_eq!(swapped.source, PaidFrom::Wallet);
        let deposit = deposit.expect("a wallet swap names its deposit");
        assert_eq!((deposit.from, deposit.amount), (core_account(payer), paid));
    } else {
        assert_eq!((swapped.source, deposit), (PaidFrom::DexBalance, None));
    }
}

fn withdrawal_id(delivery: &Delivery) -> u64 {
    match delivery {
        Delivery::Wallet(withdrawal) => withdrawal.transfer_id,
        other => panic!("not a withdrawal: {other:?}"),
    }
}

fn completed(delivery: &Delivery) -> WithdrawalStatus {
    match delivery {
        Delivery::Wallet(withdrawal) => {
            assert!(
                matches!(withdrawal.status, WithdrawalStatus::Completed { .. }),
                "{withdrawal:?}"
            );
            withdrawal.status.clone()
        }
        other => panic!("not a withdrawal: {other:?}"),
    }
}

#[test]
fn a_swap_runs_from_every_source_to_every_destination_in_both_modes() {
    with_custody(|c| {
        // The real ICRC ledger and a fake one, so the two fees differ.
        let pool = c.liquid_pool(c.icrc, c.fake, FEE_MEDIUM);
        let payer = sub(user(1), 4);
        for exact_output in [false, true] {
            for from_wallet in [false, true] {
                for to_wallet in [false, true] {
                    let case = Case {
                        exact_output,
                        from_wallet,
                        to_wallet,
                    };
                    run_case(c, &pool, payer, bob(), case);
                }
            }
        }
    });
}

#[test]
fn routes_of_one_to_four_hops_swap_as_quoted_in_both_modes() {
    with_custody(|c| {
        let tokens = [
            c.icrc,
            c.fake,
            c.fake_other,
            c.add_fake(FAKE_FEE),
            c.add_fake(FAKE_FEE),
        ];
        for pair in tokens.windows(2) {
            c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
        }
        let first = tokens[0];
        c.deposit_ok(first, alice(), 100_000_000);
        for hops in 1..=4 {
            let outputs: Vec<(Token, u32)> = tokens[1..=hops]
                .iter()
                .map(|token| (*token, FEE_MEDIUM))
                .collect();
            let inputs: Vec<(Token, u32)> = tokens[..hops]
                .iter()
                .map(|token| (*token, FEE_MEDIUM))
                .collect();
            let last = tokens[hops];
            let routes = [
                exact_input(first, &outputs, 1_000_000, 1),
                exact_output(last, &inputs, 400_000, 10_000_000),
            ];
            for route in routes {
                let quoted = c.quote(&quote_of(&route)).expect("the quote failed");
                let args = swap_args(route, from_dex(alice()), to_dex(alice()));
                let balance = c.balance(alice(), last);
                let ok = c.swap(alice().owner, &args).expect("the swap failed");
                assert_eq!(ok.hops.len(), hops);
                assert_eq!(ok.hops, quoted.hops);
                assert_eq!(
                    (&ok.amount_in, &ok.amount_out),
                    (&quoted.amount_in, &quoted.amount_out)
                );
                let order: Vec<_> = ok.hops.iter().map(|hop| hop.token_in).collect();
                let expected: Vec<_> = tokens[..hops].iter().map(|token| token.ledger).collect();
                assert_eq!(order, expected);
                assert_eq!(ok.hops[hops - 1].token_out, last.ledger);
                assert_eq!(c.balance(alice(), last), balance + raw(&ok.amount_out));
            }
        }
    });
}

/// Whether the door's `reason` names `failure`. A deadline refusal names the time of its
/// check, which the door's and the method's need not share.
fn names(reason: &str, failure: &SwapFailure) -> bool {
    match failure {
        SwapFailure::DeadlinePassed { deadline, .. } => reason.starts_with(&format!(
            "{WOULD_FAIL}DeadlinePassed {{ deadline: {deadline}, now: "
        )),
        other => reason == would_fail(other),
    }
}

/// The swap is refused, and nothing moved: no call to a fake ledger, no event, no state
/// change. Sent by ingress the door refuses it for free; called by the canister the method
/// refuses it, for the same reason.
fn refused(c: &CustodyEnv, payer: &CanisterPayer, args: &SwapArgs) -> SwapFailure {
    let door = c.moves_nothing(|| door_refused(&c.dex, payer.account.owner, args));
    match c.moves_nothing(|| payer.swap(&c.dex, args)) {
        Err(SwapError::Rejected(failure)) => {
            assert!(names(&door.reason, &failure), "{}", door.reason);
            failure
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// Runs a swap of `amount` of `token` from the payer's wallet that the DEX refuses after the
/// deposit. Sent by ingress the door refuses it before the deposit, for free. Called by the
/// canister the deposit lands and comes back to the wallet less the fee, so the wallet pays
/// the two fees, or stays in the payer's DEX balance when it is at or below the fee. No pool
/// swaps.
fn refunded(
    c: &CustodyEnv,
    payer: &CanisterPayer,
    token: Token,
    amount: u128,
    args: &SwapArgs,
) -> SwapFailure {
    let canister = payer;
    let payer = canister.account;
    c.ready_to_deposit(token, payer, amount);
    let (wallet, balance) = (c.wallet(token, payer), c.balance(payer, token));
    let door = c.moves_nothing(|| door_refused(&c.dex, payer.owner, args));
    assert_eq!(c.wallet(token, payer), wallet);
    let start = c.event_count();
    let reply = canister.swap(&c.dex, args);
    let Err(SwapError::Refunded { error, refund }) = reply else {
        panic!("not refunded: {reply:?}");
    };
    assert_eq!(door.reason, would_fail(&error));
    if amount > token.fee {
        assert!(
            matches!(
                *refund,
                Delivery::Wallet(Withdrawal { ref to, amount: ref sent, status: WithdrawalStatus::Completed { .. }, .. })
                    if *to == wire(payer) && raw(sent) == amount - token.fee
            ),
            "{refund:?}"
        );
        assert_eq!(c.wallet(token, payer), wallet - 2 * token.fee);
        assert_eq!(c.balance(payer, token), balance);
    } else {
        assert!(
            matches!(
                *refund,
                Delivery::DexBalance(Credit { ref account, amount: ref kept, .. })
                    if *account == wire(payer) && raw(kept) == amount
            ),
            "{refund:?}"
        );
        assert_eq!(c.wallet(token, payer), wallet - amount - token.fee);
        assert_eq!(c.balance(payer, token), balance + amount);
    }
    let swaps = c.picked_since(start, |kind| match kind {
        EventKind::Swapped(swapped) => Some(swapped.from),
        _ => None,
    });
    assert_eq!(swaps, vec![]);
    error
}

/// Sent by ingress, the door refuses each failing swap before anything moves, for free. Called
/// by a canister, which never meets the door: from a DEX balance every refusal comes before
/// anything moves; from a wallet the deadline and the pauses do too, and what the swap math
/// refuses comes after the deposit, which goes back.
#[test]
fn every_refusal_comes_before_any_deposit() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (fake, other) = (c.fake, c.fake_other);
        let hop = [(other, FEE_MEDIUM)];
        let back = [(fake, FEE_MEDIUM)];
        let (alice, bob) = (canister_payer(&c.dex), canister_payer(&c.dex));
        let wallet = from_wallet(alice.account);
        c.deposit_ok(fake, alice.account, 1_000);
        // Bob pays the swaps the math refuses: from his DEX balance, which covers each of them,
        // they are refused before anything moves; from his wallet the deposit lands and comes
        // back.
        let dex = from_dex(bob.account);
        let bob_wallet = from_wallet(bob.account);
        c.deposit_ok(fake, bob.account, 2_000_000);
        let quoted = |route| raw(&c.quote(&quote_of(&route)).unwrap().amount_out);
        let route_of = |amount| exact_input(fake, &hop, amount, 0);
        let out = quoted(exact_input(fake, &hop, 1_000_000, 0));
        let route = exact_output(other, &back, 500_000, 0);
        let needed = raw(&c.quote(&quote_of(&route)).unwrap().amount_in);

        let route = exact_input(fake, &hop, 1_000_000, out + 1);
        let failure = SwapFailure::TooLittleReceived {
            amount_out: nat(out),
            amount_out_minimum: nat(out + 1),
        };
        let args = swap_args(route.clone(), dex.clone(), to_dex(bob.account));
        assert_eq!(refused(c, &bob, &args), failure);
        let args = swap_args(route, bob_wallet.clone(), to_dex(bob.account));
        assert_eq!(refunded(c, &bob, fake, 1_000_000, &args), failure);
        let route = exact_output(other, &back, 500_000, needed - 1);
        let failure = SwapFailure::TooMuchRequested {
            amount_in: nat(needed),
            amount_in_maximum: nat(needed - 1),
        };
        let args = swap_args(route.clone(), dex.clone(), to_dex(bob.account));
        assert_eq!(refused(c, &bob, &args), failure);
        let args = swap_args(route, bob_wallet.clone(), to_dex(bob.account));
        assert_eq!(refunded(c, &bob, fake, needed - 1, &args), failure);
        let route = exact_input(fake, &hop, 1_000_000, 0);
        let args = SwapArgs {
            deadline: Some(1),
            ..swap_args(route.clone(), wallet.clone(), to_dex(alice.account))
        };
        let failure = refused(c, &alice, &args);
        assert!(
            matches!(failure, SwapFailure::DeadlinePassed { deadline: 1, .. }),
            "{failure:?}"
        );
        let failure = SwapFailure::ZeroOutput { pool: pool.key };
        let args = swap_args(
            exact_input(fake, &hop, 1, 0),
            dex.clone(),
            to_dex(bob.account),
        );
        assert_eq!(refused(c, &bob, &args), failure);
        let args = swap_args(
            exact_input(fake, &hop, 1, 0),
            bob_wallet.clone(),
            to_dex(bob.account),
        );
        assert_eq!(refunded(c, &bob, fake, 1, &args), failure);
        let route = exact_output(other, &back, DEPTH + 1, 2_000_000);
        let failure = SwapFailure::NotEnoughLiquidity { pool: pool.key };
        let args = swap_args(route.clone(), dex.clone(), to_dex(bob.account));
        assert_eq!(refused(c, &bob, &args), failure);
        let args = swap_args(route, bob_wallet.clone(), to_dex(bob.account));
        assert_eq!(refunded(c, &bob, fake, 2_000_000, &args), failure);
        let args = swap_args(
            route_of(1_001),
            from_dex(alice.account),
            to_dex(alice.account),
        );
        assert_eq!(
            refused(c, &alice, &args),
            SwapFailure::InsufficientDexBalance {
                token: fake.ledger,
                balance: nat(1_000),
                required: nat(1_001),
            }
        );
        // To a wallet, nothing would land after the fee.
        let small = exact_input(fake, &hop, 10, 0);
        let small_out = quoted(small.clone());
        assert!(small_out > 0 && small_out <= FAKE_FEE);
        let failure = SwapFailure::AmountOutBelowFee {
            amount_out: nat(small_out),
            fee: nat(FAKE_FEE),
        };
        let args = swap_args(small.clone(), dex.clone(), to_wallet(bob.account));
        assert_eq!(refused(c, &bob, &args), failure);
        let args = swap_args(small, bob_wallet, to_wallet(bob.account));
        assert_eq!(refunded(c, &bob, fake, 10, &args), failure);
        // A paused token stops the swaps and quotes through its pools only.
        let unpaused = c.liquid_pool(c.fake, c.icrc, FEE_MEDIUM);
        c.pause_token(other, true);
        let args = swap_args(route_of(1_000), wallet.clone(), to_dex(alice.account));
        assert_eq!(
            refused(c, &alice, &args),
            SwapFailure::TokenPaused {
                token: other.ledger
            }
        );
        assert_eq!(
            c.quote(&quote_of(&route_of(1_000))),
            Err(SwapFailure::TokenPaused {
                token: other.ledger
            })
        );
        let route = exact_input(fake, &[(c.icrc, FEE_MEDIUM)], 1_000, 0);
        assert!(c.quote(&quote_of(&route)).is_ok());
        let ok = c.swap(
            alice.account.owner,
            &swap_args(route, from_dex(alice.account), to_dex(alice.account)),
        );
        assert!(ok.is_ok(), "{ok:?} through {unpaused:?}");
        c.pause_token(other, false);
    });
}

/// The step budget refuses a swap and its quote: by ingress the door refuses the swap before
/// any deposit, for free.
#[test]
fn the_step_budget_refuses_a_swap_and_its_quote_before_any_deposit() {
    // At price 1 a hop from token0 to token1 takes two swap loop passes.
    let limits = Limits {
        max_swap_steps: 3,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        let mut tokens = [c.fake, c.fake_other, c.icrc];
        tokens.sort_by_key(|token| token.ledger);
        let [first, second, third] = tokens;
        c.liquid_pool(first, second, FEE_MEDIUM);
        c.liquid_pool(second, third, FEE_MEDIUM);
        let one = exact_input(first, &[(second, FEE_MEDIUM)], 1_000, 0);
        let quoted = c.quote(&quote_of(&one)).expect("one hop fits the budget");
        assert_eq!(quoted.hops[0].steps, 2);
        let route = [(second, FEE_MEDIUM), (third, FEE_MEDIUM)];
        let two = exact_input(first, &route, 1_000, 0);
        let budget = SwapFailure::TooManySteps { limit: 3 };
        assert_eq!(c.quote(&quote_of(&two)), Err(budget.clone()));
        assert_eq!(c.quote_many(&[quote_of(&two)]), vec![Err(budget.clone())]);
        let alice = canister_payer(&c.dex);
        c.deposit_ok(first, alice.account, 1_000);
        let args = swap_args(two.clone(), from_dex(alice.account), to_dex(alice.account));
        assert_eq!(refused(c, &alice, &args), budget);
        // Called by a canister from a wallet, the budget is checked after the deposit, which
        // goes back; sent by ingress, the door refuses it before the deposit.
        let args = swap_args(two, from_wallet(alice.account), to_dex(alice.account));
        assert_eq!(refunded(c, &alice, first, 1_000, &args), budget);
    });
}

#[test]
fn a_swap_that_fails_after_its_deposit_sends_it_back_and_keeps_dust_in_the_dex_balance() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (fake, other) = (c.fake, c.fake_other);
        let ledger = c.fake_ledger(fake);
        let payer = sub(user(1), 3);
        for amount in [1_000_000, 8] {
            let hop = [(other, FEE_MEDIUM)];
            let out = raw(&c
                .quote(&quote_of(&exact_input(fake, &hop, amount, 0)))
                .unwrap()
                .amount_out);
            assert!(out > 0);
            let args = swap_args(
                exact_input(fake, &hop, amount, out),
                from_wallet(payer),
                to_dex(payer),
            );
            c.ready_to_deposit(fake, payer, amount);
            let start = c.event_count();
            // The deposit executes and its answer waits while the price moves.
            ledger.hold_next(1);
            let call = c.submit(payer.owner, "swap", &args);
            c.rounds(10);
            assert!(!c.finished(&call));
            c.move_price(&pool, fake, DEPTH / 10);
            ledger.release();
            let reply: Result<SwapOk, SwapError> = c.outcome(call);
            let Err(SwapError::Refunded { error, refund }) = reply else {
                panic!("not refunded: {reply:?}");
            };
            assert!(
                matches!(error, SwapFailure::TooLittleReceived { .. }),
                "{error:?}"
            );
            if amount > FAKE_FEE {
                // Back to the wallet that paid, less the fee.
                assert!(
                    matches!(
                        *refund,
                        Delivery::Wallet(Withdrawal { ref to, ref amount, status: WithdrawalStatus::Completed { .. }, .. })
                            if *to == wire(payer) && raw(amount) == 1_000_000 - FAKE_FEE
                    ),
                    "{refund:?}"
                );
                assert_eq!(c.wallet(fake, payer), 1_000_000 - FAKE_FEE);
                assert_eq!(c.balance(payer, fake), 0);
            } else {
                // At or below the fee it stays in the payer's DEX balance.
                assert_eq!(
                    *refund,
                    Delivery::DexBalance(Credit {
                        account: wire(payer),
                        token: fake.ledger,
                        amount: nat(8),
                        balance_after: nat(8),
                    })
                );
                assert_eq!(c.balance(payer, fake), 8);
            }
            let refunded = c.picked_since(start, |kind| match kind {
                EventKind::DepositRefunded {
                    purpose, reason, ..
                } => Some((purpose, reason)),
                _ => None,
            });
            assert_eq!(refunded.len(), 1);
            assert_eq!(refunded[0].0, Purpose::Swap);
            assert!(matches!(
                refunded[0].1,
                RefundReason::OperationFailed { .. }
            ));
            let swaps = c.picked_since(start, |kind| match kind {
                EventKind::Swapped(swapped) => Some(swapped.from),
                _ => None,
            });
            // Only the price move swapped.
            assert_eq!(swaps, vec![core_account(provider())]);
        }
    });
}

#[test]
fn a_refused_failed_or_lost_deposit_swaps_nothing() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (fake, other) = (c.fake, c.fake_other);
        let route = exact_input(fake, &[(other, FEE_MEDIUM)], 10_000, 0);
        let args = swap_args(route, from_wallet(alice()), to_dex(alice()));
        let view = c.pool_view(&pool);

        // No allowance: the ledger's own error, and nothing moved.
        c.mint(fake, alice(), 20_000);
        let reply = c.changes_nothing(|| c.swap(alice().owner, &args));
        assert_eq!(
            reply,
            Err(SwapError::DepositFailed(
                TransferFromError::InsufficientAllowance { allowance: nat(0) }
            ))
        );
        // A stopped ledger: the DEX cannot tell that the deposit did not run, so it waits as
        // after a lost answer and the token closes; no swap. Once the ledger runs again, the
        // settle timer's fee read opens the token, the resend lands the deposit, and it goes
        // back to the wallet.
        c.approve_dex(fake, alice(), 10_000 + FAKE_FEE);
        c.stop_ledger(fake);
        let reply = c.swap(alice().owner, &args);
        let Err(SwapError::DepositPending {
            transfer_id,
            error: None,
        }) = reply
        else {
            panic!("not DepositPending of a swap that never ran: {reply:?}");
        };
        c.start_ledger(fake);
        assert_eq!(c.wallet(fake, alice()), 20_000 - FAKE_FEE);
        assert_eq!(c.pool_view(&pool), view);
        c.run_settle_timer();
        assert!(c.transfer(transfer_id).is_some());
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(fake, alice()), 20_000 - 3 * FAKE_FEE);
        assert_eq!(c.balance(alice(), fake), 0);
        assert_eq!(c.pool_view(&pool), view);

        // The answer is lost after the ledger took the deposit: no swap, and the settle timer
        // sends it back to the wallet.
        c.approve_dex(fake, alice(), 10_000 + FAKE_FEE);
        c.lose_next_ledger_reply(1);
        let reply = c.swap(alice().owner, &args);
        assert!(
            matches!(reply, Err(SwapError::DepositPending { error: None, .. })),
            "{reply:?}"
        );
        assert_eq!(
            c.wallet(fake, alice()),
            20_000 - 4 * FAKE_FEE - 10_000 - FAKE_FEE
        );
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(fake, alice()), 20_000 - 6 * FAKE_FEE);
        assert_eq!(c.balance(alice(), fake), 0);
        assert_eq!(c.pool_view(&pool), view);
        let ledger = c.fake_ledger(fake);
        assert!(!ledger.received_through(Method::Transfer).is_empty());
    });
}

/// The SNS turns the protocol fee on, swaps fill the protocol fees of their input tokens, and
/// a CollectProtocolFees proposal sends them: all of one token's fees and part of another's.
/// Each amount lands, the protocol fees and the DEX's ledger balance pay amount + fee, and no
/// withdrawal stays open.
#[test]
fn collect_protocol_fees_sends_what_the_swaps_accrued() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.icrc, FEE_MEDIUM);
        let on = SettingsAction::SetProtocolFee { divisor: 6 };
        assert_executed(&c.dex.propose_settings(vec![on]));
        let tokens = [c.fake, c.icrc];
        let mut accrued = [0; 2];
        for (index, amount) in [(0, 1_000_000), (1, 300_000_000), (0, 5_000_000)] {
            let token_in = tokens[index];
            c.deposit_ok(token_in, alice(), amount);
            let route = exact_input(token_in, &[(pool.other(token_in), FEE_MEDIUM)], amount, 0);
            let args = swap_args(route, from_dex(alice()), to_dex(alice()));
            let ok = c.swap(alice().owner, &args).expect("the swap failed");
            let (lp_fee, protocol_fee) = (raw(&ok.hops[0].lp_fee), raw(&ok.hops[0].protocol_fee));
            assert_eq!(
                protocol_fee,
                (lp_fee + protocol_fee) / 6,
                "1/6 of the swap fee"
            );
            accrued[index] += protocol_fee;
        }
        for (token, accrued) in tokens.into_iter().zip(accrued) {
            assert_eq!(raw(&c.token_view(token).protocol_fees), accrued);
        }

        let treasury = Account {
            owner: user(9),
            subaccount: None,
        };
        let part = 100_000;
        let collect = |token: Token, amount: Option<u128>| TreasuryAction::CollectProtocolFees {
            token: token.ledger,
            amount: amount.map(nat),
            to: wire(treasury),
        };
        let held = tokens.map(|token| c.wallet(token, c.dex_account()));
        let start = c.event_count();
        assert_executed(
            &c.dex
                .propose_treasury(vec![collect(c.fake, None), collect(c.icrc, Some(part))]),
        );

        let fees = [FAKE_FEE, REAL_FEE];
        let landed = [accrued[0] - FAKE_FEE, part];
        let left = [0, accrued[1] - part - REAL_FEE];
        for (i, token) in tokens.into_iter().enumerate() {
            assert_eq!(c.wallet(token, treasury), landed[i]);
            assert_eq!(
                c.wallet(token, c.dex_account()),
                held[i] - landed[i] - fees[i],
                "the DEX's ledger balance pays amount + fee"
            );
            assert_eq!(raw(&c.token_view(token).protocol_fees), left[i]);
        }
        let sent = c.picked_since(start, |kind| match kind {
            EventKind::ProtocolFeesCollected {
                token,
                amount,
                to,
                fee,
                ..
            } => Some((token, amount, to, fee)),
            _ => None,
        });
        let expected: Vec<_> = (0..2)
            .map(|i| {
                let token = c.token_id(tokens[i]);
                (token, landed[i], core_account(treasury), fees[i])
            })
            .collect();
        assert_eq!(sent, expected);
        assert!(c.transfers().is_empty(), "no withdrawal stays open");
    });
}
