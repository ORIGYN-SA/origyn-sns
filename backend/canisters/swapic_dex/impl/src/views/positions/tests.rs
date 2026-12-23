use alloy_primitives::U256;
use candid::{Nat, Principal};
use ic_stable_structures::VectorMemory;
use proptest::prelude::*;
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::{CollectFeesArgs, CollectFeesOk};
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::remove_liquidity::{RemoveLiquidityArgs, RemoveLiquidityOk};
use swapic_dex_core::math::tick_math::{max_usable_tick, min_usable_tick};
use swapic_dex_core::store::StoreMut;
use swapic_dex_core::types::{Account, PoolId, PositionId, PositionState};

use super::*;
use crate::flows;
use crate::flows::testkit::{self as kit, Market};
use crate::state::read_state;
use crate::testing::{
    add_pool, add_token, init_args, installed_state, ledger, reads_of, state_on, user, TestEnv,
    TestState,
};
use crate::views::config_view;
use crate::views::tests::{fuzzy_liquidity, StateViewPool, ETHER, SPACING};

fn nat(value: u128) -> Nat {
    Nat::from(value)
}

/// The owner the listings ask about.
const OWNER: Principal = user(0x80);

/// Other principal number `i`, 29 bytes like `OWNER`: the even ones sort before it, the odd
/// ones after it.
fn other(i: u32) -> Principal {
    let mut bytes = [if i.is_multiple_of(2) { 0x10 } else { 0xF0 }; 29];
    bytes[1..5].copy_from_slice(&i.to_be_bytes());
    Principal::from_slice(&bytes)
}

/// A position row of `owner` in `pool` over [-60, 60] with `liquidity` and nothing owed.
fn row(owner: Principal, pool: PoolId, liquidity: u128) -> PositionState {
    PositionState {
        owner: Account::new(owner, None),
        pool,
        tick_lower: -60,
        tick_upper: 60,
        liquidity,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    }
}

/// An installed state with the tokens of ledgers 1 and 2 and their pools at 0.05%, 0.3% and
/// 1%, at price 1.
fn state_with_pools(env: &TestEnv) -> (TestState, [PoolId; 3]) {
    let mut state = installed_state(env);
    let token0 = add_token(&mut state, env, ledger(1));
    let token1 = add_token(&mut state, env, ledger(2));
    let pools = [(500, 10), (3_000, 60), (10_000, 200)]
        .map(|(fee, spacing)| add_pool(&mut state, env, (token0, token1), fee, spacing));
    (state, pools)
}

fn wire_key(a: u8, b: u8, fee: u32) -> api::PoolKey {
    api::PoolKey {
        token0: ledger(a),
        token1: ledger(b),
        fee,
    }
}

#[test]
fn a_pool_is_found_by_its_sorted_key_and_pools_list_in_id_order() {
    let env = TestEnv::new();
    let (state, pools) = state_with_pools(&env);
    let stored = state.store.pool(pools[1]).unwrap();
    let found = pool_by_key(&state, &wire_key(1, 2, 3_000));
    assert_eq!(found, pool_view(pools[1], &stored, &state.store));
    assert_eq!(found.map(|view| view.pool_id), Some(1));
    // Never sorted for the caller, no such tier, a token that is not approved.
    assert_eq!(pool_by_key(&state, &wire_key(2, 1, 3_000)), None);
    assert_eq!(pool_by_key(&state, &wire_key(1, 2, 100)), None);
    assert_eq!(pool_by_key(&state, &wire_key(1, 3, 3_000)), None);

    let page = |start_after, limit| {
        let args = GetPoolsArgs { start_after, limit };
        let views = pools_page(&state, &args);
        views
            .into_iter()
            .map(|view| view.pool_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(page(None, None), vec![0, 1, 2]);
    assert_eq!(page(Some(0), None), vec![1, 2]);
    assert_eq!(page(None, Some(2)), vec![0, 1]);
    assert_eq!(page(Some(2), None), Vec::<u32>::new());
}

#[test]
fn an_accounts_positions_list_in_opening_order_and_one_is_found_by_its_number() {
    let env = TestEnv::new();
    let (mut state, pools) = state_with_pools(&env);
    for id in 0..6u64 {
        let owner = if [1, 3, 4].contains(&id) {
            OWNER
        } else {
            other(id as u32)
        };
        let held = row(owner, pools[1], 1_000);
        state.store.write_position(PositionId(id), Some(held));
    }
    // A subaccount of the owner is another account.
    let in_subaccount = Account::new(OWNER, Some([7; 32]));
    let held = PositionState {
        owner: in_subaccount,
        ..row(OWNER, pools[1], 1_000)
    };
    state.store.write_position(PositionId(6), Some(held));
    let owner = account_to_wire(&Account::new(OWNER, None));
    let page = |start_after, limit| {
        let args = GetPositionsArgs {
            owner: owner.clone(),
            start_after,
            limit,
        };
        let views = positions_page(&state, &args);
        views
            .into_iter()
            .map(|view| view.position_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(page(None, None), vec![1, 3, 4]);
    assert_eq!(page(Some(1), None), vec![3, 4]);
    assert_eq!(page(None, Some(1)), vec![1]);
    let invalid = GetPositionsArgs {
        owner: api::Account {
            owner: OWNER,
            subaccount: Some(vec![1; 5]),
        },
        start_after: None,
        limit: None,
    };
    assert_eq!(positions_page(&state, &invalid), vec![]);

    let found = position(&state, 6).unwrap();
    assert_eq!(found.owner, account_to_wire(&in_subaccount));
    assert_eq!(found.pool, wire_key(1, 2, 3_000));
    assert_eq!((found.tick_lower, found.tick_upper), (-60, 60));
    assert_eq!(found.liquidity, nat(1_000));
    assert_eq!(position(&state, 7), None);
}

#[test]
fn finding_16_queries_touch_only_own_range_positions_page_of_one_owner() {
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let mut state = state_on(&memory);
        crate::lifecycle::install(&mut state, &env, crate::lifecycle::Args::Init(init_args()))
            .unwrap();
        let token0 = add_token(&mut state, &env, ledger(1));
        let token1 = add_token(&mut state, &env, ledger(2));
        let pool = add_pool(&mut state, &env, (token0, token1), 3_000, 60);
        let others_count = u64::from(others);
        for i in 0..others {
            let id = PositionId(u64::from(i));
            state
                .store
                .write_position(id, Some(row(other(i), pool, 10)));
        }
        for i in 0..3 {
            let id = PositionId(others_count + i);
            state.store.write_position(id, Some(row(OWNER, pool, 10)));
        }
        let args = GetPositionsArgs {
            owner: account_to_wire(&Account::new(OWNER, None)),
            start_after: None,
            limit: None,
        };
        reads_of(&memory, |state| {
            assert_eq!(positions_page(state, &args).len(), 3);
        })
    };
    // Ten times the positions of others cost no more than a few tree nodes: well under
    // twice the reads.
    let (few, many) = (reads(1_000), reads(10_000));
    assert!(
        few > 0 && many < 2 * few,
        "{few} reads among 1000 positions of others, {many} among 10000"
    );
}

#[test]
fn a_position_without_liquidity_shows_its_stored_fees_and_a_broken_one_has_no_view() {
    let env = TestEnv::new();
    let (mut state, pools) = state_with_pools(&env);
    let empty = PositionState {
        tokens_owed0: 7,
        tokens_owed1: 9,
        ..row(OWNER, pools[1], 0)
    };
    let view = position_view(PositionId(0), &empty, &state.store).unwrap();
    assert_eq!(
        [
            view.tokens_owed0,
            view.tokens_owed1,
            view.amount0,
            view.amount1
        ],
        [nat(7), nat(9), nat(0), nat(0)]
    );
    // No pool row.
    let lost = row(OWNER, PoolId(9), 10);
    assert_eq!(position_view(PositionId(0), &lost, &state.store), None);
    // Fees owed past 128 bits, which the engine refuses before they happen.
    let mut pool = state.store.pool(pools[1]).unwrap();
    pool.fee_growth_global0_x128 = U256::from(5u8) << 128;
    state.store.write_pool(pools[1], pool);
    let full = PositionState {
        tokens_owed0: u128::MAX,
        ..row(OWNER, pools[1], 1)
    };
    assert_eq!(position_view(PositionId(0), &full, &state.store), None);
}

// Uniswap v3-periphery's PositionValue tests: a position's value is what removing all its
// liquidity pays (the principal) and what collecting pays (the fees).

/// Alice opens a position over `ticks` in the 0.3% pool of ledgers 1 and 2 with `amount` of
/// each token from her DEX balance; returns its number.
fn open(market: &Market, ticks: (i32, i32), amount: u128) -> u64 {
    kit::fund(&market.env, kit::alice(), market.tokens[0], amount);
    kit::fund(&market.env, kit::alice(), market.tokens[1], amount);
    let args = OpenPositionArgs {
        tick_lower: ticks.0,
        tick_upper: ticks.1,
        ..kit::open_args((1, 2), amount, amount, kit::dex_balance())
    };
    let opened = kit::run(flows::open_position(&market.custody, &args));
    opened.unwrap().position_id
}

/// Alice swaps `amount` of ledger `from` (1 or 2) through the pool of ledgers 1 and 2.
fn swap(market: &Market, from: u8, amount: u128) {
    let token = market.tokens[usize::from(from - 1)];
    kit::fund(&market.env, kit::alice(), token, amount);
    let route = [from, 3 - from];
    let args = kit::exact_input(&route, amount, 0, kit::dex_balance(), kit::to_dex());
    kit::run(flows::swap(&market.custody, &args)).unwrap();
}

fn view(id: u64) -> PositionView {
    read_state(|state| position(state, id)).unwrap()
}

fn pool_tick() -> i32 {
    read_state(|state| state.store.pool(PoolId(0)).unwrap().tick)
}

fn remove_all(market: &Market, id: u64) -> RemoveLiquidityOk {
    let args = RemoveLiquidityArgs {
        position_id: id,
        liquidity: None,
        amount0_min: nat(0),
        amount1_min: nat(0),
        to: kit::to_dex(),
        deadline: None,
    };
    kit::run(flows::remove_liquidity(&market.custody, &args)).unwrap()
}

fn collect(market: &Market, id: u64) -> CollectFeesOk {
    let args = CollectFeesArgs {
        position_id: id,
        to: kit::to_dex(),
    };
    kit::run(flows::collect_fees(&market.custody, &args)).unwrap()
}

/// Opens a position over `ticks`, then checks that its value is what removing it pays.
fn principal_is_what_a_removal_pays(ticks: (i32, i32)) -> PositionView {
    let market = kit::market();
    let id = open(&market, ticks, 1_000_000);
    let view = view(id);
    let removed = remove_all(&market, id);
    assert_eq!(
        (&view.amount0, &view.amount1),
        (&removed.amount0, &removed.amount1)
    );
    assert_eq!((removed.fees0, removed.fees1), (nat(0), nat(0)));
    view
}

#[test]
fn position_value_principal_in_the_middle_of_the_range() {
    let view = principal_is_what_a_removal_pays(kit::FULL_RANGE);
    assert!(view.amount0 > nat(0) && view.amount1 > nat(0));
}

#[test]
fn position_value_principal_of_a_range_below_the_current_price() {
    let view = principal_is_what_a_removal_pays((-600, -60));
    assert!(view.amount0 == nat(0) && view.amount1 > nat(0));
}

#[test]
fn position_value_principal_of_a_range_above_the_current_price() {
    let view = principal_is_what_a_removal_pays((60, 600));
    assert!(view.amount0 > nat(0) && view.amount1 == nat(0));
}

#[test]
fn position_value_principal_of_a_range_skewed_above_the_price() {
    let view = principal_is_what_a_removal_pays((-60, 600));
    assert!(view.amount0 > view.amount1 && view.amount1 > nat(0));
}

#[test]
fn position_value_principal_of_a_range_skewed_below_the_price() {
    let view = principal_is_what_a_removal_pays((-600, 60));
    assert!(view.amount1 > view.amount0 && view.amount0 > nat(0));
}

/// The position's unclaimed fees are what collecting them pays, and both are earned.
fn fees_are_what_a_collection_pays(market: &Market, id: u64) -> PositionView {
    let view = view(id);
    let collected = collect(market, id);
    assert_eq!(
        (&view.tokens_owed0, &view.tokens_owed1),
        (&collected.fees0, &collected.fees1)
    );
    assert!(collected.fees0 > nat(0) && collected.fees1 > nat(0));
    view
}

#[test]
fn position_value_fees_with_the_price_within_the_range() {
    let market = kit::market();
    let id = open(&market, (-600, 600), 10_000_000);
    swap(&market, 1, 1_000_000);
    swap(&market, 2, 2_000_000);
    fees_are_what_a_collection_pays(&market, id);
}

#[test]
fn position_value_fees_when_tokens_owed_are_above_zero() {
    let market = kit::market();
    let id = open(&market, (-600, 600), 10_000_000);
    swap(&market, 1, 1_000_000);
    swap(&market, 2, 2_000_000);
    // An add moves what the position earned so far into its stored owed amounts.
    kit::fund(&market.env, kit::alice(), market.tokens[0], 1_000_000);
    kit::fund(&market.env, kit::alice(), market.tokens[1], 1_000_000);
    let args = AddLiquidityArgs {
        position_id: id,
        amounts: kit::amounts(1_000_000, 1_000_000),
        from: kit::dex_balance(),
        deadline: None,
    };
    kit::run(flows::add_liquidity(&market.custody, &args)).unwrap();
    let stored = read_state(|state| state.store.position(PositionId(id))).unwrap();
    assert!(stored.tokens_owed0 > 0 && stored.tokens_owed1 > 0);
    swap(&market, 1, 1_000_000);
    swap(&market, 2, 1_000_000);
    let view = fees_are_what_a_collection_pays(&market, id);
    assert!(view.tokens_owed0 > nat(stored.tokens_owed0));
    assert!(view.tokens_owed1 > nat(stored.tokens_owed1));
}

#[test]
fn position_value_fees_with_the_price_below_the_range() {
    let market = kit::market();
    let id = open(&market, (60, 600), 10_000_000);
    // Up through the range, then back below it.
    swap(&market, 2, 50_000_000);
    assert!(pool_tick() > 600);
    swap(&market, 1, 100_000_000);
    assert!(pool_tick() < 60);
    fees_are_what_a_collection_pays(&market, id);
}

#[test]
fn position_value_fees_with_the_price_above_the_range() {
    let market = kit::market();
    let id = open(&market, (-600, -60), 10_000_000);
    // Down through the range, then back above it.
    swap(&market, 1, 50_000_000);
    assert!(pool_tick() < -600);
    swap(&market, 2, 100_000_000);
    assert!(pool_tick() >= -60);
    fees_are_what_a_collection_pays(&market, id);
}

#[test]
fn position_value_total_is_its_principal_plus_its_fees() {
    let market = kit::market();
    let id = open(&market, (-600, 600), 10_000_000);
    swap(&market, 1, 1_000_000);
    swap(&market, 2, 2_000_000);
    let view = view(id);
    let removed = remove_all(&market, id);
    assert_eq!(
        view.amount0 + view.tokens_owed0,
        removed.amount0 + removed.fees0
    );
    assert_eq!(
        view.amount1 + view.tokens_owed1,
        removed.amount1 + removed.fees1
    );
}

// Uniswap v4-periphery's StateViewTest: its pool and position reads, through get_pool,
// get_pools, get_position and get_positions. Its tick reads and the pool it builds are in
// views/tests.rs.

/// A number of the views as a U256.
fn u256(value: &Nat) -> U256 {
    U256::from_be_slice(&value.0.to_bytes_be())
}

/// StateViewTest's fee growth of a swap that stays in one range: the 0.3% fee of `amount`
/// per unit of `liquidity`, in Q128.
fn fee_growth_of(amount: u128, liquidity: u128) -> Nat {
    let fee = U256::from(amount) * U256::from(3u8) / U256::from(1_000u16);
    nat_from_u256((fee << 128) / U256::from(liquidity))
}

/// StateView's `getFeeGrowthInside`, computed live from what get_pool and get_ticks show: the
/// pool's growth less the growth below the range and above it, as Uniswap computes it.
fn fee_growth_inside(pool: &StateViewPool, (lower, upper): (i32, i32)) -> (U256, U256) {
    let view = pool.view();
    let (lower_tick, upper_tick) = (pool.tick(lower), pool.tick(upper));
    let inside = |global: &Nat, lower_outside: &Nat, upper_outside: &Nat| {
        let global = u256(global);
        let below = if view.tick >= lower {
            u256(lower_outside)
        } else {
            global.wrapping_sub(u256(lower_outside))
        };
        let above = if view.tick < upper {
            u256(upper_outside)
        } else {
            global.wrapping_sub(u256(upper_outside))
        };
        global.wrapping_sub(below).wrapping_sub(above)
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

/// The fee growth inside its range a position last booked, as get_position shows it.
fn last_fee_growth(view: &PositionView) -> (U256, U256) {
    (
        u256(&view.fee_growth_inside0_last_x128),
        u256(&view.fee_growth_inside1_last_x128),
    )
}

#[test]
fn test_get_slot0() {
    let (pool, _, _) = StateViewPool::crossed();
    let view = pool.view();
    // Uniswap's numbers, which it checked against the pool manager's own getter.
    assert_eq!(view.tick, -139);
    assert_eq!(
        view.sqrt_price_x96,
        nat(78_680_104_762_184_586_858_280_382_455)
    );
    // The LP fee is the pool's fee tier. The protocol fee is one divisor for every pool,
    // which get_config shows.
    assert_eq!(view.pool.fee, 3_000);
    assert_eq!(config_view(&pool.state).protocol_fee_divisor, 0);
    // get_pools shows the same view.
    let args = GetPoolsArgs {
        start_after: None,
        limit: None,
    };
    assert_eq!(pools_page(&pool.state, &args), [view]);
}

#[test]
fn test_get_fee_growth_globals0() {
    let mut pool = StateViewPool::new();
    let liquidity = 10_000 * ETHER;
    pool.open((-60, 60), liquidity);
    let view = pool.view();
    assert_eq!(view.fee_growth_global0_x128, nat(0));
    assert_eq!(view.fee_growth_global1_x128, nat(0));
    // A sale of token0 pays its fee in token0.
    let amount = 10 * ETHER;
    pool.swap(true, amount);
    let view = pool.view();
    assert_eq!(
        view.fee_growth_global0_x128,
        fee_growth_of(amount, liquidity)
    );
    assert_eq!(view.fee_growth_global1_x128, nat(0));
}

#[test]
fn test_get_fee_growth_globals1() {
    let mut pool = StateViewPool::new();
    let liquidity = 10_000 * ETHER;
    pool.open((-60, 60), liquidity);
    let view = pool.view();
    assert_eq!(view.fee_growth_global0_x128, nat(0));
    assert_eq!(view.fee_growth_global1_x128, nat(0));
    // A sale of token1 pays its fee in token1.
    let amount = 10 * ETHER;
    pool.swap(false, amount);
    let view = pool.view();
    assert_eq!(view.fee_growth_global0_x128, nat(0));
    assert_eq!(
        view.fee_growth_global1_x128,
        fee_growth_of(amount, liquidity)
    );
}

#[test]
fn test_get_liquidity() {
    let mut pool = StateViewPool::new();
    pool.open((-60, 60), 10 * ETHER);
    pool.open((-120, 120), 10 * ETHER);
    assert_eq!(pool.view().liquidity, nat(20 * ETHER));
}

#[test]
fn test_get_position_info() {
    let mut pool = StateViewPool::new();
    let id = pool.open((-60, 60), 10_000 * ETHER);
    // A sale of token0 that stays in the range earns the position fees in token0.
    pool.swap(true, 10 * ETHER);
    assert_ne!(pool.view().tick, -139);
    pool.poke(id);
    let view = pool.position(id);
    assert_eq!(view.liquidity, nat(10_000 * ETHER));
    assert_ne!(view.fee_growth_inside0_last_x128, nat(0));
    assert_eq!(view.fee_growth_inside1_last_x128, nat(0));
}

#[test]
fn test_get_fee_growth_inside() {
    let (mut pool, narrow, _) = StateViewPool::crossed();
    assert_eq!(pool.view().tick, -139);
    let inside = fee_growth_inside(&pool, (-60, 60));
    let before = pool.position(narrow);
    pool.poke(narrow);
    let after = pool.position(narrow);
    assert_ne!(inside.0, U256::ZERO);
    assert_eq!(last_fee_growth(&after), inside);
    // get_position showed the fees the poke books before it booked them.
    assert_ne!(before.tokens_owed0, nat(0));
    assert_eq!(
        (before.tokens_owed0, before.tokens_owed1),
        (after.tokens_owed0, after.tokens_owed1)
    );
}

#[test]
fn test_get_position_liquidity() {
    let mut pool = StateViewPool::new();
    let id = pool.open((-60, 60), 10_000 * ETHER);
    assert_eq!(pool.position(id).liquidity, nat(10_000 * ETHER));
}

proptest! {
    // A fresh canister costs most of a case, so the cases are few.
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn test_fuzz_get_liquidity((range, liquidity) in fuzzy_liquidity(1)) {
        let mut pool = StateViewPool::new();
        pool.open(range, liquidity);
        let view = pool.view();
        // Liquidity out of range is not active.
        let active = if view.tick < range.0 || view.tick >= range.1 { 0 } else { liquidity };
        prop_assert_eq!(view.liquidity, nat(active));
    }

    #[test]
    fn test_fuzz_get_position_info(
        (range, liquidity) in fuzzy_liquidity(1),
        amount in 1..=i128::MAX.unsigned_abs(),
        zero_for_one in any::<bool>(),
    ) {
        let mut pool = StateViewPool::new();
        let (id, paid0, paid1) = pool.open_paid(range, liquidity);
        // A range that holds one token earns fees only from sales of the other.
        let zero_for_one = if paid0 == 0 {
            true
        } else if paid1 == 0 {
            false
        } else {
            zero_for_one
        };
        pool.swap(zero_for_one, amount);
        pool.poke(id);
        let view = pool.position(id);
        prop_assert_eq!(&view.liquidity, &nat(liquidity));
        let (sold, bought) = if zero_for_one {
            (&view.fee_growth_inside0_last_x128, &view.fee_growth_inside1_last_x128)
        } else {
            (&view.fee_growth_inside1_last_x128, &view.fee_growth_inside0_last_x128)
        };
        prop_assert_ne!(sold, &nat(0));
        prop_assert_eq!(bought, &nat(0));
    }

    // The fuzzed position may share the full range's ticks, so both take Uniswap's tight
    // bound: half of a tick's maximum.
    #[test]
    fn test_fuzz_get_fee_growth_inside(
        (range, liquidity) in fuzzy_liquidity(2),
        zero_for_one in any::<bool>(),
    ) {
        let mut pool = StateViewPool::new();
        let full = (min_usable_tick(SPACING).unwrap(), max_usable_tick(SPACING).unwrap());
        pool.open(full, 10_000 * ETHER);
        let id = pool.open(range, liquidity);
        pool.swap(zero_for_one, 100 * ETHER);
        let inside = fee_growth_inside(&pool, range);
        pool.poke(id);
        prop_assert_eq!(last_fee_growth(&pool.position(id)), inside);
    }

    #[test]
    fn test_fuzz_get_position_liquidity(
        (a, liquidity_a) in fuzzy_liquidity(1),
        (b, liquidity_b) in fuzzy_liquidity(1),
    ) {
        // Uniswap's test takes two positions that share no tick.
        prop_assume!(a.0 != b.0 && a.0 != b.1 && b.0 != a.1 && a.1 != b.1);
        let mut pool = StateViewPool::new();
        let id_a = pool.open(a, liquidity_a);
        let id_b = pool.open(b, liquidity_b);
        prop_assert_eq!(pool.position(id_a).liquidity, nat(liquidity_a));
        prop_assert_eq!(pool.position(id_b).liquidity, nat(liquidity_b));
        // get_positions lists both, in opening order.
        let args = GetPositionsArgs {
            owner: account_to_wire(&StateViewPool::owner()),
            start_after: None,
            limit: None,
        };
        let listed = positions_page(&pool.state, &args);
        prop_assert_eq!(listed, vec![pool.position(id_a), pool.position(id_b)]);
    }
}
