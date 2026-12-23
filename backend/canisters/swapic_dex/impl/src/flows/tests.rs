use std::collections::BTreeMap;
use std::num::NonZeroU128;

use alloy_primitives::U256;
use candid::Nat;
use proptest::prelude::*;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::SwapFailure;
use swapic_dex_core::events::DepositReceipt;
use swapic_dex_core::invariants;
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{PositionId, TransferId};

use swapic_dex_core::types::Limits;

use super::testkit::*;
use super::*;
use crate::custody::{DepositOutcome, TakenDeposit};
use crate::state::{read_state, CommitError};
use crate::testing::{ledger, user, TestEnv};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::types::Account;

fn block(byte: u8, index: u128) -> DepositBlock {
    DepositBlock {
        token: ledger(byte),
        block_index: Nat::from(index),
    }
}

#[test]
fn a_zero_amount_needs_no_deposit() {
    let requests = deposit_requests(
        alice(),
        Purpose::AddLiquidity,
        [(TokenId(1), 5), (TokenId(2), 0), (TokenId(3), 7)],
    );
    let request = |token, amount| DepositRequest {
        token: TokenId(token),
        from: alice(),
        amount: NonZeroU128::new(amount).unwrap(),
        purpose: Purpose::AddLiquidity,
    };
    assert_eq!(requests, [request(1, 5), request(3, 7)]);
}

#[test]
fn only_a_call_that_reaches_a_ledger_is_admitted() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    set_limits(&env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 1
    });
    assert!(admit(&custody, user(1), &[]).unwrap().is_none());
    let opening = Opening::Withdrawal {
        token,
        ledger: ledger(1),
    };
    let guard = admit(&custody, user(1), &[opening]).unwrap();
    assert!(guard.is_some());
    assert_eq!(
        admit(&custody, user(1), &[opening]).map(|_| ()),
        Err(CommonError::TooManyInFlight)
    );
    assert!(
        admit(&custody, user(1), &[]).unwrap().is_none(),
        "never waits"
    );
}

#[test]
fn a_landed_deposit_is_named_by_its_ledger_and_block() {
    let (custody, env, icrc) = setup();
    let token = approve(&env, 1);
    icrc.reply_transfer_from(executed_at(5));
    let requests = deposit_requests(alice(), Purpose::Swap, [(token, 1_000)]);
    let Some(DepositOutcome::Landed(landed)) = run(custody.deposit_all_unchecked(requests)).pop()
    else {
        panic!("the deposit lands");
    };
    let landed = [landed];
    assert_eq!(
        deposit_blocks(&landed, &[(TokenId(9), ledger(9)), (token, ledger(1))]),
        [block(1, 5)]
    );
    let unknown = DepositBlock {
        token: Principal::anonymous(),
        block_index: Nat::from(5u8),
    };
    assert_eq!(deposit_blocks(&landed, &[]), [unknown]);
}

#[test]
fn a_failed_operation_is_the_refund_reason() {
    assert_eq!(
        operation_failed(&SwapFailure::EmptyPath),
        RefundReason::OperationFailed {
            error: ErrorText::new("EmptyPath"),
        }
    );
}

#[test]
fn every_commit_that_saved_nothing_is_an_internal_error_with_an_error_line() {
    let errors = [
        (SaveError::NotWaiting(4), "NotWaiting(4)"),
        (SaveError::Commit(CommitError::LogFull), "Commit(LogFull)"),
    ];
    for (error, what) in errors {
        let (failure, lines) = error_lines(|| unsaved_failure::<SwapFailure>(&error));
        assert_eq!(
            failure,
            SwapFailure::InternalError {
                message: "internal error".to_string(),
            }
        );
        assert_eq!(lines, [format!("internal error: {what}")]);
    }
}

#[test]
fn what_became_of_the_deposits_is_told_as_the_reply_tells_it() {
    let refund = WireDelivery::DexBalance(swapic_dex_api_canister::Credit {
        account: crate::wire::account_to_wire(&alice()),
        token: ledger(1),
        amount: Nat::from(5u8),
        balance_after: Nat::from(5u8),
    });
    let refunds = |taken| Refunds {
        deliveries: vec![refund.clone()],
        taken,
    };
    let blocks = [block(1, 5), block(2, 6)];
    assert_eq!(
        given_back(Ok(refunds(Vec::new())), &blocks),
        GivenBack::Refunded(vec![refund.clone()])
    );
    let receipt = DepositReceipt {
        token: TokenId(2),
        from: alice(),
        amount: 7,
        memo: [0; 16],
        block_index: 6,
    };
    let taken = vec![
        TakenDeposit {
            deposit: receipt,
            transfer: Some(TransferId(3)),
        },
        TakenDeposit {
            deposit: receipt,
            transfer: None,
        },
    ];
    assert_eq!(
        given_back(Ok(refunds(taken)), &blocks),
        GivenBack::Pending {
            transfer_ids: vec![3],
            refunds: vec![refund],
        }
    );
    // The reply carries a fixed text; only the log line names the blocks and the cause.
    let (given, lines) = error_lines(|| given_back(Err(SaveError::NotWaiting(2)), &blocks));
    assert_eq!(given, GivenBack::NotSaved(NOT_SAVED_MESSAGE.to_string()));
    let [line] = lines.as_slice() else {
        panic!("one error line: {lines:?}");
    };
    assert!(line.contains(&format!("{blocks:?}")), "{line}");
    assert!(line.contains("NotWaiting(2)"), "{line}");
}

// ICPSwap, 2 Dec 2026: random attack sequences. The attacker opens positions with 1 unit
// and the most liquidity one unit buys, next to the current tick and at the edges of the
// price range, swaps tiny and huge amounts both ways, swaps back, takes liquidity out to
// zero and collects fees, between honest swaps and positions. After every step each pool
// covers what its positions can take out, the books of every token add up to what was put
// in, and a refused step changed nothing.

/// The 0.3% pools of the attack, as ledger bytes: two at price 1 with an honest provider,
/// and one at the attacked pool's tick with none, where 1 unit buys 6.12e21 liquidity.
const ATTACK_POOLS: [(u8, u8); 3] = [(1, 2), (2, 3), (1, 3)];
const ATTACK_ROUTES: [&[u8]; 5] = [&[1, 2], &[2, 3], &[1, 2, 3], &[1, 3], &[2, 1, 3]];
/// The tick of the pool ICPSwap's attacker drained.
const ATTACK_TICK: i32 = 887_160;
/// The highest tick of a 0.3% pool.
const TOP: i32 = FULL_RANGE.1;

#[derive(Clone, Debug)]
enum AttackStep {
    /// The attacker opens a position with 1 unit: `at` 0 holds the current tick (1 unit of
    /// each token), 1 sits right above it (1 unit of token0), 2 right below it (1 unit of
    /// token1), 3 at the top of the price range and 4 at its bottom.
    OneUnit {
        pool: usize,
        at: u8,
    },
    Swap {
        honest: bool,
        route: usize,
        forward: bool,
        exact_in: bool,
        amount: u128,
    },
    /// The attacker swaps back what its last swap gave.
    SwapBack,
    /// The attacker takes out all or half of one of its positions.
    Decrease {
        pick: usize,
        all: bool,
    },
    Collect {
        pick: usize,
    },
    HonestOpen {
        pool: usize,
        lower: i32,
        width: i32,
        amount: u128,
    },
    HonestClose {
        pick: usize,
    },
}

fn attack_amount() -> impl Strategy<Value = u128> {
    prop_oneof![
        1u128..=100,
        (6u32..=30, 1u128..=9).prop_map(|(exponent, digit)| digit * 10u128.pow(exponent)),
    ]
}

fn attack_step() -> impl Strategy<Value = AttackStep> {
    prop_oneof![
        3 => (0..ATTACK_POOLS.len(), 0u8..5).prop_map(|(pool, at)| AttackStep::OneUnit { pool, at }),
        4 => (any::<bool>(), 0..ATTACK_ROUTES.len(), any::<bool>(), any::<bool>(), attack_amount())
            .prop_map(|(honest, route, forward, exact_in, amount)| AttackStep::Swap {
                honest,
                route,
                forward,
                exact_in,
                amount,
            }),
        2 => Just(AttackStep::SwapBack),
        2 => (any::<usize>(), any::<bool>()).prop_map(|(pick, all)| AttackStep::Decrease { pick, all }),
        2 => any::<usize>().prop_map(|pick| AttackStep::Collect { pick }),
        1 => (0..ATTACK_POOLS.len(), -100i32..100, 1i32..50, attack_amount()).prop_map(
            |(pool, lower, width, amount)| AttackStep::HonestOpen { pool, lower, width, amount }
        ),
        1 => any::<usize>().prop_map(|pick| AttackStep::HonestClose { pick }),
    ]
}

/// The attack world: alice attacks, bob provides and trades honestly.
struct Attack {
    custody: TestCustody,
    env: TestEnv,
    /// Each token's books once everyone holds tokens: nothing may make or lose a unit.
    books: BTreeMap<TokenId, u128>,
    /// The open positions of alice and of bob.
    positions: [Vec<u64>; 2],
    /// The route of alice's last swap and what it gave her.
    last_swap: Option<(Vec<u8>, u128)>,
}

impl Attack {
    fn new() -> Self {
        let (custody, env, _icrc) = setup();
        let tokens = [1, 2, 3].map(|byte| approve(&env, byte));
        set_protocol_fee(&env, 4);
        let mut honest = Vec::new();
        for pair in &ATTACK_POOLS[..2] {
            super::testkit::create_pool(&custody, pair.0, pair.1);
            honest.push(provide(&custody, &env, *pair, DEPTH).position_id);
        }
        let attacked = get_sqrt_price_at_tick(ATTACK_TICK).unwrap();
        create_pool_at(&custody, 1, 3, U256::from(attacked));
        for token in tokens {
            fund(&env, alice(), token, 10u128.pow(30));
            fund(&env, bob(), token, 10u128.pow(15));
        }
        let books = read_state(|state| invariants::holdings(&state.store)).unwrap();
        Self {
            custody,
            env,
            books,
            positions: [Vec::new(), honest],
            last_swap: None,
        }
    }

    /// Runs `call` with `account` as the caller.
    fn by<R>(&self, account: Account, call: impl FnOnce() -> R) -> R {
        self.env.set_caller(account.owner);
        let result = call();
        self.env.set_caller(alice().owner);
        result
    }

    /// Runs one step: `Ok` when it committed or had nothing to do, the refusal otherwise.
    fn step(&mut self, step: &AttackStep) -> Result<(), String> {
        match *step {
            AttackStep::OneUnit { pool, at } => {
                let pair = ATTACK_POOLS[pool];
                let low = pool_row(&key(pair.0, pair.1)).tick.div_euclid(60) * 60;
                let ((lower, upper), (amount0, amount1)) = match at {
                    0 => ((low, low + 60), (1, 1)),
                    1 => ((low + 60, low + 120), (1, 0)),
                    2 => ((low - 60, low), (0, 1)),
                    3 => ((TOP - 60, TOP), (1, 0)),
                    _ => ((-TOP, -TOP + 60), (0, 1)),
                };
                self.open(alice(), pair, (lower, upper), (amount0, amount1))
            }
            AttackStep::Swap {
                honest,
                route,
                forward,
                exact_in,
                amount,
            } => {
                let mut ledgers = ATTACK_ROUTES[route].to_vec();
                if !forward {
                    ledgers.reverse();
                }
                let who = if honest { bob() } else { alice() };
                self.swap(who, ledgers, exact_in, amount)
            }
            AttackStep::SwapBack => match self.last_swap.take() {
                Some((mut ledgers, got)) => {
                    ledgers.reverse();
                    self.swap(alice(), ledgers, true, got)
                }
                None => Ok(()),
            },
            AttackStep::Decrease { pick, all } => {
                let Some(id) = picked(&self.positions[0], pick) else {
                    return Ok(());
                };
                let liquidity = read_state(|state| state.store.position(PositionId(id)))
                    .map(|position| position.liquidity / 2);
                let args = api::remove_liquidity::RemoveLiquidityArgs {
                    position_id: id,
                    liquidity: if all { None } else { liquidity.map(Nat::from) },
                    amount0_min: Nat::from(0u8),
                    amount1_min: Nat::from(0u8),
                    to: to_dex(),
                    deadline: None,
                };
                let removed = run(remove_liquidity(&self.custody, &args));
                let removed = removed.map_err(|failure| format!("{failure:?}"))?;
                if removed.closed {
                    self.positions[0].retain(|open| *open != id);
                }
                Ok(())
            }
            AttackStep::Collect { pick } => {
                let Some(id) = picked(&self.positions[0], pick) else {
                    return Ok(());
                };
                let args = api::collect_fees::CollectFeesArgs {
                    position_id: id,
                    to: to_dex(),
                };
                let collected = run(collect_fees(&self.custody, &args));
                collected
                    .map(drop)
                    .map_err(|failure| format!("{failure:?}"))
            }
            AttackStep::HonestOpen {
                pool,
                lower,
                width,
                amount,
            } => {
                let range = (lower * 600, (lower + width) * 600);
                self.open(bob(), ATTACK_POOLS[pool], range, (amount, amount))
            }
            AttackStep::HonestClose { pick } => {
                let Some(id) = picked(&self.positions[1], pick) else {
                    return Ok(());
                };
                let args = api::remove_liquidity::RemoveLiquidityArgs {
                    position_id: id,
                    liquidity: None,
                    amount0_min: Nat::from(0u8),
                    amount1_min: Nat::from(0u8),
                    to: to_dex(),
                    deadline: None,
                };
                let removed = self.by(bob(), || run(remove_liquidity(&self.custody, &args)));
                removed.map_err(|failure| format!("{failure:?}"))?;
                self.positions[1].retain(|open| *open != id);
                Ok(())
            }
        }
    }

    fn open(
        &mut self,
        owner: Account,
        pair: (u8, u8),
        (tick_lower, tick_upper): (i32, i32),
        (amount0, amount1): (u128, u128),
    ) -> Result<(), String> {
        let args = api::open_position::OpenPositionArgs {
            tick_lower,
            tick_upper,
            ..open_args(pair, amount0, amount1, dex_balance())
        };
        let opened = self.by(owner, || run(open_position(&self.custody, &args)));
        match opened {
            Ok(ok) => {
                let index = usize::from(owner != alice());
                self.positions[index].push(ok.position_id);
                Ok(())
            }
            Err(api::open_position::AddLiquidityError::Rejected(failure)) => {
                Err(format!("{failure:?}"))
            }
            Err(other) => panic!("an open from a DEX balance reached a ledger: {other:?}"),
        }
    }

    fn swap(
        &mut self,
        who: Account,
        ledgers: Vec<u8>,
        exact_in: bool,
        amount: u128,
    ) -> Result<(), String> {
        let first = read_state(|state| state.store.token_by_ledger(&ledger(ledgers[0])));
        let most = balance(who, first.unwrap());
        let args = match exact_in {
            true => exact_input(&ledgers, amount, 0, dex_balance(), to_dex()),
            false => exact_output(&ledgers, amount, most.max(1), dex_balance(), to_dex()),
        };
        let swapped = self.by(who, || run(swap(&self.custody, &args)));
        match swapped {
            Ok(ok) => {
                if who == alice() {
                    let got = u128::try_from(&ok.amount_out.0).unwrap();
                    self.last_swap = Some((ledgers, got));
                }
                Ok(())
            }
            Err(api::swap::SwapError::Rejected(failure)) => Err(format!("{failure:?}")),
            Err(other) => panic!("a DEX balance swap reached a ledger: {other:?}"),
        }
    }

    /// Each pool covers what its positions can take out, the rows are sound, and the books
    /// of every token are what was put in.
    fn check(&self, step: &AttackStep) {
        read_state(|state| {
            let store = &state.store;
            assert_eq!(invariants::check(store), Vec::new(), "after {step:?}");
            assert_eq!(invariants::check_pools(store), Vec::new(), "after {step:?}");
            let books = invariants::holdings(store).unwrap();
            assert_eq!(books, self.books, "after {step:?}");
        });
    }
}

/// The position `pick` points at, if any is open.
fn picked(open: &[u64], pick: usize) -> Option<u64> {
    (!open.is_empty()).then(|| open[pick % open.len()])
}

fn attack(steps: &[AttackStep]) {
    let mut attack = Attack::new();
    for step in steps {
        let (rows, events) = (store_rows(), log_len());
        if let Err(refusal) = attack.step(step) {
            assert!(!refusal.contains("InternalError"), "{step:?}: {refusal}");
            assert_eq!(
                store_rows(),
                rows,
                "{step:?} was refused ({refusal}) yet changed the store"
            );
            assert_eq!(
                log_len(),
                events,
                "{step:?} was refused ({refusal}) yet wrote an event"
            );
        }
        attack.check(step);
    }
    assert_books();
}

proptest! {
    // A fresh canister costs most of a case, so the cases are few and long.
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn icpswap_2026_12_02_attack_sequences_keep_pools_solvent(
        steps in prop::collection::vec(attack_step(), 1..48)
    ) {
        // The canister state lives in thread locals: each sequence runs on a fresh canister
        // in a thread of its own.
        let ran = std::thread::spawn(move || attack(&steps)).join();
        if let Err(panic) = ran {
            std::panic::resume_unwind(panic);
        }
    }
}

/// Brings the canister's log just under the share it keeps for exits, as if the memory manager
/// had one byte less free than that share. A unit test's stable memory is a vector that cannot
/// grow to 256 GiB, so the test moves the share instead of filling the memory.
fn log_nearly_full() {
    crate::event_log::set_exit_room(read_state(|state| state.log.free_bytes()) + 1);
    assert!(!read_state(|state| state.has_entry_room()));
}

/// Tokens `ledger(1)` and `ledger(2)` and their 0.3% pool, where `bob()` has the only
/// position, of `DEPTH` of both; its id.
fn one_pool(custody: &TestCustody, env: &TestEnv) -> u64 {
    approve(env, 1);
    approve(env, 2);
    super::testkit::create_pool(custody, 1, 2);
    provide(custody, env, (1, 2), DEPTH).position_id
}

fn withdraw_args(byte: u8, amount: u128) -> api::withdraw::WithdrawArgs {
    api::withdraw::WithdrawArgs {
        token: ledger(byte),
        amount: Nat::from(amount),
        subaccount: None,
        to: None,
    }
}

fn remove_args(
    position_id: u64,
    liquidity: Option<u128>,
    to: api::Destination,
) -> api::remove_liquidity::RemoveLiquidityArgs {
    api::remove_liquidity::RemoveLiquidityArgs {
        position_id,
        liquidity: liquidity.map(Nat::from),
        amount0_min: Nat::from(0u8),
        amount1_min: Nat::from(0u8),
        to,
        deadline: None,
    }
}

/// Once the log is nearly full, every call that starts something new is refused with
/// `EventLogNearlyFull` before it calls a ledger, and nothing is written: swaps from either
/// source, a deposit, a new position from either source, an add to a position, a remove that
/// leaves liquidity in its position, and a pool creation.
#[test]
fn fix_log_room_new_entries_are_refused_and_write_nothing() {
    let (custody, env, icrc) = setup();
    let position = one_pool(&custody, &env);
    approve(&env, 3);
    let tokens = read_state(|state| [1, 2].map(|byte| state.store.token_by_ledger(&ledger(byte))));
    for token in tokens {
        fund(&env, alice(), token.unwrap(), 10_000);
        fund(&env, bob(), token.unwrap(), 10_000);
    }
    log_nearly_full();
    let (start, rows, calls) = (log_len(), store_rows(), icrc.calls().len());

    for from in [dex_balance(), wallet()] {
        let reply = run(swap(
            &custody,
            &exact_input(&[1, 2], 1_000, 0, from.clone(), to_dex()),
        ));
        assert_eq!(
            reply,
            Err(api::swap::SwapError::Rejected(
                SwapFailure::EventLogNearlyFull
            ))
        );
        let reply = run(open_position(
            &custody,
            &open_args((1, 2), 1_000, 1_000, from),
        ));
        assert_eq!(
            reply,
            Err(api::open_position::AddLiquidityError::Rejected(
                api::LiquidityFailure::EventLogNearlyFull
            ))
        );
    }
    let reply = run(custody.deposit(api::deposit::DepositArgs {
        token: ledger(1),
        amount: Nat::from(1_000u32),
        subaccount: None,
    }));
    assert_eq!(
        reply,
        Err(api::deposit::DepositError::Rejected(
            api::CommonError::EventLogNearlyFull
        ))
    );
    let reply = super::create_pool(
        &custody,
        &api::create_pool::CreatePoolArgs {
            pool: key(1, 3),
            sqrt_price_x96: crate::wire::nat_from_u256(PRICE_ONE),
        },
    );
    assert_eq!(
        reply,
        Err(api::create_pool::CreatePoolError::EventLogNearlyFull)
    );

    env.set_caller(bob().owner);
    let reply = run(add_liquidity(
        &custody,
        &api::add_liquidity::AddLiquidityArgs {
            position_id: position,
            amounts: amounts(1_000, 1_000),
            from: dex_balance(),
            deadline: None,
        },
    ));
    assert_eq!(
        reply,
        Err(api::open_position::AddLiquidityError::Rejected(
            api::LiquidityFailure::EventLogNearlyFull
        ))
    );
    for to in [to_dex(), to_wallet()] {
        let reply = run(remove_liquidity(
            &custody,
            &remove_args(position, Some(1_000), to),
        ));
        assert_eq!(reply, Err(api::LiquidityFailure::EventLogNearlyFull));
    }

    assert_eq!(log_len(), start);
    assert_eq!(store_rows(), rows);
    assert_eq!(icrc.calls().len(), calls, "no ledger was called");
    assert_books();
}

/// Once the log is nearly full, exits still commit: a withdrawal, a fee collection, a remove of
/// the whole position, each to a wallet or a DEX balance.
#[test]
fn fix_log_room_exits_go_on() {
    let (custody, env, icrc) = setup();
    let position = one_pool(&custody, &env);
    let token1 = read_state(|state| state.store.token_by_ledger(&ledger(1))).unwrap();
    fund(&env, alice(), token1, 100_000);
    let swapped = run(swap(
        &custody,
        &exact_input(&[1, 2], 50_000, 0, dex_balance(), to_dex()),
    ));
    assert!(swapped.is_ok(), "{swapped:?}");
    log_nearly_full();
    let start = log_len();

    icrc.reply_transfer(executed_at(1));
    let withdrawn = run(custody.withdraw(withdraw_args(1, 1_000)));
    assert!(withdrawn.is_ok(), "{withdrawn:?}");
    assert_eq!(balance(alice(), token1), 100_000 - 50_000 - 1_000 - 10);

    env.set_caller(bob().owner);
    let collected = run(collect_fees(
        &custody,
        &api::collect_fees::CollectFeesArgs {
            position_id: position,
            to: to_dex(),
        },
    ))
    .unwrap();
    assert!(collected.fees0 > 0u8, "{collected:?}");
    icrc.reply_transfer(executed_at(2));
    icrc.reply_transfer(executed_at(3));
    let removed = run(remove_liquidity(
        &custody,
        &remove_args(position, None, to_wallet()),
    ));
    assert!(removed.is_ok(), "{removed:?}");

    let kinds = events_since(start);
    assert!(
        matches!(
            &kinds[..],
            [
                EventKind::WithdrawStarted { .. },
                EventKind::TransferSettled { .. },
                EventKind::FeesCollected(_),
                EventKind::LiquidityRemoved(removed),
                EventKind::TransferSettled { .. },
                EventKind::TransferSettled { .. },
            ] if removed.closed
        ),
        "{kinds:?}"
    );
    assert_books();
}

/// A deposit sent to its ledger before the log was nearly full still settles: a deposit to the
/// DEX balance lands and is credited, and a wallet swap whose deposit lands is refused at its
/// commit and sends the deposit back.
#[test]
fn fix_log_room_a_started_deposit_still_settles() {
    let (custody, env, icrc) = setup();
    one_pool(&custody, &env);
    let token1 = read_state(|state| state.store.token_by_ledger(&ledger(1))).unwrap();
    let held_deposit = icrc.hold_transfer_from();
    let mut deposit = {
        let custody = custody.clone();
        start(async move {
            custody
                .deposit(api::deposit::DepositArgs {
                    token: ledger(1),
                    amount: Nat::from(1_000u32),
                    subaccount: None,
                })
                .await
        })
    };
    let carol = Account::new(user(0xC0), None);
    env.set_caller(carol.owner);
    let held_swap = icrc.hold_transfer_from();
    let mut swapping = {
        let custody = custody.clone();
        start(async move {
            swap(
                &custody,
                &exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet()),
            )
            .await
        })
    };
    log_nearly_full();
    let start = log_len();

    held_deposit.send(executed_at(7)).unwrap();
    let landed = deposit.poll().unwrap();
    assert!(landed.is_ok(), "{landed:?}");
    assert_eq!(balance(alice(), token1), 1_000);

    icrc.reply_transfer(executed_at(9));
    held_swap.send(executed_at(8)).unwrap();
    let reply = swapping.poll().unwrap();
    let Err(api::swap::SwapError::Refunded { error, .. }) = reply else {
        panic!("the deposit goes back: {reply:?}");
    };
    assert_eq!(error, SwapFailure::EventLogNearlyFull);
    assert_eq!(balance(carol, token1), 0);

    let kinds = events_since(start);
    assert!(
        matches!(
            &kinds[..],
            [
                EventKind::Deposited { .. },
                EventKind::DepositRefunded { .. },
                EventKind::TransferSettled { .. },
            ]
        ),
        "{kinds:?}"
    );
    assert_books();
}

/// What an exit writes to the log, which sizes the share kept for exits (`EXIT_ROOM_BYTES`): a
/// withdrawal with its settle, a fee collection to a wallet with its two settles, a remove of a
/// whole position to a wallet with its two settles. Each is under 1 KiB.
#[test]
fn fix_log_room_an_exit_writes_under_a_kib() {
    let (custody, env, icrc) = setup();
    let position = one_pool(&custody, &env);
    let token1 = read_state(|state| state.store.token_by_ledger(&ledger(1))).unwrap();
    fund(&env, alice(), token1, 100_000);
    run(swap(
        &custody,
        &exact_input(&[1, 2], 50_000, 0, dex_balance(), to_dex()),
    ))
    .unwrap();
    let bytes = || read_state(|state| state.log.bytes());
    let mut sizes = Vec::new();

    let before = bytes();
    icrc.reply_transfer(executed_at(1));
    run(custody.withdraw(withdraw_args(1, 1_000))).unwrap();
    sizes.push(bytes() - before);

    env.set_caller(bob().owner);
    let before = bytes();
    icrc.reply_transfer(executed_at(2));
    icrc.reply_transfer(executed_at(3));
    run(collect_fees(
        &custody,
        &api::collect_fees::CollectFeesArgs {
            position_id: position,
            to: to_wallet(),
        },
    ))
    .unwrap();
    sizes.push(bytes() - before);

    let before = bytes();
    icrc.reply_transfer(executed_at(4));
    icrc.reply_transfer(executed_at(5));
    run(remove_liquidity(
        &custody,
        &remove_args(position, None, to_wallet()),
    ))
    .unwrap();
    sizes.push(bytes() - before);

    assert!(sizes.iter().all(|size| *size < 1_024), "{sizes:?}");
    assert_books();
}
