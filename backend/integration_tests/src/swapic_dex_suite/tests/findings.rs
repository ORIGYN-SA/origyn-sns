//! The integration tests of the old DEX's audit findings that touch trading (part 11), each
//! named after its finding, and of the hardening rows, each named after its number. Every test
//! ends with the checks of `invariants::check`: solvency, rebuild, rerun and the pools.

use std::panic::{catch_unwind, AssertUnwindSafe};

use candid::Nat;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::add_liquidity::AddLiquidityError;
use swapic_dex_api_canister::create_pool::{self, CreatePoolArgs, CreatePoolError};
use swapic_dex_api_canister::get_balances::{self, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::{self, GetPositionsArgs};
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::swap::{self, SwapError, SwapOk};
use swapic_dex_api_canister::{
    deposit, get_pool, open_position, quote, quote_many, Delivery, LiquidityAmounts,
    LiquidityFailure, PauseState, PoolKey, PoolView, QuoteArgs, SwapFailure, SwapRoute, TickView,
    TransferPurpose, WithdrawalStatus,
};
use swapic_dex_core::events::{self, Event, EventKind};
use swapic_dex_core::journal::{memo, Purpose, DEPOSIT_MEMO_PREFIX};
use swapic_dex_core::replay;
use swapic_dex_core::types::{EventId, TransferId};

use crate::swapic_dex_suite::invariants;
use crate::swapic_dex_suite::setup::custody::{
    alice, bob, carol, sub, user, wire, with_custody, CustodyEnv, Token, FAKE_FEE, TIMEOUT_SECONDS,
};
use crate::swapic_dex_suite::setup::fake_ledger::{FakeLedger, Method, ReceivedArg};
use crate::swapic_dex_suite::setup::gate::{
    caller_canister, canister_account, door_refusal, would_fail,
};
use crate::swapic_dex_suite::setup::trading::{
    add_from, amounts, collect_args, delivered, exact_input, exact_output, from_dex, from_wallet,
    fund, holdings, lands, nat, open_args, path, price_one, provider, quote_of, raw, remove_args,
    reserve, swap_args, to_dex, to_wallet, took_out, withdrawal_of, Pool, DEPTH, FEE_HIGH, FEE_LOW,
    FEE_LOWEST, FEE_MEDIUM,
};

/// The most a call may cost, in instructions.
const BUDGET: u128 = 2_000_000_000;

/// Sends `args` from `payer` by ingress: the door refuses it with `failure`, the DEX pays
/// nothing, and nothing moves.
#[track_caller]
fn door_refuses(c: &CustodyEnv, payer: Account, args: &swap::Args, failure: &SwapFailure) {
    let refusal = c.moves_nothing(|| {
        let (answer, cycles) =
            c.dex
                .ingress_cost(payer.owner, "swap", candid::encode_one(args).unwrap());
        assert_eq!(cycles, 0);
        door_refusal(answer)
    });
    assert_eq!(refusal.reason, would_fail(failure));
}

/// The swap method's reply to `args` from `caller`, a canister, which never meets the door.
/// Nothing moves.
fn from_canister(c: &CustodyEnv, caller: &FakeLedger, args: &swap::Args) -> swap::Response {
    c.moves_nothing(|| c.dex.canister_call(caller, "swap", args).0)
}

/// A swap of `route` from `payer`'s DEX balance and from its wallet, its quote and its
/// quote_many are all refused with `failure`, and nothing moves: by ingress the door refuses
/// the swap for nothing, and from a canister the swap method refuses it.
fn refused_everywhere(c: &CustodyEnv, payer: Account, route: &SwapRoute, failure: &SwapFailure) {
    let caller = caller_canister(&c.dex);
    for from in [from_dex(payer), from_wallet(payer)] {
        let args = swap_args(route.clone(), from, to_dex(payer));
        door_refuses(c, payer, &args, failure);
        let reply = from_canister(c, &caller, &args);
        assert_eq!(
            reply,
            Err(SwapError::Rejected(failure.clone())),
            "{route:?}"
        );
    }
    let quote = quote_of(route);
    assert_eq!(c.quote(&quote), Err(failure.clone()));
    assert_eq!(c.quote_many(&[quote]), vec![Err(failure.clone())]);
}

#[test]
fn finding_1_cyclic_route_rejected_no_state_change() {
    with_custody(|c| {
        let [a, b, d] = [c.fake, c.fake_other, c.icrc];
        for (x, y) in [(a, b), (b, d), (d, a)] {
            c.liquid_pool(x, y, FEE_MEDIUM);
        }
        let payer = alice();
        c.deposit_ok(a, payer, 1_000_000);
        c.ready_to_deposit(a, payer, 1_000_000);
        let repeated = SwapFailure::RepeatedToken { token: a.ledger };
        let around = [(b, FEE_MEDIUM), (d, FEE_MEDIUM), (a, FEE_MEDIUM)];
        refused_everywhere(c, payer, &exact_input(a, &around, 1_000_000, 0), &repeated);
        // The same cycle from the output side: a <- d <- b <- a.
        let inputs = [(d, FEE_MEDIUM), (b, FEE_MEDIUM), (a, FEE_MEDIUM)];
        let route = exact_output(a, &inputs, 1_000, 1_000_000);
        refused_everywhere(c, payer, &route, &repeated);
        invariants::check(&c.dex);
    });
}

#[test]
fn finding_c2_reverse_hop_rejected() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (a, b) = (pool.token0, pool.token1);
        let payer = alice();
        c.deposit_ok(a, payer, 1_000_000);
        c.ready_to_deposit(a, payer, 1_000_000);
        let repeated = SwapFailure::RepeatedToken { token: a.ledger };
        let back = [(b, FEE_MEDIUM), (a, FEE_MEDIUM)];
        refused_everywhere(c, payer, &exact_input(a, &back, 1_000_000, 0), &repeated);
        // The same route from the output side: a <- b <- a.
        let inputs = [(b, FEE_MEDIUM), (a, FEE_MEDIUM)];
        let route = exact_output(a, &inputs, 1_000, 1_000_000);
        refused_everywhere(c, payer, &route, &repeated);
        invariants::check(&c.dex);
    });
}

#[test]
fn finding_c1_exact_output_pays_token_out() {
    with_custody(|c| {
        // Two ledgers with different fees, so a fee taken from the wrong token shows.
        let pool = c.liquid_pool(c.icrc, c.fake, FEE_MEDIUM);
        let (token_in, token_out) = (c.icrc, c.fake);
        let (payer, recipient) = (sub(alice().owner, 5), bob());
        let landed = 500_000;
        let inputs = [(token_in, FEE_MEDIUM)];
        // To a wallet the route makes what lands and the ledger fee.
        let quote = QuoteArgs::ExactOutput {
            token_out: token_out.ledger,
            path: path(&inputs),
            amount_out: nat(landed + token_out.fee),
        };
        let used = raw(&c.quote(&quote).expect("the quote failed").amount_in);
        let maximum = used + 50_000;
        c.ready_to_deposit(token_in, payer, maximum);
        let wallets = |token: Token| {
            [
                c.wallet(token, payer),
                c.wallet(token, recipient),
                c.dex_wallet(token),
            ]
        };
        let balances = || {
            [token_in, token_out]
                .map(|token| [c.balance(payer, token), c.balance(recipient, token)])
        };
        let (before_in, before_out, books) = (wallets(token_in), wallets(token_out), balances());
        let view = c.pool_view(&pool);

        let route = exact_output(token_out, &inputs, landed, maximum);
        let args = swap_args(route, from_wallet(payer), to_wallet(recipient));
        let ok = c.swap(payer.owner, &args).expect("the swap failed");

        assert_eq!((raw(&ok.amount_in), raw(&ok.amount_out)), (used, landed));
        let Delivery::Wallet(withdrawal) = &ok.delivery else {
            panic!("not a withdrawal: {:?}", ok.delivery);
        };
        assert_eq!(withdrawal.token, token_out.ledger);
        assert_eq!(withdrawal.to, wire(recipient));
        assert_eq!(raw(&withdrawal.amount), landed);
        // The recipient gets the output token; the DEX pays it and its fee.
        let paid_out = landed + token_out.fee;
        let expected = [
            before_out[0],
            before_out[1] + landed,
            before_out[2] - paid_out,
        ];
        assert_eq!(wallets(token_out), expected);
        // The payer pays what the route used and two fees: the deposit's and the refund's.
        let expected = [
            before_in[0] - used - 2 * token_in.fee,
            before_in[1],
            before_in[2] + used,
        ];
        assert_eq!(wallets(token_in), expected);
        assert_eq!(balances(), books);
        let after = c.pool_view(&pool);
        assert_eq!(reserve(&after, token_in), reserve(&view, token_in) + used);
        assert_eq!(
            reserve(&after, token_out),
            reserve(&view, token_out) - paid_out
        );
    });
}

/// Submits `method` with `args` from `caller` while every ledger of `tokens` holds its next
/// answer, and checks that the call waits for them.
fn submit_held<A: candid::CandidType>(
    c: &CustodyEnv,
    tokens: &[Token],
    caller: Account,
    method: &str,
    args: &A,
) -> pocket_ic::common::rest::RawMessageId {
    for token in tokens {
        c.fake_ledger(*token).hold_next(1);
    }
    let call = c.submit(caller.owner, method, args);
    c.rounds(10);
    assert!(!c.finished(&call), "{method} did not wait for its ledgers");
    call
}

fn release(c: &CustodyEnv, tokens: &[Token]) {
    for token in tokens {
        c.fake_ledger(*token).release();
    }
}

#[test]
fn finding_c6_zero_liquidity_after_pull_keeps_credit() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let amount = 1_000_000;
        let token = pool.token0;
        // [60, 120] is above the price: it takes token0 only.
        c.ready_to_deposit(token, owner, amount);
        let wallet = c.wallet(token, owner);
        let args = open_args(&pool, (60, 120), amounts(amount, 0), from_wallet(owner));
        let start = c.event_count();
        // The deposit lands; while its answer waits, the price moves above the range, where
        // token0 alone adds no liquidity.
        let call = submit_held(c, &[token], owner, "open_position", &args);
        c.move_price(&pool, pool.token1, 10_000_000_000);
        assert!(c.pool_view(&pool).tick > 120);
        release(c, &[token]);
        let reply: open_position::Response = c.outcome(call);
        let Err(AddLiquidityError::Refunded { error, refunds }) = reply else {
            panic!("not refunded: {reply:?}");
        };
        assert_eq!(error, LiquidityFailure::ZeroLiquidity);
        let [Delivery::Wallet(refund)] = &refunds[..] else {
            panic!("not one withdrawal: {refunds:?}");
        };
        assert_eq!(
            (refund.to.clone(), raw(&refund.amount)),
            (wire(owner), amount - token.fee)
        );
        assert!(matches!(refund.status, WithdrawalStatus::Completed { .. }));
        // The deposit's fee and the refund's fee are all it cost.
        assert_eq!(c.wallet(token, owner), wallet - 2 * token.fee);
        assert_eq!(c.balance(owner, token), 0);
        assert_eq!(c.positions_of(owner), vec![]);
        let refunded = c.kinds_since(start);
        assert!(refunded
            .iter()
            .any(|kind| matches!(kind, EventKind::DepositRefunded { .. })));
        c.assert_never_trapped();
    });
}

#[test]
fn finding_c7_deposit_racing_swap_credit() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let (paid, credited) = (pool.token0, pool.token1);
        c.deposit_ok(paid, owner, 1_000_000);
        c.ready_to_deposit(credited, owner, 70_000);
        // A deposit of `credited` waits on its ledger while a swap credits the same balance.
        c.fake_ledger(credited).hold_next(1);
        let deposit_call = c.submit_deposit(owner, credited, 70_000);
        c.rounds(10);
        assert!(!c.finished(&deposit_call));
        let route = exact_input(paid, &[(credited, FEE_MEDIUM)], 1_000_000, 0);
        let ok = c
            .swap(
                owner.owner,
                &swap_args(route, from_dex(owner), to_dex(owner)),
            )
            .expect("the swap failed");
        let out = raw(&ok.amount_out);
        assert_eq!(c.balance(owner, credited), out);
        c.fake_ledger(credited).release();
        let reply: deposit::Response = c.outcome(deposit_call);
        assert!(reply.is_ok(), "{reply:?}");
        // Both credits stay.
        assert_eq!(c.balance(owner, credited), out + 70_000);
    });
}

#[test]
fn finding_c8_rebuild_equals_live() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (a, b) = (pool.token0, pool.token1);
        let owner = alice();
        // Deposits and withdrawals.
        c.deposit_ok(a, owner, 2_000_000);
        CustodyEnv::completed_block(&c.withdraw(owner, a, 100_000, None));
        invariants::check(&c.dex);
        // A swap paid out to a wallet, and an exact output from a wallet with its refund.
        let route = exact_input(a, &[(b, FEE_MEDIUM)], 100_000, 0);
        let args = swap_args(route, from_dex(owner), to_wallet(bob()));
        assert!(c.swap(owner.owner, &args).is_ok());
        c.ready_to_deposit(a, owner, 200_000);
        let route = exact_output(b, &[(a, FEE_MEDIUM)], 50_000, 200_000);
        let ok = c
            .swap(
                owner.owner,
                &swap_args(route, from_wallet(owner), to_dex(owner)),
            )
            .expect("the swap failed");
        assert!(ok.refund.is_some());
        // Deposits sent back: one of two refused.
        fund(c, &pool, owner, true, [100_000; 2]);
        c.fake_ledger(b).fail_next(
            Method::TransferFrom,
            TransferFromError::TemporarilyUnavailable,
            1,
        );
        let args = open_args(
            &pool,
            (-600, 600),
            amounts(100_000, 100_000),
            from_wallet(owner),
        );
        let reply = c.open_position(owner.owner, &args);
        assert!(
            matches!(reply, Err(AddLiquidityError::DepositFailed { .. })),
            "{reply:?}"
        );
        invariants::check(&c.dex);
        // A provider's fees paid by a collection and a removal.
        let id = c.provide(&pool, (-600, 600), 10_000_000, 10_000_000);
        c.move_price(&pool, a, 1_000_000);
        c.move_price(&pool, b, 1_000_000);
        let collected = c.collect_fees(provider().owner, &collect_args(id, to_wallet(provider())));
        assert!(collected.is_ok(), "{collected:?}");
        let removed = c.remove_liquidity(
            provider().owner,
            &remove_args(id, None, to_wallet(provider())),
        );
        assert!(removed.is_ok(), "{removed:?}");
        invariants::check(&c.dex);
        // A ledger fee change, found by a withdrawal.
        c.fake_ledger(a).set_fee(25);
        assert!(c.withdraw(owner, a, 1_000, None).is_err());
        CustodyEnv::completed_block(&c.withdraw(owner, a, 1_000, None));
        assert_eq!(c.fee_of(a), 25);
    });
}

#[test]
fn finding_c9_swap_to_edge_then_swap_again() {
    with_custody(|c| {
        let payer = alice();
        // One pool with liquidity above the edge at tick 60, one without.
        for (fee, above) in [(FEE_MEDIUM, true), (FEE_LOW, false)] {
            let pool = c.create_pool(c.fake, c.fake_other, fee);
            let edge = c.provide(&pool, (-60, 60), 1_000_000, 1_000_000);
            if above {
                c.provide(&pool, (60, 180), 1_000_000, 0);
            }
            c.deposit_ok(pool.token1, payer, 10_000_000);
            c.deposit_ok(pool.token0, payer, 10_000_000);
            let swap = |route| {
                let args = swap_args(route, from_dex(payer), to_dex(payer));
                c.swap(payer.owner, &args)
            };
            // Exactly the token0 of the first position: the price lands on its upper tick.
            let all = raw(&c.position(edge).unwrap().amount0);
            let route = exact_output(pool.token0, &[(pool.token1, fee)], all, 10_000_000);
            swap(route).expect("the swap to the edge failed");
            let view = c.pool_view(&pool);
            assert_eq!(view.tick, 60);
            assert_eq!(raw(&view.liquidity) > 0, above);

            let up = exact_input(pool.token1, &[(pool.token0, fee)], 10_000, 0);
            if above {
                swap(up).expect("the swap up failed");
            } else {
                // The door runs the swap and refuses it, for nothing.
                let args = swap_args(up, from_dex(payer), to_dex(payer));
                let refusal = c.moves_nothing(|| {
                    let (answer, cycles) =
                        c.dex
                            .ingress_cost(payer.owner, "swap", candid::encode_one(&args).unwrap());
                    assert_eq!(cycles, 0);
                    door_refusal(answer)
                });
                let would = "swap: the swap would fail, so the DEX refused it before it ran: \
                             NotEnoughLiquidity {";
                assert!(refusal.reason.starts_with(would), "{}", refusal.reason);
            }
            let down = exact_input(pool.token0, &[(pool.token1, fee)], 20_000, 0);
            swap(down).expect("the swap back down failed");
            assert!(c.pool_view(&pool).tick < 60);
        }
    });
}

#[test]
fn finding_n1_price_moved_during_pull_fails_after_pull() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let amount = 1_000_000;
        let tokens = [pool.token0, pool.token1];
        fund(c, &pool, owner, true, [amount; 2]);
        let wallets = tokens.map(|token| c.wallet(token, owner));
        // At price 1 the range takes about all of both: the minimums ask for that.
        let wanted = LiquidityAmounts {
            amount0_min: nat(amount - 10),
            amount1_min: nat(amount - 10),
            ..amounts(amount, amount)
        };
        let args = open_args(&pool, (-600, 600), wanted, from_wallet(owner));
        let call = submit_held(c, &tokens, owner, "open_position", &args);
        c.move_price(&pool, pool.token1, 10_000_000_000);
        release(c, &tokens);
        let reply: open_position::Response = c.outcome(call);
        let Err(AddLiquidityError::Refunded { error, refunds }) = reply else {
            panic!("not refunded: {reply:?}");
        };
        assert!(
            matches!(error, LiquidityFailure::PriceSlippageCheck { .. }),
            "{error:?}"
        );
        assert_eq!(refunds.len(), 2);
        for (token, wallet) in tokens.into_iter().zip(wallets) {
            // The deposit's fee and the refund's fee are all it cost.
            assert_eq!(c.wallet(token, owner), wallet - 2 * token.fee);
            assert_eq!(c.balance(owner, token), 0);
        }
        assert_eq!(c.positions_of(owner), vec![]);
    });
}

/// `key` with its token1 replaced by a principal no ledger has, in sorted order.
fn with_unapproved(key: PoolKey) -> PoolKey {
    let stranger = user(99);
    let (token0, token1) = match stranger > key.token0 {
        true => (key.token0, stranger),
        false => (stranger, key.token0),
    };
    PoolKey {
        token0,
        token1,
        fee: key.fee,
    }
}

fn pools_page(c: &CustodyEnv, start_after: Option<u32>, limit: u32) -> Vec<PoolView> {
    let args = GetPoolsArgs {
        start_after,
        limit: Some(limit),
    };
    c.query("get_pools", &args)
}

#[test]
fn finding_13_create_pool_bounded() {
    with_custody(|c| {
        let tokens = [
            c.icrc,
            c.fake,
            c.fake_other,
            c.add_fake(FAKE_FEE),
            c.add_fake(FAKE_FEE),
        ];
        let tiers = [FEE_LOWEST, FEE_LOW, FEE_MEDIUM, FEE_HIGH];
        let first = c.liquid_pool(tokens[0], tokens[1], FEE_MEDIUM);
        let payer = alice();
        c.deposit_ok(tokens[0], payer, 10_000_000);
        let route = exact_input(tokens[0], &[(tokens[1], FEE_MEDIUM)], 1_000, 0);
        let args = swap_args(route, from_dex(payer), to_dex(payer));
        let swap_cost = || {
            let (reply, cost) =
                c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
            assert!(reply.is_ok(), "{reply:?}");
            cost
        };
        swap_cost();
        let one_pool = swap_cost();

        // Every pair of approved tokens on every tier, by many callers.
        let mut keys = vec![first.key];
        let mut twelve_pools = 0;
        for (i, a) in tokens.iter().enumerate() {
            for b in &tokens[i + 1..] {
                for fee in tiers {
                    let pool = Pool::new(*a, *b, fee);
                    if pool.key == first.key {
                        continue;
                    }
                    let creator = user(30 + keys.len() as u8);
                    let view = c.create_pool_as(creator, pool.key, price_one());
                    assert_eq!(view.expect("not created").pool_id as usize, keys.len());
                    keys.push(pool.key);
                    if keys.len() == 12 {
                        twelve_pools = swap_cost();
                    }
                }
            }
        }
        // Approved tokens times tiers, and no more.
        assert_eq!(keys.len(), 10 * 4);
        assert_eq!(c.dex.config().pool_count, 40);
        for key in &keys {
            let reply = c.moves_nothing(|| c.create_pool_as(bob().owner, *key, price_one()));
            assert!(
                matches!(reply, Err(CreatePoolError::PoolAlreadyInitialized { .. })),
                "{reply:?}"
            );
        }
        let stranger = with_unapproved(first.key);
        let reply = c.moves_nothing(|| c.create_pool_as(bob().owner, stranger, price_one()));
        assert_eq!(
            reply,
            Err(CreatePoolError::TokenNotApproved { token: user(99) })
        );
        let tier = PoolKey {
            fee: 2_500,
            ..first.key
        };
        let reply = c.moves_nothing(|| c.create_pool_as(bob().owner, tier, price_one()));
        assert_eq!(reply, Err(CreatePoolError::FeeTierNotFound { fee: 2_500 }));
        // The list comes in pages.
        let mut listed = Vec::new();
        let mut after = None;
        loop {
            let page = pools_page(c, after, 15);
            assert!(page.len() <= 15);
            let Some(last) = page.last() else { break };
            after = Some(last.pool_id);
            listed.extend(page.into_iter().map(|view| view.pool));
        }
        assert_eq!(listed, keys);
        // No timer works over the pools: once a settle run finds nothing open, none is left
        // scheduled. And a swap reads no other pool: its cost grows a little until the pool
        // rows fill one node of the stable maps (11 rows), then stays flat, where reading
        // every pool's row would add to each new pool.
        c.run_settle_timer();
        assert_eq!(c.custody().timer_at, None);
        let forty_pools = swap_cost();
        let costs = format!("1 pool: {one_pool}, 12: {twelve_pools}, 40: {forty_pools}");
        println!("finding 13: {costs}");
        assert!(forty_pools * 100 <= twelve_pools * 103, "{costs}");
        // The growth from 1 pool to 40 is bounded in instructions, not as a share of the swap:
        // the swap got cheaper in the speed round, and the growth of filling one node stayed.
        // The bound of 200,000 is stricter than the old 10% of a swap, which was about 300,000
        // instructions before the speed round.
        assert!(forty_pools <= one_pool + 200_000, "{costs}");
    });
}

/// Another account, `i`: half sort before alice, half after.
fn stranger(i: u32) -> Account {
    let side = if i.is_multiple_of(2) { 0x10 } else { 0xF0 };
    let [_, _, high, low] = i.to_be_bytes();
    Account {
        owner: candid::Principal::from_slice(&[side, 7, high, low]),
        subaccount: None,
    }
}

#[test]
fn finding_16_many_users_query_cost_flat() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        c.deposit_ok(pool.token0, owner, 1_000_000);
        c.deposit_ok(pool.token1, owner, 1_000_000);
        for _ in 0..2 {
            let args = open_args(
                &pool,
                (-600, 600),
                amounts(100_000, 100_000),
                from_dex(owner),
            );
            c.open_position(owner.owner, &args)
                .expect("the open failed");
        }
        let route = exact_input(pool.token0, &[(pool.token1, FEE_MEDIUM)], 10_000, 0);
        // Each query as a call from another canister, which the DEX pays for: queries take no
        // ingress.
        let caller = caller_canister(&c.dex);
        let costs = || -> [u128; 4] {
            let balances = GetBalancesArgs {
                owner: owner.owner,
                start_after: None,
                limit: None,
            };
            let positions = GetPositionsArgs {
                owner: wire(owner),
                start_after: None,
                limit: None,
            };
            let (listed, balances): (get_balances::Response, u128) =
                c.dex.canister_call(&caller, "get_balances", &balances);
            assert_eq!(listed.len(), 2);
            let (listed, positions): (get_positions::Response, u128) =
                c.dex.canister_call(&caller, "get_positions", &positions);
            assert_eq!(listed.len(), 2);
            let (found, pool_cost): (get_pool::Response, u128) =
                c.dex.canister_call(&caller, "get_pool", &pool.key);
            assert!(found.is_some());
            let (quoted, quote_cost): (quote::Response, u128) =
                c.dex.canister_call(&caller, "quote", &quote_of(&route));
            assert!(quoted.is_ok());
            [balances, positions, pool_cost, quote_cost]
        };
        let few = costs();

        // Many others: 500 accounts with DEX balances, 500 positions, 39 more pools.
        let crowd = 500u32;
        c.deposit_ok(pool.token0, provider(), u128::from(crowd) * 1_000);
        let credits: Vec<_> = (0..crowd)
            .map(|i| {
                let route = exact_input(pool.token0, &[(pool.token1, FEE_MEDIUM)], 1_000, 0);
                swap_args(route, from_dex(provider()), to_dex(stranger(i)))
            })
            .collect();
        let replies: Vec<swap::Response> = c.submit_all(provider().owner, "swap", &credits);
        assert!(replies.iter().all(Result::is_ok));
        let amount = u128::from(crowd) * 1_000;
        c.fund_provider(&pool, amount, amount);
        let ranges = vec![(-600, 600); crowd as usize];
        c.ladder(&pool, &ranges, 1_000, 1_000);
        let more = [c.icrc, c.add_fake(FAKE_FEE), c.add_fake(FAKE_FEE)];
        let all = [pool.token0, pool.token1, more[0], more[1], more[2]];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                for fee in [FEE_LOWEST, FEE_LOW, FEE_MEDIUM, FEE_HIGH] {
                    let key = Pool::new(*a, *b, fee).key;
                    if key != pool.key {
                        let created = c.create_pool_as(bob().owner, key, price_one());
                        assert!(created.is_ok(), "{created:?}");
                    }
                }
            }
        }
        assert_eq!(c.dex.config().pool_count, 40);

        let many = costs();
        let names = ["get_balances", "get_positions", "get_pool", "quote"];
        for ((name, few), many) in names.iter().zip(few).zip(many) {
            println!("finding 16: {name}: {few} instructions among few, {many} among many");
            assert!(
                many * 100 <= few * 115,
                "{name}: {few} instructions among few, {many} among many"
            );
        }
    });
}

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

/// The provider's positions `[k, k + half]` for `k` in `0..half` in the spacing-1 pool of
/// `pool`'s tokens: `2 * half` initialized ticks from tick 0 up.
fn ladder_of(c: &CustodyEnv, pool: &Pool, half: i32) {
    c.fund_provider(pool, 1_000 * half as u128, 1_000);
    let ranges: Vec<(i32, i32)> = (0..half).map(|k| (k, k + half)).collect();
    c.ladder(pool, &ranges, 1_000, 1_000);
}

#[test]
fn finding_17_tick_ladder_fails_before_pull() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
        ladder_of(c, &pool, 5_000);
        assert_eq!(all_ticks(c, &pool).len(), 10_000);
        let payer = alice();
        c.deposit_ok(pool.token1, payer, 100_000_000);
        c.ready_to_deposit(pool.token1, payer, 100_000_000);
        let (wallet, balance) = (c.wallet(pool.token1, payer), c.balance(payer, pool.token1));
        let limit = c.dex.config().limits.max_swap_steps;
        let budget = SwapFailure::TooManySteps { limit };
        let route = exact_input(pool.token1, &[(pool.token0, FEE_LOWEST)], 100_000_000, 0);
        // Sent by a user, refused by the door from a DEX balance and from a wallet: the door
        // runs the swap to its step limit within its own budget, before any deposit. Nothing
        // moves, and the DEX pays nothing.
        for from in [from_dex(payer), from_wallet(payer)] {
            let args = swap_args(route.clone(), from, to_wallet(payer));
            door_refuses(c, payer, &args, &budget);
        }
        assert_eq!(c.quote(&quote_of(&route)), Err(budget.clone()));
        assert_eq!(c.wallet(pool.token1, payer), wallet);
        assert_eq!(c.balance(payer, pool.token1), balance);
        // A canister never meets the door. From its DEX balance the swap is refused in its
        // build: nothing moves.
        let caller = caller_canister(&c.dex);
        let payer = canister_account(&caller);
        c.deposit_ok(pool.token1, payer, 100_000_000);
        c.ready_to_deposit(pool.token1, payer, 100_000_000);
        let (wallet, balance) = (c.wallet(pool.token1, payer), c.balance(payer, pool.token1));
        let args = swap_args(route.clone(), from_dex(payer), to_wallet(payer));
        let reply = from_canister(c, &caller, &args);
        assert_eq!(reply, Err(SwapError::Rejected(budget.clone())));
        assert_eq!(c.wallet(pool.token1, payer), wallet);
        // From its wallet the deposit comes first and goes back: the wallet pays the two fees.
        let args = swap_args(route, from_wallet(payer), to_wallet(payer));
        let (reply, _): (swap::Response, u128) = c.dex.canister_call(&caller, "swap", &args);
        let Err(SwapError::Refunded { error, refund }) = reply else {
            panic!("not refunded: {reply:?}");
        };
        assert_eq!(error, budget);
        let Delivery::Wallet(sent) = *refund else {
            panic!("not sent back to the wallet: {refund:?}");
        };
        assert_eq!(raw(&sent.amount), 100_000_000 - pool.token1.fee);
        assert_eq!(c.wallet(pool.token1, payer), wallet - 2 * pool.token1.fee);
        assert_eq!(c.balance(payer, pool.token1), balance);
    });
}

#[test]
fn finding_d3_replicated_quote_cost_bounded() {
    with_custody(|c| {
        let limits = c.dex.config().limits;
        let pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
        // Each route crosses more ticks than a share of the budget.
        ladder_of(c, &pool, limits.max_quote_steps as i32 / 4 + 100);
        let route = exact_input(pool.token1, &[(pool.token0, FEE_LOWEST)], 100_000_000, 0);
        let routes = vec![quote_of(&route); limits.max_quote_routes as usize];
        // A call from another canister: quote_many takes no ingress, and by query the DEX
        // pays nothing.
        let caller = caller_canister(&c.dex);
        let (replies, cost): (quote_many::Response, u128) =
            c.dex.canister_call(&caller, "quote_many", &routes);
        // The first routes spend the shared budget, each a whole swap's steps; the others
        // find too few left.
        let whole = (limits.max_quote_steps / limits.max_swap_steps) as usize;
        let too_many_steps = Err(SwapFailure::TooManySteps {
            limit: limits.max_swap_steps,
        });
        let used_up = Err(SwapFailure::QuoteStepsUsedUp {
            limit: limits.max_quote_steps,
        });
        assert!(whole > 0 && whole < routes.len(), "{whole} routes");
        assert!(
            replies[..whole]
                .iter()
                .all(|reply| *reply == too_many_steps)
                && replies[whole..].iter().all(|reply| *reply == used_up),
            "{replies:?}"
        );
        println!("finding d3: quote_many at its cap: {cost} instructions");
        assert!(
            cost <= BUDGET,
            "quote_many at its cap costs {cost} instructions"
        );
    });
}

#[test]
fn hardening_1_collect_pays_each_token_with_its_own_ledger_fee() {
    with_custody(|c| {
        let odd = c.add_fake(37);
        let owner = alice();
        for (a, b) in [(c.icrc, c.fake), (c.fake, odd)] {
            let pool = c.create_pool(a, b, FEE_MEDIUM);
            let id = add_from(c, &pool, owner, false, [100_000_000; 2], |from| {
                let args = open_args(&pool, (-600, 600), amounts(100_000_000, 100_000_000), from);
                c.open_position(owner.owner, &args)
            })
            .position_id;
            c.move_price(&pool, pool.token0, 10_000_000);
            c.move_price(&pool, pool.token1, 10_000_000);
            let view = c.position(id).unwrap();
            let owed = [raw(&view.tokens_owed0), raw(&view.tokens_owed1)];
            assert!(
                owed[0] > pool.token0.fee && owed[1] > pool.token1.fee,
                "{owed:?}"
            );
            let before = holdings(c, &pool, owner);
            let collected = c
                .collect_fees(owner.owner, &collect_args(id, to_wallet(owner)))
                .expect("the collection failed");
            // Each withdrawal names its own token's fee and lands less exactly that.
            let tokens = [pool.token0, pool.token1];
            let landings = [0, 1].map(|i| lands(tokens[i], owed[i], owner, true, owner));
            let after = delivered(&pool, &collected.deliveries, landings, before);
            assert_eq!(holdings(c, &pool, owner), after);
        }
    });
}

#[test]
fn hardening_2_an_amount_at_or_below_its_fee_stays_while_the_other_token_is_withdrawn() {
    with_custody(|c| {
        // The ICRC fee is 10,000, the fake one's 10.
        let pool = c.create_pool(c.icrc, c.fake, FEE_MEDIUM);
        let owner = alice();
        let id = add_from(c, &pool, owner, false, [100_000_000; 2], |from| {
            let args = open_args(&pool, (-600, 600), amounts(100_000_000, 100_000_000), from);
            c.open_position(owner.owner, &args)
        })
        .position_id;
        // About 3,000 of fees in each token: at or below one fee, above the other.
        c.move_price(&pool, pool.token0, 1_000_000);
        c.move_price(&pool, pool.token1, 1_000_000);
        let view = c.position(id).unwrap();
        let owed = [raw(&view.tokens_owed0), raw(&view.tokens_owed1)];
        let before = (holdings(c, &pool, owner), reserves_of(c, &pool));
        let collected = c
            .collect_fees(owner.owner, &collect_args(id, to_wallet(owner)))
            .expect("the collection failed");
        took_out(c, &pool, owner, true, owed, &collected.deliveries, before);
        let kinds: Vec<bool> = collected
            .deliveries
            .iter()
            .map(|delivery| matches!(delivery, Delivery::Wallet(_)))
            .collect();
        assert_eq!(kinds.len(), 2);
        assert!(
            kinds.contains(&true) && kinds.contains(&false),
            "{:?}",
            collected.deliveries
        );

        // A sliver of liquidity: about 5,000 of each token.
        let before = (holdings(c, &pool, owner), reserves_of(c, &pool));
        let removed = c
            .remove_liquidity(
                owner.owner,
                &remove_args(id, Some(170_000), to_wallet(owner)),
            )
            .expect("the removal failed");
        let totals = [
            raw(&removed.amount0) + raw(&removed.fees0),
            raw(&removed.amount1) + raw(&removed.fees1),
        ];
        took_out(c, &pool, owner, true, totals, &removed.deliveries, before);
        assert_eq!(removed.deliveries.len(), 2);
    });
}

fn reserves_of(c: &CustodyEnv, pool: &Pool) -> [u128; 2] {
    let view = c.pool_view(pool);
    [raw(&view.reserve0), raw(&view.reserve1)]
}

/// The memo bytes a fake ledger got with the `n`-th call it received from now on.
fn memo_of(arg: &ReceivedArg) -> Vec<u8> {
    let memo = match arg {
        ReceivedArg::Transfer(arg) => arg.memo.clone(),
        ReceivedArg::TransferFrom(arg) => arg.memo.clone(),
    };
    memo.expect("the call has a memo").0.to_vec()
}

#[test]
fn hardening_3_every_transfer_of_a_liquidity_call_names_its_purpose_its_event_and_its_memo() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let tokens = [pool.token0, pool.token1];
        let owner = alice();
        let received = |token: Token| c.fake_ledger(token).received();
        let calls = tokens.map(|token| received(token).len());

        // An open from the wallet: each deposit's memo is the deposit prefix and the call's
        // attempt number, and the open's own event names each deposit with that memo.
        fund(c, &pool, owner, true, [1_000_000; 2]);
        let args = open_args(
            &pool,
            (-600, 1_200),
            amounts(1_000_000, 1_000_000),
            from_wallet(owner),
        );
        let opened = c
            .open_position(owner.owner, &args)
            .expect("the open failed");
        let event: Event = c.events_since(opened.event_id).remove(0);
        let EventKind::LiquidityAdded(added) = &event.kind else {
            panic!("not LiquidityAdded: {:?}", event.kind);
        };
        for (i, token) in tokens.into_iter().enumerate() {
            let got = received(token);
            let ReceivedArg::TransferFrom(_) = &got[calls[i]].arg else {
                panic!("not a deposit: {:?}", got[calls[i]]);
            };
            let memo = memo_of(&got[calls[i]].arg);
            assert_eq!(memo.len(), 16);
            assert_eq!(memo[..8], DEPOSIT_MEMO_PREFIX);
            assert!(added
                .deposits
                .iter()
                .any(|deposit| deposit.memo.to_vec() == memo));
        }
        // The unused part goes back: its record, written by the open's own event, names the
        // add, and its memo is the withdrawal prefix and its transfer id.
        let refund = opened
            .refunds
            .iter()
            .find_map(|delivery| match delivery {
                Delivery::Wallet(withdrawal) => Some(withdrawal.clone()),
                _ => None,
            })
            .expect("a withdrawal of the unused part");
        let id = TransferId(refund.transfer_id);
        let record = event
            .changes
            .transfers
            .iter()
            .find(|(row, _)| *row == id)
            .and_then(|(_, record)| record.clone())
            .expect("the open's event writes the refund's record");
        assert_eq!(
            (record.purpose, record.event),
            (Purpose::AddLiquidity, EventId(opened.event_id))
        );
        assert_eq!(record.memo, memo(id));
        let refunded = tokens
            .into_iter()
            .find(|token| token.ledger == refund.token)
            .unwrap();
        let sent = received(refunded);
        assert_eq!(memo_of(&sent.last().unwrap().arg), memo(id).to_vec());

        // A collection and a removal to the wallet, their answers held: each open withdrawal
        // names its purpose, the call's own event and its memo.
        c.move_price(&pool, pool.token0, 100_000);
        c.move_price(&pool, pool.token1, 100_000);
        let id = opened.position_id;
        let calls_of: [(&str, TransferPurpose); 2] = [
            ("collect_fees", TransferPurpose::CollectFees),
            ("remove_liquidity", TransferPurpose::RemoveLiquidity),
        ];
        for (method, purpose) in calls_of {
            let start = c.event_count();
            let call = match method {
                "collect_fees" => submit_held(
                    c,
                    &tokens,
                    owner,
                    method,
                    &collect_args(id, to_wallet(owner)),
                ),
                _ => submit_held(
                    c,
                    &tokens,
                    owner,
                    method,
                    &remove_args(id, None, to_wallet(owner)),
                ),
            };
            let open = c.transfers();
            assert_eq!(open.len(), 2, "{open:?}");
            for transfer in &open {
                assert_eq!(transfer.purpose, purpose);
                assert_eq!(transfer.event_id, start);
                assert_eq!(transfer.memo, memo(TransferId(transfer.id)).to_vec());
            }
            release(c, &tokens);
            let reply: Result<Vec<u8>, _> = c.raw_outcome(call);
            assert!(reply.is_ok());
        }
        assert!(c.transfers().is_empty());

        // A lost deposit answer: its record names the add, the event that saved it, and a memo
        // of the deposit prefix and the attempt number.
        c.ready_to_deposit(pool.token0, owner, 1_000_000);
        let args = open_args(&pool, (60, 600), amounts(1_000_000, 0), from_wallet(owner));
        c.lose_next_ledger_reply(1);
        let reply = c.open_position(owner.owner, &args);
        let Err(AddLiquidityError::DepositPending { transfer_ids, .. }) = reply else {
            panic!("not pending: {reply:?}");
        };
        let lost = c
            .transfer(transfer_ids[0])
            .expect("the lost deposit has a record");
        assert_eq!(lost.purpose, TransferPurpose::AddLiquidity);
        assert_eq!(lost.memo[..8], DEPOSIT_MEMO_PREFIX);
        assert!(matches!(
            c.events_since(lost.event_id).remove(0).kind,
            EventKind::DepositStarted { .. }
        ));
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
    });
}

#[test]
fn hardening_18_a_liquidity_call_moves_only_its_own_amounts_back_to_the_account_that_paid() {
    with_custody(|c| {
        let pool = c.create_pool(c.icrc, c.fake, FEE_MEDIUM);
        let payer = sub(alice().owner, 3);
        // Others of the same principal and other principals hold both tokens in the DEX.
        let others = [alice(), sub(alice().owner, 4), bob()];
        for account in others {
            c.deposit_ok(pool.token0, account, 1_000_000);
            c.deposit_ok(pool.token1, account, 1_000_000);
        }
        let of_others = || others.map(|account| holdings(c, &pool, account));
        let before = of_others();
        // From the payer's wallet subaccount: the unused part goes back there by the rule.
        let opened = add_from(c, &pool, payer, true, [10_000_000; 2], |from| {
            let args = open_args(&pool, (-600, 1_200), amounts(10_000_000, 10_000_000), from);
            c.open_position(payer.owner, &args)
        });
        assert!(!opened.refunds.is_empty());
        assert_eq!(of_others(), before);
        let id = opened.position_id;
        let held = (holdings(c, &pool, payer), reserves_of(c, &pool));
        let removed = c
            .remove_liquidity(payer.owner, &remove_args(id, None, to_wallet(payer)))
            .expect("the removal failed");
        let totals = [
            raw(&removed.amount0) + raw(&removed.fees0),
            raw(&removed.amount1) + raw(&removed.fees1),
        ];
        took_out(c, &pool, payer, true, totals, &removed.deliveries, held);
        assert_eq!(of_others(), before);
    });
}

#[test]
fn hardening_24_collect_with_no_token0_fees_still_pays_token1_with_its_own_fee() {
    with_custody(|c| {
        let odd = c.add_fake(37);
        let pool = c.create_pool(c.fake, odd, FEE_MEDIUM);
        let owner = alice();
        let id = add_from(c, &pool, owner, false, [10_000_000; 2], |from| {
            let args = open_args(&pool, (-600, 600), amounts(10_000_000, 10_000_000), from);
            c.open_position(owner.owner, &args)
        })
        .position_id;
        // Only token1 is ever paid in, so only token1 earns fees.
        c.move_price(&pool, pool.token1, 1_000_000);
        let view = c.position(id).unwrap();
        let owed1 = raw(&view.tokens_owed1);
        assert_eq!(raw(&view.tokens_owed0), 0);
        assert!(owed1 > pool.token1.fee);
        let wallet = c.wallet(pool.token1, owner);
        let collected = c
            .collect_fees(owner.owner, &collect_args(id, to_wallet(owner)))
            .expect("the collection failed");
        assert_eq!((raw(&collected.fees0), raw(&collected.fees1)), (0, owed1));
        let [Delivery::Wallet(withdrawal)] = &collected.deliveries[..] else {
            panic!("not one withdrawal: {:?}", collected.deliveries);
        };
        assert_eq!(withdrawal.token, pool.token1.ledger);
        assert_eq!(raw(&withdrawal.fee), pool.token1.fee);
        assert_eq!(raw(&withdrawal.amount), owed1 - pool.token1.fee);
        assert_eq!(
            c.wallet(pool.token1, owner),
            wallet + owed1 - pool.token1.fee
        );
    });
}

#[test]
fn hardening_27_create_pool_calls_no_ledger_and_refuses_at_once() {
    with_custody(|c| {
        let all = [c.icrc, c.fake, c.fake_other];
        let fakes = [c.fake, c.fake_other];
        let calls = fakes.map(|token| c.fake_ledger(token).received().len());
        for token in all {
            c.stop_ledger(token);
        }
        // Each call finishes in the round it runs: it waits for no other canister.
        let in_one_round = |key: PoolKey, sqrt_price_x96: Nat| -> create_pool::Response {
            let args = CreatePoolArgs {
                pool: key,
                sqrt_price_x96,
            };
            let call = c.submit(bob().owner, "create_pool", &args);
            c.rounds(1);
            assert!(c.finished(&call), "create_pool waited");
            c.outcome(call)
        };
        let pool = Pool::new(c.fake, c.fake_other, FEE_MEDIUM);
        assert!(in_one_round(pool.key, price_one()).is_ok());
        let again = in_one_round(pool.key, price_one());
        assert_eq!(
            again,
            Err(CreatePoolError::PoolAlreadyInitialized { pool_id: 0 })
        );
        let unapproved = in_one_round(with_unapproved(pool.key), price_one());
        assert_eq!(
            unapproved,
            Err(CreatePoolError::TokenNotApproved { token: user(99) })
        );
        let tier = PoolKey {
            fee: 2_500,
            ..pool.key
        };
        let no_tier = in_one_round(tier, price_one());
        assert_eq!(
            no_tier,
            Err(CreatePoolError::FeeTierNotFound { fee: 2_500 })
        );
        let other = Pool::new(c.fake, c.icrc, FEE_MEDIUM);
        let bad_price = in_one_round(other.key, nat(0));
        assert_eq!(
            bad_price,
            Err(CreatePoolError::InvalidSqrtPrice {
                sqrt_price_x96: nat(0)
            })
        );
        for token in all {
            c.start_ledger(token);
        }
        assert_eq!(
            fakes.map(|token| c.fake_ledger(token).received().len()),
            calls
        );
    });
}

#[test]
fn hardening_31_pool_created_names_its_creator() {
    with_custody(|c| {
        let pairs = [(bob(), (c.fake, c.fake_other)), (carol(), (c.fake, c.icrc))];
        for (creator, (a, b)) in pairs {
            let start = c.event_count();
            let key = Pool::new(a, b, FEE_MEDIUM).key;
            let view = c.create_pool_as(creator.owner, key, price_one()).unwrap();
            assert_eq!(view.created_event, start);
            let created = c.events_since(start);
            assert_eq!(created.len(), 1);
            assert_eq!(created[0].caller, creator.owner);
            assert!(matches!(created[0].kind, EventKind::PoolCreated { .. }));
        }
    });
}

#[test]
fn hardening_42_a_swap_costs_linearly_in_the_ticks_it_crosses() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
        // One position a tick: [k, k + 1] for k in 0..1,100, all token0.
        let positions = 1_100;
        c.fund_provider(&pool, 1_000 * positions, 1_000);
        let ranges: Vec<(i32, i32)> = (0..positions as i32).map(|k| (k, k + 1)).collect();
        c.ladder(&pool, &ranges, 1_000, 1_000);
        let payer = alice();
        c.deposit_ok(pool.token1, payer, 10_000_000_000);
        // Up the ladder by `ticks` positions' token0, measured, then back down. The maximum is
        // what the DEX balance holds, as the door requires; the swaps take far less.
        let measure = |ticks: u128| -> (u128, u128) {
            let route = exact_output(
                pool.token0,
                &[(pool.token1, FEE_LOWEST)],
                ticks * 1_000 - 500,
                c.balance(payer, pool.token1),
            );
            let args = swap_args(route, from_dex(payer), to_dex(payer));
            let (reply, cost) =
                c.instructions_of::<_, swap::Response>(payer.owner, "swap", &args, 0);
            let ok = reply.expect("the swap up failed");
            let crossed = u128::from(ok.hops[0].initialized_ticks_crossed);
            let back = exact_input(
                pool.token0,
                &[(pool.token1, FEE_LOWEST)],
                raw(&ok.amount_out),
                0,
            );
            let back = c.swap(
                payer.owner,
                &swap_args(back, from_dex(payer), to_dex(payer)),
            );
            assert!(back.is_ok(), "{back:?}");
            (crossed, cost)
        };
        let points = [250, 500, 1_000].map(measure);
        let slope = |(a, b): ((u128, u128), (u128, u128))| (b.1 - a.1) / (b.0 - a.0);
        let (first, second) = (slope((points[0], points[1])), slope((points[1], points[2])));
        println!("hardening 42: {points:?}: {first} then {second} instructions a crossing");
        assert!(
            first * 100 <= second * 110 && second * 100 <= first * 110,
            "the cost of a crossing went from {first} to {second}"
        );
    });
}

#[test]
fn hardening_65_unused_input_of_a_wallet_exact_output_goes_back_or_stays_at_or_below_the_fee() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (token_in, token_out) = (pool.token0, pool.token1);
        let payer = sub(alice().owner, 6);
        let inputs = [(token_in, FEE_MEDIUM)];
        for spare in [1_000, token_in.fee, 3] {
            let quote = QuoteArgs::ExactOutput {
                token_out: token_out.ledger,
                path: path(&inputs),
                amount_out: nat(100_000),
            };
            let used = raw(&c.quote(&quote).unwrap().amount_in);
            let maximum = used + spare;
            c.ready_to_deposit(token_in, payer, maximum);
            let (wallet, balance) = (c.wallet(token_in, payer), c.balance(payer, token_in));
            let route = exact_output(token_out, &inputs, 100_000, maximum);
            let ok = c
                .swap(
                    payer.owner,
                    &swap_args(route, from_wallet(payer), to_dex(payer)),
                )
                .expect("the swap failed");
            assert_eq!(raw(&ok.amount_in), used);
            let paid = wallet - maximum - token_in.fee;
            match ok.refund {
                Some(Delivery::Wallet(refund)) if spare > token_in.fee => {
                    assert_eq!(refund.to, wire(payer));
                    assert_eq!(raw(&refund.amount), spare - token_in.fee);
                    assert!(matches!(refund.status, WithdrawalStatus::Completed { .. }));
                    assert_eq!(c.wallet(token_in, payer), paid + spare - token_in.fee);
                    assert_eq!(c.balance(payer, token_in), balance);
                }
                Some(Delivery::DexBalance(credit)) if spare <= token_in.fee => {
                    assert_eq!((credit.account, raw(&credit.amount)), (wire(payer), spare));
                    assert_eq!(c.wallet(token_in, payer), paid);
                    assert_eq!(c.balance(payer, token_in), balance + spare);
                }
                other => panic!("spare {spare}: {other:?}"),
            }
        }
    });
}

#[test]
fn hardening_66_the_minimum_of_a_wallet_delivery_counts_what_lands_after_the_fee() {
    with_custody(|c| {
        // The ICRC token comes out: its fee of 10,000 shows.
        c.liquid_pool(c.fake, c.icrc, FEE_MEDIUM);
        let (token_in, token_out) = (c.fake, c.icrc);
        let payer = alice();
        c.deposit_ok(token_in, payer, 10_000_000);
        let hop = [(token_out, FEE_MEDIUM)];
        let made = |c: &CustodyEnv| {
            let route = exact_input(token_in, &hop, 1_000_000, 0);
            raw(&c.quote(&quote_of(&route)).unwrap().amount_out)
        };
        let lands = made(c) - token_out.fee;
        let route = exact_input(token_in, &hop, 1_000_000, lands + 1);
        let args = swap_args(route, from_dex(payer), to_wallet(payer));
        let refusal = SwapFailure::TooLittleReceived {
            amount_out: nat(lands),
            amount_out_minimum: nat(lands + 1),
        };
        // The door runs the swap's slippage check and refuses it, for nothing.
        door_refuses(c, payer, &args, &refusal);
        let wallet = c.wallet(token_out, payer);
        let route = exact_input(token_in, &hop, 1_000_000, lands);
        let ok = c
            .swap(
                payer.owner,
                &swap_args(route, from_dex(payer), to_wallet(payer)),
            )
            .expect("the swap failed");
        assert_eq!(raw(&ok.amount_out), lands);
        assert_eq!(c.wallet(token_out, payer), wallet + lands);
        // To a DEX balance all of it counts.
        let whole = made(c);
        let balance = c.balance(payer, token_out);
        let route = exact_input(token_in, &hop, 1_000_000, whole);
        let ok = c
            .swap(
                payer.owner,
                &swap_args(route, from_dex(payer), to_dex(payer)),
            )
            .expect("the swap failed");
        assert_eq!(raw(&ok.amount_out), whole);
        assert_eq!(c.balance(payer, token_out), balance + whole);
    });
}

#[test]
fn hardening_67_quotes_refuse_every_route_a_swap_refuses() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (a, b) = (pool.token0, pool.token1);
        // Approved tokens without pools, and one never approved.
        let spare = [
            c.add_fake(FAKE_FEE),
            c.add_fake(FAKE_FEE),
            c.add_fake(FAKE_FEE),
        ];
        let unapproved = Token {
            ledger: user(99),
            ..c.fake
        };
        let payer = alice();
        c.deposit_ok(a, payer, 1_000_000);
        let long: Vec<(Token, u32)> = [b, spare[0], spare[1], spare[2], c.icrc]
            .iter()
            .map(|token| (*token, FEE_MEDIUM))
            .collect();
        let key = Pool::new(a, spare[0], FEE_MEDIUM).key;
        let cases = [
            (exact_input(a, &[], 1_000, 0), SwapFailure::EmptyPath),
            (
                exact_input(a, &long, 1_000, 0),
                SwapFailure::PathTooLong { max: 4, len: 5 },
            ),
            (
                exact_input(a, &[(b, FEE_MEDIUM), (a, FEE_MEDIUM)], 1_000, 0),
                SwapFailure::RepeatedToken { token: a.ledger },
            ),
            (
                exact_input(a, &[(b, 2_500)], 1_000, 0),
                SwapFailure::FeeTierNotFound { fee: 2_500 },
            ),
            (
                exact_input(a, &[(spare[0], FEE_MEDIUM)], 1_000, 0),
                SwapFailure::PoolNotInitialized { pool: key },
            ),
            (
                exact_input(a, &[(unapproved, FEE_MEDIUM)], 1_000, 0),
                SwapFailure::TokenNotApproved { token: user(99) },
            ),
            (
                exact_input(a, &[(b, FEE_MEDIUM)], 0, 0),
                SwapFailure::AmountZero,
            ),
        ];
        // By ingress the door refuses each swap for nothing; from a canister the swap method
        // refuses it, and the replicated quote answers as the query does.
        let caller = caller_canister(&c.dex);
        for (route, failure) in cases {
            let args = swap_args(route.clone(), from_dex(payer), to_dex(payer));
            door_refuses(c, payer, &args, &failure);
            let swapped = from_canister(c, &caller, &args);
            assert_eq!(
                swapped,
                Err(SwapError::Rejected(failure.clone())),
                "{route:?}"
            );
            let quote = quote_of(&route);
            assert_eq!(c.quote(&quote), Err(failure.clone()));
            assert_eq!(
                c.quote_many(std::slice::from_ref(&quote)),
                vec![Err(failure.clone())]
            );
            let (replicated, _): (quote::Response, u128) =
                c.dex.canister_call(&caller, "quote", &quote);
            assert_eq!(replicated, Err(failure));
        }
    });
}

#[test]
fn hardening_72_a_refund_goes_back_to_the_exact_wallet_account_that_paid() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let token = pool.token0;
        let payer = sub(alice().owner, 9);
        let neighbours = [alice(), sub(alice().owner, 8)];
        for account in neighbours {
            c.mint(token, account, 5_000);
        }
        let amount = 1_000_000;
        let hop = [(pool.token1, FEE_MEDIUM)];
        let out = raw(&c
            .quote(&quote_of(&exact_input(token, &hop, amount, 0)))
            .unwrap()
            .amount_out);
        c.ready_to_deposit(token, payer, amount);
        let wallet = c.wallet(token, payer);
        let args = swap_args(
            exact_input(token, &hop, amount, out),
            from_wallet(payer),
            to_dex(payer),
        );
        let call = submit_held(c, &[token], payer, "swap", &args);
        c.move_price(&pool, token, DEPTH / 10);
        release(c, &[token]);
        let reply: swap::Response = c.outcome(call);
        let Err(SwapError::Refunded { refund, .. }) = reply else {
            panic!("not refunded: {reply:?}");
        };
        let Delivery::Wallet(refund) = *refund else {
            panic!("not a withdrawal: {refund:?}");
        };
        assert_eq!(
            (refund.to, raw(&refund.amount)),
            (wire(payer), amount - token.fee)
        );
        assert_eq!(c.wallet(token, payer), wallet - 2 * token.fee);
        for account in neighbours {
            assert_eq!(
                (c.wallet(token, account), c.balance(account, token)),
                (5_000, 0)
            );
        }
    });
}

/// Three swaps from bob's DEX balance to alice's wallet whose withdrawals end three ways:
/// completed; refused by the ledger, so the tokens go back to bob's DEX balance; and lost,
/// left to the settle timer. They pay the `Dfinity` fake token, whose lost answers the timer
/// sends again. Returns the token paid, the event count before them and the three replies.
fn three_withdrawals(c: &CustodyEnv) -> (Token, u64, [SwapOk; 3]) {
    c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
    let (token_in, token_out) = (c.fake_other, c.fake);
    c.deposit_ok(token_in, bob(), 3_000_000);
    let route = exact_input(token_in, &[(token_out, FEE_MEDIUM)], 1_000_000, 0);
    let args = swap_args(route, from_dex(bob()), to_wallet(alice()));
    let start = c.event_count();
    let completed = c.swap(bob().owner, &args).expect("the first swap failed");
    let refusal = TransferFromError::GenericError {
        error_code: nat(7),
        message: "not now".to_string(),
    };
    c.fake_ledger(token_out)
        .fail_next(Method::Transfer, refusal, 1);
    let failed = c.swap(bob().owner, &args).expect("the second swap failed");
    c.lose_next_ledger_reply(1);
    let lost = c.swap(bob().owner, &args).expect("the third swap failed");
    (token_out, start, [completed, failed, lost])
}

/// Lets the settle timer send the lost withdrawal again once the call timeout has passed.
fn settle_lost(c: &CustodyEnv) {
    c.advance(TIMEOUT_SECONDS);
    c.run_settle_timer();
    c.run_settle_timer();
}

#[test]
fn hardening_73_a_committed_swap_replies_ok_with_its_withdrawal_settled_failed_or_pending() {
    with_custody(|c| {
        let (token, start, [completed, failed, lost]) = three_withdrawals(c);
        let [sent, refused, pending] = [&completed, &failed, &lost].map(withdrawal_of);
        assert!(matches!(sent.status, WithdrawalStatus::Completed { .. }));
        let WithdrawalStatus::Failed(TransferError::GenericError { .. }) = refused.status else {
            panic!("not failed: {refused:?}");
        };
        assert_eq!(pending.status, WithdrawalStatus::Pending);
        // The refused one went back to the payer's DEX balance, amount and fee.
        assert_eq!(
            c.balance(bob(), token),
            raw(&refused.amount) + raw(&refused.fee)
        );
        settle_lost(c);
        assert!(c.transfers().is_empty());
        assert_eq!(
            c.wallet(token, alice()),
            raw(&sent.amount) + raw(&pending.amount)
        );
        // One swap a call: a retry would be a new swap, never this one again.
        let swaps = c.picked_since(start, |kind| {
            matches!(kind, EventKind::Swapped(_)).then_some(())
        });
        assert_eq!(swaps.len(), 3);
    });
}

#[test]
fn hardening_75_a_trap_after_the_deposit_leaves_it_to_the_settle_timer_which_sends_it_back() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let token = pool.token0;
        let payer = alice();
        let amount = 100_000;
        c.ready_to_deposit(token, payer, amount);
        let wallet = c.wallet(token, payer);
        let start = c.event_count();
        c.trap_after_next_ledger_call();
        let route = exact_input(token, &[(pool.token1, FEE_MEDIUM)], amount, 0);
        let call = c.submit(
            payer.owner,
            "swap",
            &swap_args(route, from_wallet(payer), to_dex(payer)),
        );
        assert!(c.raw_outcome(call).is_err());
        // The deposit landed and nothing swapped.
        assert_eq!(c.wallet(token, payer), wallet - amount - token.fee);
        c.advance(TIMEOUT_SECONDS);
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(token, payer), wallet - 2 * token.fee);
        assert_eq!(c.balance(payer, token), 0);
        let kinds = c.kinds_since(start);
        assert!(!kinds
            .iter()
            .any(|kind| matches!(kind, EventKind::Swapped(_))));
        assert!(kinds
            .iter()
            .any(|kind| matches!(kind, EventKind::DepositRefunded { .. })));
    });
}

#[test]
fn hardening_77_each_withdrawal_outcome_of_a_swap_is_its_own_event_after_the_swap() {
    with_custody(|c| {
        let (_, _, replies) = three_withdrawals(c);
        settle_lost(c);
        for (ok, outcome) in replies.iter().zip(["settled", "failed", "pending"]) {
            let id = TransferId(withdrawal_of(ok).transfer_id);
            let after: Vec<(u64, EventKind)> = c
                .events_since(ok.event_id)
                .into_iter()
                .zip(ok.event_id..)
                .map(|(event, number)| (number, event.kind))
                .collect();
            assert!(matches!(after[0].1, EventKind::Swapped(_)));
            let of_it = |kind: &EventKind| match kind {
                EventKind::TransferSettled { transfer, .. } => {
                    (*transfer == id).then_some("settled")
                }
                EventKind::TransferFailed { transfer, .. } => (*transfer == id).then_some("failed"),
                EventKind::TransferPending { transfer, .. } => {
                    (*transfer == id).then_some("pending")
                }
                _ => None,
            };
            let first = after
                .iter()
                .find_map(|(number, kind)| of_it(kind).map(|name| (*number, name)));
            let (number, name) = first.expect("the withdrawal's outcome has an event");
            assert!(number > ok.event_id);
            assert_eq!(name, outcome);
        }
    });
}

#[test]
fn hardening_86_a_swap_withdrawal_uses_the_fee_of_the_token_it_pays() {
    with_custody(|c| {
        // Three fees: 10,000 in, 10 between, 37 out.
        let odd = c.add_fake(37);
        c.liquid_pool(c.icrc, c.fake, FEE_MEDIUM);
        c.liquid_pool(c.fake, odd, FEE_MEDIUM);
        let payer = alice();
        c.deposit_ok(c.icrc, payer, 10_000_000);
        let hops = [(c.fake, FEE_MEDIUM), (odd, FEE_MEDIUM)];
        let made = raw(&c
            .quote(&quote_of(&exact_input(c.icrc, &hops, 1_000_000, 0)))
            .unwrap()
            .amount_out);
        let route = exact_input(c.icrc, &hops, 1_000_000, made - 37);
        let ok = c
            .swap(
                payer.owner,
                &swap_args(route, from_dex(payer), to_wallet(bob())),
            )
            .expect("the swap failed");
        let withdrawal = withdrawal_of(&ok);
        assert_eq!((withdrawal.token, raw(&withdrawal.fee)), (odd.ledger, 37));
        assert_eq!(raw(&withdrawal.amount), made - 37);
        assert_eq!(c.wallet(odd, bob()), made - 37);
    });
}

#[test]
fn hardening_87_the_closing_checks_rerun_the_log_and_catch_what_it_does_not_explain() {
    with_custody(|c| {
        let pool = c.liquid_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let payer = alice();
        c.deposit_ok(pool.token0, payer, 1_000_000);
        let route = exact_input(pool.token0, &[(pool.token1, FEE_MEDIUM)], 100_000, 0);
        assert!(c
            .swap(
                payer.owner,
                &swap_args(route, from_dex(payer), to_dex(payer))
            )
            .is_ok());
        // The rerun covers the engine events of the log.
        let log = invariants::download_event_log(&c.dex);
        let events: Vec<Event> = log
            .blocks
            .iter()
            .map(|bytes| events::decode(bytes).expect("an event does not decode"))
            .collect();
        let report = replay::rerun(&events).expect("the log does not re-run");
        assert!(report.rerun >= 3, "{} engine events re-run", report.rerun);
        assert_eq!(report.divergences, vec![]);
        invariants::check(&c.dex);

        // A config the log does not explain fails the rebuild check.
        let unpaused = c.dex.replace_config_bytes(Vec::new());
        assert!(c.dex.replace_config_bytes(unpaused.clone()).is_empty());
        c.set_paused(PauseState {
            swaps: true,
            ..PauseState::default()
        });
        let paused = c.dex.replace_config_bytes(unpaused);
        let caught = catch_unwind(AssertUnwindSafe(|| invariants::check(&c.dex)));
        assert!(
            caught.is_err(),
            "the rebuild check missed a config written outside the log"
        );
        c.dex.replace_config_bytes(paused);
        c.set_paused(PauseState::default());
        invariants::check(&c.dex);

        // Tokens the books do not explain fail the solvency check.
        c.mint(pool.token0, c.dex_account(), 1_000);
        let caught = catch_unwind(AssertUnwindSafe(|| invariants::check(&c.dex)));
        assert!(
            caught.is_err(),
            "the solvency check missed tokens outside the books"
        );
        c.skip_solvency(pool.token0);
    });
}
