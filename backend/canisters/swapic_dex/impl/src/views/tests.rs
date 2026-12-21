use std::collections::BTreeMap;
use std::time::Duration;

use ic_stable_structures::VectorMemory;
use swapic_dex_core::store::StoreMut;

use alloy_primitives::{U160, U256};
use candid::{Int, Nat, Principal};
use proptest::prelude::*;
use swapic_dex_api_canister::get_balances::BalanceCursor;
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::{
    Account as WireAccount, EventKindView, FeeTier as WireFeeTier, PauseState as WirePauseState,
    PoolKey as WirePoolKey, PositionView,
};
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::journal::{
    ErrorText, Owner, Purpose, TransferKind, TransferRecord, TransferState,
};
use swapic_dex_core::math::liquidity_amounts::{
    get_amounts_for_liquidity, get_liquidity_for_amounts,
};
use swapic_dex_core::math::tick_math::{get_sqrt_price_at_tick, max_usable_tick, min_usable_tick};
use swapic_dex_core::pool::{self as engine, PoolError, StepBudget, SwapAmount};
use swapic_dex_core::store::{Changes, Overlay, Store, StoreScan};
use swapic_dex_core::types::{Account, EventId, PoolId, PositionId, TickInfo, TokenId, TransferId};

use super::*;
use crate::flows;
use crate::flows::testkit as kit;
use crate::state::config::default_limits;
use crate::state::{read_state, StableStore};
use crate::testing::{
    add_pool, add_token, init_args, installed_state, ledger, reads_of, state_on, user, TestEnv,
    TestState, GOVERNANCE, GUARDIANS, START,
};
use crate::wire::{account_to_wire, limits_to_wire, u128_from_nat};
use swapic_dex_api_canister::TransferPurpose;

fn commit(state: &mut TestState, env: &TestEnv, changes: Changes) -> EventId {
    state
        .commit(env, EventKind::ProtocolFeeSet { divisor: 0 }, changes)
        .unwrap()
}

/// Sets `max_page_size` and `max_events_per_page` in the stored config.
fn set_page_limits(state: &mut TestState, env: &TestEnv, page: u32, events: u32) {
    let mut overlay = Overlay::new(&state.store);
    let mut config = state.store.config();
    config.limits.max_page_size = page;
    config.limits.max_events_per_page = events;
    overlay.set_config(config);
    let changes = overlay.into_changes();
    commit(state, env, changes);
}

#[test]
fn a_listing_takes_its_limit_or_100_and_never_more_than_the_page_size() {
    assert_eq!(page_limit(None, 500), 100);
    assert_eq!(page_limit(None, 50), 50);
    assert_eq!(page_limit(Some(7), 500), 7);
    assert_eq!(page_limit(Some(0), 500), 0);
    assert_eq!(page_limit(Some(u32::MAX), 500), 500);
}

#[test]
fn the_config_view_shows_the_installed_settings_and_counts() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let view = config_view(&state);
    assert_eq!(view.version.minor, 1);
    assert_eq!(view.commit_hash, "test");
    assert_eq!(view.sns_governance, GOVERNANCE);
    assert_eq!(view.guardians, GUARDIANS);
    assert_eq!(view.paused, WirePauseState::default());
    assert_eq!(view.protocol_fee_divisor, 0);
    assert_eq!(view.fee_tiers, init_args().fee_tiers);
    assert_eq!(view.limits, limits_to_wire(default_limits()));
    assert_eq!(
        (
            view.token_count,
            view.pool_count,
            view.event_count,
            view.open_transfers
        ),
        (0, 0, 1, 0)
    );

    let token0 = add_token(&mut state, &env, ledger(1));
    let token1 = add_token(&mut state, &env, ledger(2));
    add_pool(&mut state, &env, (token0, token1), 500, 10);
    let mut overlay = Overlay::new(&state.store);
    let id = overlay.alloc_transfer_id().unwrap();
    overlay.set_transfer(id, Some(transfer(id, token0, Owner::Protocol)));
    let changes = overlay.into_changes();
    commit(&mut state, &env, changes);
    let view = config_view(&state);
    assert_eq!(
        (
            view.token_count,
            view.pool_count,
            view.event_count,
            view.open_transfers
        ),
        (2, 1, 5, 1)
    );
}

#[test]
fn tokens_list_in_ledger_order_with_their_protocol_fees() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let long = Principal::from_slice(&[1; 29]);
    for ledger_id in [ledger(3), long, ledger(1), ledger(2)] {
        add_token(&mut state, &env, ledger_id);
    }
    let mut overlay = Overlay::new(&state.store);
    overlay.add_protocol_fees(TokenId(3), 1_000).unwrap();
    let changes = overlay.into_changes();
    commit(&mut state, &env, changes);

    let page = |start_after, limit| tokens_page(&state, &GetTokensArgs { start_after, limit });
    let ledgers = |views: Vec<TokenView>| -> Vec<Principal> {
        views.into_iter().map(|view| view.ledger).collect()
    };
    assert_eq!(
        ledgers(page(None, None)),
        [ledger(1), ledger(2), ledger(3), long]
    );
    assert_eq!(ledgers(page(None, Some(2))), [ledger(1), ledger(2)]);
    assert_eq!(ledgers(page(Some(ledger(2)), None)), [ledger(3), long]);
    assert!(page(Some(long), None).is_empty());

    let views = page(None, Some(2));
    assert_eq!(views[1].protocol_fees, Nat::from(1_000u16));
    assert_eq!(views[0].protocol_fees, Nat::from(0u8));
    assert_eq!(views[1].approved_event, 4);
    assert_eq!(views[1].symbol, "TKN");
    assert_eq!(views[1].fee, Nat::from(10u8));
}

#[test]
fn token_listings_stop_at_the_page_size() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    for byte in 1..=5 {
        add_token(&mut state, &env, ledger(byte));
    }
    set_page_limits(&mut state, &env, 3, 10);
    let args = GetTokensArgs {
        start_after: None,
        limit: Some(100),
    };
    assert_eq!(tokens_page(&state, &args).len(), 3);
}

#[test]
fn the_token_view_shows_every_field() {
    let token = swapic_dex_core::types::TokenInfo {
        minting_account: Some(Account::new(user(4), None)),
        ledger_module_hash: Some([5; 32]),
        ledger_controllers: vec![user(6)],
        ledger_kind: swapic_dex_core::types::LedgerKind::Other,
        ..crate::testing::token_info(ledger(1))
    }
    .with_pause(Some(swapic_dex_core::types::TokenPauseBy::Dex {
        transfer: swapic_dex_core::types::TransferId(3),
    }));
    let view = token_view(token, 77);
    assert_eq!(
        view,
        TokenView {
            ledger: ledger(1),
            symbol: "TKN".to_string(),
            decimals: 8,
            fee: Nat::from(10u8),
            minting_account: Some(WireAccount {
                owner: user(4),
                subaccount: None
            }),
            protocol_fees: Nat::from(77u8),
            approved_event: 0,
            paused: true,
            paused_by: Some(swapic_dex_api_canister::TokenPauseBy::Dex { transfer: 3 }),
            ledger_kind: swapic_dex_api_canister::LedgerKind::Other,
            ledger_module_hash: Some(vec![5; 32]),
            ledger_controllers: vec![user(6)],
        }
    );
}

fn tick_info(liquidity: u128, net: i128) -> TickInfo {
    TickInfo {
        liquidity_gross: liquidity,
        liquidity_net: net,
        fee_growth_outside0_x128: U256::MAX,
        fee_growth_outside1_x128: U256::from(3u8),
    }
}

/// An installed state with tokens of ledgers 1 and 2 and pool 0 between them at 0.3%, which
/// holds ticks -120, -60, 60 and 120.
fn state_with_ticks(env: &TestEnv) -> TestState {
    let mut state = installed_state(env);
    let token0 = add_token(&mut state, env, ledger(1));
    let token1 = add_token(&mut state, env, ledger(2));
    let pool = add_pool(&mut state, env, (token0, token1), 3_000, 60);
    let mut overlay = Overlay::new(&state.store);
    for tick in [-120, -60, 60, 120] {
        overlay.set_tick(pool, tick, Some(tick_info(5, -5)));
    }
    let changes = overlay.into_changes();
    commit(&mut state, env, changes);
    state
}

fn wire_pool(fee: u32) -> WirePoolKey {
    WirePoolKey {
        token0: ledger(1),
        token1: ledger(2),
        fee,
    }
}

#[test]
fn ticks_list_one_pool_lowest_first() {
    let env = TestEnv::new();
    let state = state_with_ticks(&env);
    let page = |start_after, limit| {
        ticks_page(
            &state,
            &GetTicksArgs {
                pool: wire_pool(3_000),
                start_after,
                limit,
            },
        )
    };
    let ticks = |views: Vec<TickView>| -> Vec<i32> { views.into_iter().map(|v| v.tick).collect() };
    assert_eq!(ticks(page(None, None)), [-120, -60, 60, 120]);
    assert_eq!(ticks(page(Some(-60), Some(2))), [60, 120]);
    assert!(page(Some(120), None).is_empty());
}

#[test]
fn ticks_of_a_pool_that_does_not_exist_are_an_empty_list() {
    let env = TestEnv::new();
    let state = state_with_ticks(&env);
    for pool in [
        wire_pool(500),
        WirePoolKey {
            token0: ledger(2),
            token1: ledger(1),
            fee: 3_000,
        },
        WirePoolKey {
            token0: ledger(1),
            token1: ledger(9),
            fee: 3_000,
        },
    ] {
        let args = GetTicksArgs {
            pool,
            start_after: None,
            limit: None,
        };
        assert!(ticks_page(&state, &args).is_empty());
    }
}

#[test]
fn the_tick_view_shows_every_field() {
    assert_eq!(
        tick_view(-60, tick_info(5, i128::MIN)),
        TickView {
            tick: -60,
            liquidity_gross: Nat::from(5u8),
            liquidity_net: Int::from(i128::MIN),
            fee_growth_outside0_x128: crate::wire::nat_from_u256(U256::MAX),
            fee_growth_outside1_x128: Nat::from(3u8),
        }
    );
}

/// An installed state with tokens of ledgers 1 and 2, and balances for user 1 (two
/// subaccounts) and user 2.
fn state_with_balances(env: &TestEnv) -> TestState {
    let mut state = installed_state(env);
    let token0 = add_token(&mut state, env, ledger(1));
    let token1 = add_token(&mut state, env, ledger(2));
    let mut overlay = Overlay::new(&state.store);
    for (account, token, amount) in [
        (Account::new(user(1), None), token0, 10),
        (Account::new(user(1), None), token1, 11),
        (Account::new(user(1), Some([3; 32])), token0, 12),
        (Account::new(user(2), None), token0, 13),
    ] {
        overlay.add_balance(&account, token, amount).unwrap();
    }
    let changes = overlay.into_changes();
    commit(&mut state, env, changes);
    state
}

fn balance(
    owner: Principal,
    subaccount: Option<Vec<u8>>,
    token: Principal,
    amount: u8,
) -> BalanceView {
    BalanceView {
        account: WireAccount { owner, subaccount },
        token,
        amount: Nat::from(amount),
    }
}

#[test]
fn balances_list_one_principal_by_subaccount_then_token() {
    let env = TestEnv::new();
    let state = state_with_balances(&env);
    let page = |start_after, limit| {
        balances_page(
            &state,
            &GetBalancesArgs {
                owner: user(1),
                start_after,
                limit,
            },
        )
    };
    let all = vec![
        balance(user(1), None, ledger(1), 10),
        balance(user(1), None, ledger(2), 11),
        balance(user(1), Some(vec![3; 32]), ledger(1), 12),
    ];
    assert_eq!(page(None, None), all);
    assert_eq!(page(None, Some(1)), all[..1]);
    let cursor = |subaccount, token| Some(BalanceCursor { subaccount, token });
    assert_eq!(page(cursor(None, ledger(1)), None), all[1..]);
    assert_eq!(page(cursor(Some(vec![0; 32]), ledger(2)), None), all[2..]);
    assert!(page(cursor(Some(vec![3; 32]), ledger(1)), None).is_empty());
}

#[test]
fn a_balance_cursor_that_names_no_valid_place_ends_the_listing() {
    let env = TestEnv::new();
    let state = state_with_balances(&env);
    for cursor in [
        BalanceCursor {
            subaccount: None,
            token: ledger(9),
        },
        BalanceCursor {
            subaccount: Some(vec![1; 31]),
            token: ledger(1),
        },
    ] {
        let args = GetBalancesArgs {
            owner: user(1),
            start_after: Some(cursor),
            limit: None,
        };
        assert!(balances_page(&state, &args).is_empty());
    }
}

fn transfer(id: TransferId, token: TokenId, owner: Owner) -> TransferRecord {
    TransferRecord {
        id,
        token,
        kind: TransferKind::Deposit {
            from: Account::new(user(1), None),
        },
        owner,
        amount: 100,
        fee: None,
        memo: [7; 16],
        created_at_time: START,
        purpose: Purpose::Deposit,
        event: EventId(3),
        state: TransferState::InFlight { since: START },
        attempts: 1,
        any_unknown: false,
        last_error: None,
    }
}

/// An installed state with one token and six open transfers: ids 0, 2 and 4 for user 1's
/// accounts, 1 for user 2, 3 for the protocol, 5 for user 1 again.
fn state_with_transfers(env: &TestEnv) -> TestState {
    let mut state = installed_state(env);
    let token = add_token(&mut state, env, ledger(1));
    let mut overlay = Overlay::new(&state.store);
    let owners = [
        Owner::Account(Account::new(user(1), Some([9; 32]))),
        Owner::Account(Account::new(user(2), None)),
        Owner::Account(Account::new(user(1), None)),
        Owner::Protocol,
        Owner::Account(Account::new(user(1), Some([9; 32]))),
        Owner::Account(Account::new(user(1), Some([1; 32]))),
    ];
    for owner in owners {
        let id = overlay.alloc_transfer_id().unwrap();
        overlay.set_transfer(id, Some(transfer(id, token, owner)));
    }
    let changes = overlay.into_changes();
    commit(&mut state, env, changes);
    state
}

#[test]
fn transfers_list_in_id_order_for_everyone_or_one_principal() {
    let env = TestEnv::new();
    let state = state_with_transfers(&env);
    let page = |owner, start_after, limit| {
        let args = GetTransfersArgs {
            owner,
            start_after,
            limit,
        };
        transfers_page(&state, &args)
            .into_iter()
            .map(|view| view.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(page(None, None, None), [0, 1, 2, 3, 4, 5]);
    assert_eq!(page(None, Some(1), Some(2)), [2, 3]);
    assert_eq!(page(Some(user(1)), None, None), [0, 2, 4, 5]);
    assert_eq!(page(Some(user(1)), Some(2), None), [4, 5]);
    assert_eq!(page(Some(user(1)), Some(0), Some(2)), [2, 4]);
    assert_eq!(page(Some(user(2)), None, None), [1]);
    assert!(page(Some(user(3)), None, None).is_empty());
    assert!(page(None, Some(5), None).is_empty());
}

#[test]
fn one_transfer_reads_by_id() {
    let env = TestEnv::new();
    let state = state_with_transfers(&env);
    let view = super::transfer(&state, 3).unwrap();
    assert_eq!(view.owner, TransferOwner::Protocol);
    assert_eq!(view.token, ledger(1));
    assert_eq!(super::transfer(&state, 6), None);
}

#[test]
fn the_transfer_view_shows_every_field_and_variant() {
    let env = TestEnv::new();
    let state = state_with_transfers(&env);
    let base = transfer(TransferId(4), TokenId(0), Owner::Protocol);
    let account = Account::new(user(1), Some([2; 32]));
    let view = transfer_view(&base, &state.store).unwrap();
    assert_eq!(
        view,
        TransferView {
            id: 4,
            token: ledger(1),
            kind: WireTransferKind::Deposit {
                from: WireAccount {
                    owner: user(1),
                    subaccount: None
                }
            },
            owner: TransferOwner::Protocol,
            amount: Nat::from(100u8),
            fee: None,
            memo: vec![7; 16],
            created_at_time: START,
            purpose: TransferPurpose::Deposit,
            event_id: 3,
            status: OpenTransferStatus::InFlight { since: START },
            attempts: 1,
            last_error: None,
        }
    );
    let record = TransferRecord {
        kind: TransferKind::Withdrawal { to: account },
        owner: Owner::Account(account),
        amount: 90,
        fee: Some(10),
        last_error: Some(ErrorText::new("BadFee")),
        ..base.clone()
    };
    let view = transfer_view(&record, &state.store).unwrap();
    assert_eq!(
        view.kind,
        WireTransferKind::Withdrawal {
            to: account_to_wire(&account)
        }
    );
    assert_eq!(view.amount, Nat::from(90u8));
    assert_eq!(
        view.owner,
        TransferOwner::Account(account_to_wire(&account))
    );
    assert_eq!(view.fee, Some(Nat::from(10u8)));
    assert_eq!(view.last_error, Some("BadFee".to_string()));

    let purposes = [
        (Purpose::Withdraw, TransferPurpose::Withdraw),
        (Purpose::Swap, TransferPurpose::Swap),
        (Purpose::AddLiquidity, TransferPurpose::AddLiquidity),
        (Purpose::RemoveLiquidity, TransferPurpose::RemoveLiquidity),
        (Purpose::CollectFees, TransferPurpose::CollectFees),
        (Purpose::Refund, TransferPurpose::Refund),
        (Purpose::ProtocolFees, TransferPurpose::ProtocolFees),
    ];
    for (purpose, expected) in purposes {
        let record = TransferRecord {
            purpose,
            ..base.clone()
        };
        assert_eq!(
            transfer_view(&record, &state.store).unwrap().purpose,
            expected
        );
    }
    let states = [
        (
            TransferState::Unknown { since: 5 },
            OpenTransferStatus::Pending { since: 5 },
        ),
        (
            TransferState::Stuck { since: 6 },
            OpenTransferStatus::Stuck { since: 6 },
        ),
    ];
    for (record_state, expected) in states {
        let record = TransferRecord {
            state: record_state,
            ..base.clone()
        };
        assert_eq!(
            transfer_view(&record, &state.store).unwrap().status,
            expected
        );
    }
    let orphan = TransferRecord {
        token: TokenId(9),
        ..base
    };
    assert_eq!(transfer_view(&orphan, &state.store), None);
}

#[test]
fn events_show_their_time_caller_and_kind() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    env.advance(Duration::from_secs(1));
    env.set_caller(user(7));
    add_token(&mut state, &env, ledger(1));
    let result = events_page(
        &state,
        &GetEventsArgs {
            start: 0,
            length: 10,
        },
    );
    assert_eq!(result.log_length, 2);
    assert_eq!(result.events.len(), 2);
    let installed = &result.events[0];
    assert_eq!(
        (installed.id, installed.time, installed.caller),
        (0, START, user(1))
    );
    assert!(matches!(
        installed.kind,
        Some(EventKindView::Installed { .. })
    ));
    let approved = &result.events[1];
    assert_eq!(
        (approved.id, approved.time, approved.caller),
        (1, START + 1_000_000_000, user(7))
    );
    assert!(matches!(
        &approved.kind,
        Some(EventKindView::TokenApproved { ledger: l, .. }) if *l == ledger(1)
    ));
}

#[test]
fn an_event_page_starts_where_asked_and_stops_at_its_length() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    for byte in 1..=4 {
        add_token(&mut state, &env, ledger(byte));
    }
    let ids = |start, length| {
        events_page(&state, &GetEventsArgs { start, length })
            .events
            .into_iter()
            .map(|event| event.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(0, 10), [0, 1, 2, 3, 4]);
    assert_eq!(ids(1, 2), [1, 2]);
    assert!(ids(5, 10).is_empty());
    assert!(ids(0, 0).is_empty());
    set_page_limits(&mut state, &env, 10, 3);
    let ids = |start, length| {
        events_page(&state, &GetEventsArgs { start, length })
            .events
            .into_iter()
            .map(|event| event.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(0, 100), [0, 1, 2]);
}

#[test]
fn an_event_whose_kind_does_not_decode_shows_no_kind() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    // An envelope with a kind number this code does not know.
    let mut bytes = Vec::new();
    let mut encoder = minicbor::Encoder::new(&mut bytes);
    encoder
        .array(5)
        .unwrap()
        .u64(42)
        .unwrap()
        .bytes(user(3).as_slice())
        .unwrap()
        .array(2)
        .unwrap()
        .u32(999)
        .unwrap()
        .array(0)
        .unwrap();
    state.log.append(&bytes).unwrap();
    // A kind naming a token without a row.
    let missing = EventKind::TokenFeeUpdated {
        token: TokenId(5),
        old_fee: 1,
        new_fee: 2,
        by: swapic_dex_core::events::TokenFeeBy::Dex,
    };
    commit_kind(&mut state, &env, missing);
    // Bytes that are not an event at all.
    state.log.append(&vec![0xFF, 0x00]).unwrap();

    let events = events_page(
        &state,
        &GetEventsArgs {
            start: 1,
            length: 10,
        },
    )
    .events;
    assert_eq!(
        events,
        [
            EventView {
                id: 1,
                time: 42,
                caller: user(3),
                kind: None
            },
            EventView {
                id: 2,
                time: START,
                caller: user(1),
                kind: None
            },
            EventView {
                id: 3,
                time: 0,
                caller: Principal::anonymous(),
                kind: None
            },
        ]
    );
}

fn commit_kind(state: &mut TestState, env: &TestEnv, kind: EventKind) {
    state.commit(env, kind, Changes::default()).unwrap();
}

/// Events whose stored and candid forms are each about 400 KB.
fn state_with_big_events(env: &TestEnv) -> TestState {
    let mut state = installed_state(env);
    for _ in 0..4 {
        let kind = EventKind::Upgraded {
            version: swapic_dex_core::types::BuildVersion::default(),
            commit_hash: "x".repeat(400_000),
        };
        commit_kind(&mut state, env, kind);
    }
    state
}

#[test]
fn an_event_page_stops_before_it_passes_the_byte_cap() {
    let env = TestEnv::new();
    let state = state_with_big_events(&env);
    let ids = |start| {
        events_page(&state, &GetEventsArgs { start, length: 100 })
            .events
            .into_iter()
            .map(|event| event.id)
            .collect::<Vec<_>>()
    };
    // The install event plus three of 400 KB fit 1.5 MB; the fourth does not.
    assert_eq!(ids(0), [0, 1, 2, 3]);
    assert_eq!(ids(4), [4]);
    let bytes = event_bytes_page(
        &state,
        &env,
        &GetEventsArgs {
            start: 0,
            length: 100,
        },
    );
    assert_eq!(bytes.blocks.len(), 4);
}

/// Events whose views are about four times their stored size: each sends a thousand refunds
/// of one token, whose id takes one byte stored and its 29-byte ledger in candid.
fn state_with_wide_events(env: &TestEnv) -> TestState {
    let mut state = installed_state(env);
    let token = add_token(&mut state, env, user(7));
    let refund = events::Delivery::Wallet {
        transfer: TransferId(1),
        to: Account::new(Principal::from_slice(&[1]), None),
        token,
        amount: 1,
        fee: 1,
    };
    for _ in 0..3 {
        let kind = EventKind::DepositRefunded {
            purpose: Purpose::Swap,
            reason: events::RefundReason::OperationFailed {
                error: ErrorText::new("slippage"),
            },
            refunds: vec![refund; 1_000],
            deposits: Vec::new(),
        };
        commit_kind(&mut state, env, kind);
    }
    state
}

#[test]
fn an_event_page_stops_before_its_views_pass_the_byte_cap() {
    let env = TestEnv::new();
    let state = state_with_wide_events(&env);
    let stored: usize = (2..5)
        .map(|id| state.log.get(EventId(id)).unwrap().len())
        .sum();
    // The three stored events fit the cap together.
    assert_eq!(state.log.page(2, 100, stored).len(), 3);
    let page = events_page_within(
        &state,
        &GetEventsArgs {
            start: 2,
            length: 100,
        },
        stored,
    );
    // The first view alone is larger than the cap and still comes; the second does not fit.
    assert!(candid_size(&page.events[0]) > stored);
    assert_eq!(
        page.events.iter().map(|event| event.id).collect::<Vec<_>>(),
        [2]
    );
    assert_eq!(page.log_length, 5);
}

#[test]
fn hardening_47_a_page_that_starts_past_the_log_is_empty() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    add_token(&mut state, &env, ledger(1));
    let log_length = state.log.len();
    assert_eq!(log_length, 2);
    for start in [log_length, log_length + 1, 1 << 32, u64::MAX - 1, u64::MAX] {
        let args = GetEventsArgs {
            start,
            length: u32::MAX,
        };
        let page = events_page(&state, &args);
        assert!(page.events.is_empty(), "start {start}");
        assert_eq!(page.log_length, log_length);
        let page = event_bytes_page(&state, &env, &args);
        assert!(page.blocks.is_empty(), "start {start}");
        assert_eq!((page.start, page.log_length), (start, log_length));
        assert_eq!(page.tip_hash, state.store.tip().to_vec());
        assert!(state.log.page(start, usize::MAX, usize::MAX).is_empty());
    }
}

#[test]
fn the_candid_size_of_a_value_leaves_out_its_type_table() {
    assert_eq!(candid_size(&42u64), 8);
    assert_eq!(candid_size(&"abc".to_string()), 4);
    assert_eq!(candid_size(&Some(1u8)), 2);
}

#[test]
fn event_bytes_come_with_the_tip_and_the_certificate() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    add_token(&mut state, &env, ledger(1));
    env.set_certificate(Some(vec![1, 2, 3]));
    let page = event_bytes_page(
        &state,
        &env,
        &GetEventsArgs {
            start: 1,
            length: 10,
        },
    );
    assert_eq!(page.start, 1);
    assert_eq!(page.blocks, [state.log.get(EventId(1)).unwrap()]);
    assert_eq!(page.log_length, 2);
    assert_eq!(page.tip_hash, events::hash(&page.blocks[0]).to_vec());
    assert_eq!(page.tip_hash, state.store.tip().to_vec());
    assert_eq!(page.certificate, Some(vec![1, 2, 3]));
    env.set_certificate(None);
    let page = event_bytes_page(
        &state,
        &env,
        &GetEventsArgs {
            start: 2,
            length: 10,
        },
    );
    assert!(page.blocks.is_empty());
    assert_eq!(page.certificate, None);
}

#[test]
fn the_installed_fee_tiers_show_as_the_install_argument_gave_them() {
    let env = TestEnv::new();
    let state = installed_state(&env);
    assert_eq!(
        config_view(&state).fee_tiers[1],
        WireFeeTier {
            fee: 3_000,
            tick_spacing: 60
        }
    );
    assert_eq!(state.store.pool(PoolId(0)), None);
}

/// An installed state stored in `memory`, with tokens of ledgers 1 and 2.
fn installed_on(memory: &VectorMemory, env: &TestEnv) -> (TestState, TokenId, TokenId) {
    let mut state = state_on(memory);
    crate::lifecycle::install(&mut state, env, crate::lifecycle::Args::Init(init_args())).unwrap();
    let token0 = add_token(&mut state, env, ledger(1));
    let token1 = add_token(&mut state, env, ledger(2));
    (state, token0, token1)
}

/// The owner the range queries ask about.
const OWNER: Principal = user(0x80);

/// Other principal number `i`, 29 bytes like `OWNER`: the even ones sort before it, the odd
/// ones after it.
fn other(i: u32) -> Principal {
    let mut bytes = [if i.is_multiple_of(2) { 0x10 } else { 0xF0 }; 29];
    bytes[1..5].copy_from_slice(&i.to_be_bytes());
    Principal::from_slice(&bytes)
}

/// Rows of others, on both sides of the rows a range query asks about: first a few, then ten
/// times as many.
const FEW: u32 = 1_000;
const MANY: u32 = 10_000;

/// Checks that a query costs about the same among many rows of others as among few. A query
/// that went through the rows of others would read each of them, so ten times the rows would
/// cost about ten times the reads; a query that walks its own key range only reads a few more
/// tree nodes on the way down, and stays under twice the reads.
fn assert_reads_only_its_range(reads: impl Fn(u32) -> u64) {
    let (few, many) = (reads(FEW), reads(MANY));
    assert!(
        few > 0 && many < 2 * few,
        "{few} reads among {FEW} rows of others, {many} among {MANY}"
    );
}

#[test]
fn finding_16_queries_touch_only_own_range_balances_of_one_owner() {
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let (mut state, token0, token1) = installed_on(&memory, &env);
        for i in 0..others {
            state
                .store
                .write_balance(Account::new(other(i), None), token0, 1);
        }
        for subaccount in [None, Some([3; 32])] {
            for token in [token0, token1] {
                let account = Account::new(OWNER, subaccount);
                state.store.write_balance(account, token, 5);
            }
        }
        let args = GetBalancesArgs {
            owner: OWNER,
            start_after: None,
            limit: None,
        };
        reads_of(&memory, |state| {
            assert_eq!(balances_page(state, &args).len(), 4);
        })
    };
    assert_reads_only_its_range(reads);
}

#[test]
fn finding_16_queries_touch_only_own_range_ticks_of_one_pool() {
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let (mut state, token0, token1) = installed_on(&memory, &env);
        let below = add_pool(&mut state, &env, (token0, token1), 500, 10);
        let asked = add_pool(&mut state, &env, (token0, token1), 3_000, 60);
        let above = add_pool(&mut state, &env, (token0, token1), 10_000, 200);
        for i in 0..others {
            let pool = if i.is_multiple_of(2) { below } else { above };
            let tick = i32::try_from(i).unwrap();
            state.store.write_tick(pool, tick, Some(tick_info(1, 1)));
        }
        for tick in [-120, -60, 60, 120] {
            state.store.write_tick(asked, tick, Some(tick_info(5, -5)));
        }
        let args = GetTicksArgs {
            pool: wire_pool(3_000),
            start_after: None,
            limit: None,
        };
        reads_of(&memory, |state| {
            assert_eq!(ticks_page(state, &args).len(), 4);
        })
    };
    assert_reads_only_its_range(reads);
}

#[test]
fn finding_16_queries_touch_only_own_range_transfers_of_one_owner() {
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let (mut state, token0, _) = installed_on(&memory, &env);
        let others = u64::from(others);
        for i in 0..others {
            let owner = Owner::Account(Account::new(other(i as u32), None));
            let id = TransferId(i);
            state
                .store
                .write_transfer(id, Some(transfer(id, token0, owner)));
        }
        for i in 0..3 {
            let owner = Owner::Account(Account::new(OWNER, Some([i as u8; 32])));
            let id = TransferId(others + i);
            state
                .store
                .write_transfer(id, Some(transfer(id, token0, owner)));
        }
        let args = GetTransfersArgs {
            owner: Some(OWNER),
            start_after: None,
            limit: None,
        };
        reads_of(&memory, |state| {
            assert_eq!(transfers_page(state, &args).len(), 3);
        })
    };
    assert_reads_only_its_range(reads);
}

#[test]
fn finding_16_queries_touch_only_own_range_positions_of_one_owner() {
    let position = |owner: Principal| swapic_dex_core::types::PositionState {
        owner: Account::new(owner, None),
        pool: PoolId(0),
        tick_lower: -60,
        tick_upper: 60,
        liquidity: 1,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    };
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let (mut state, _, _) = installed_on(&memory, &env);
        let others = u64::from(others);
        for i in 0..others {
            let id = swapic_dex_core::types::PositionId(i);
            state
                .store
                .write_position(id, Some(position(other(i as u32))));
        }
        for i in 0..3 {
            let id = swapic_dex_core::types::PositionId(others + i);
            state.store.write_position(id, Some(position(OWNER)));
        }
        reads_of(&memory, |state| {
            let ids = state
                .store
                .position_ids_of(&Account::new(OWNER, None), None, 100);
            assert_eq!(ids.len(), 3);
        })
    };
    assert_reads_only_its_range(reads);
}

#[test]
fn finding_16_queries_touch_only_own_range_tokens_after_one_token() {
    let reads = |others: u32| {
        let env = TestEnv::new();
        let memory = VectorMemory::default();
        let (mut state, _, _) = installed_on(&memory, &env);
        for i in 0..others {
            let id = TokenId(2 + i);
            state
                .store
                .write_token(id, crate::testing::token_info(other(i)));
        }
        let args = GetTokensArgs {
            start_after: Some(ledger(1)),
            limit: Some(1),
        };
        reads_of(&memory, |state| {
            assert_eq!(tokens_page(state, &args).len(), 1);
        })
    };
    assert_reads_only_its_range(reads);
}

// Uniswap v4-periphery's StateViewTest and v3-periphery's TickLens tests, read through the
// views. Each test builds the pool state Uniswap's test builds and checks that get_ticks
// shows what StateView or TickLens shows. The pool and position reads of StateViewTest are in
// positions/tests.rs, on the same pool.

/// 10^18, the unit of StateViewTest's amounts.
pub(super) const ETHER: u128 = 1_000_000_000_000_000_000;

/// The tick spacing of the 0.3% pool.
pub(super) const SPACING: i32 = 60;

/// `liquidity` as a signed liquidity change.
pub(super) fn signed(liquidity: u128) -> i128 {
    i128::try_from(liquidity).unwrap()
}

/// StateViewTest's pool: the 0.3% pool of ledgers 1 and 2 at price 1. Liquidity and swaps
/// run straight on the engine with exact liquidity, as v4's test routers run them, and the
/// views read the rows they leave.
pub(super) struct StateViewPool {
    env: TestEnv,
    pub(super) state: TestState,
    id: PoolId,
}

impl StateViewPool {
    pub(super) fn new() -> Self {
        let env = TestEnv::new();
        let mut state = installed_state(&env);
        let token0 = add_token(&mut state, &env, ledger(1));
        let token1 = add_token(&mut state, &env, ledger(2));
        let id = add_pool(&mut state, &env, (token0, token1), 3_000, SPACING);
        Self { env, state, id }
    }

    /// StateViewTest's pool after its tick crossing swap: 10,000 ether of liquidity over
    /// [-60, 60] and over [-600, 600], then 100 ether of token0 sold, which crosses tick -60.
    /// Returns the two positions.
    pub(super) fn crossed() -> (Self, PositionId, PositionId) {
        let mut pool = Self::new();
        let narrow = pool.open((-60, 60), 10_000 * ETHER);
        let wide = pool.open((-600, 600), 10_000 * ETHER);
        pool.swap(true, 100 * ETHER);
        (pool, narrow, wide)
    }

    /// The owner of every position, as v4's liquidity router owns the test's positions.
    pub(super) fn owner() -> Account {
        Account::new(user(1), None)
    }

    /// Runs `write` on the engine and commits the rows it changed.
    fn run<T>(
        &mut self,
        write: impl FnOnce(&mut Overlay<'_, StableStore<VectorMemory>>) -> Result<T, PoolError>,
    ) -> T {
        let mut overlay = Overlay::new(&self.state.store);
        let out = write(&mut overlay).unwrap();
        let changes = overlay.into_changes();
        commit(&mut self.state, &self.env, changes);
        out
    }

    /// v4's `modifyLiquidity` on a new range: a position of `liquidity` over `range`. Returns
    /// it with the amounts of token0 and token1 it took.
    pub(super) fn open_paid(
        &mut self,
        range: (i32, i32),
        liquidity: u128,
    ) -> (PositionId, i128, i128) {
        let (pool, owner, delta) = (self.id, Self::owner(), signed(liquidity));
        let (id, paid) =
            self.run(|ov| engine::open_position(ov, owner, pool, range.0, range.1, delta));
        (id, paid.amount0, paid.amount1)
    }

    pub(super) fn open(&mut self, range: (i32, i32), liquidity: u128) -> PositionId {
        self.open_paid(range, liquidity).0
    }

    /// v4's `modifyLiquidity` without liquidity: books the fees the position earned.
    pub(super) fn poke(&mut self, id: PositionId) {
        self.run(|ov| engine::modify_liquidity(ov, id, 0));
    }

    /// v4's test `swap`: `amount_in` of token0 (or of token1) sold, with no price limit.
    pub(super) fn swap(&mut self, zero_for_one: bool, amount_in: u128) {
        let pool = self.id;
        let mut budget = StepBudget::new(u32::MAX);
        let amount = SwapAmount::ExactIn(amount_in);
        self.run(|ov| engine::swap(ov, pool, zero_for_one, amount, None, 0, &mut budget));
    }

    /// What get_pool shows.
    pub(super) fn view(&self) -> PoolView {
        pool_by_key(&self.state, &wire_pool(3_000)).unwrap()
    }

    /// What get_ticks shows: every initialized tick, lowest first.
    pub(super) fn ticks(&self) -> Vec<TickView> {
        let args = GetTicksArgs {
            pool: wire_pool(3_000),
            start_after: None,
            limit: Some(500),
        };
        ticks_page(&self.state, &args)
    }

    /// The get_ticks entry of `tick`: a page of one that starts there.
    pub(super) fn tick(&self, tick: i32) -> TickView {
        let args = GetTicksArgs {
            pool: wire_pool(3_000),
            start_after: Some(tick - 1),
            limit: Some(1),
        };
        let view = ticks_page(&self.state, &args).pop().unwrap();
        assert_eq!(view.tick, tick, "tick {tick} is not initialized");
        view
    }

    /// What get_position shows.
    pub(super) fn position(&self, id: PositionId) -> PositionView {
        position(&self.state, id.0).unwrap()
    }

    /// The pool's bitmap word `word`.
    fn word(&self, word: i16) -> U256 {
        self.state.store.bitmap_word(self.id, word)
    }

    /// The ticks the pool's bitmap marks, lowest first.
    fn marked_ticks(&self) -> Vec<i32> {
        let mut ticks = Vec::new();
        for (pool, word, bits) in self.state.store.scan_words() {
            if pool != self.id {
                continue;
            }
            for bit in (0..256).filter(|&bit| bits.bit(bit)) {
                let compressed = i32::from(word) * 256 + i32::try_from(bit).unwrap();
                ticks.push(compressed * SPACING);
            }
        }
        ticks.sort_unstable();
        ticks
    }
}

/// Uniswap's `Fuzzers.createFuzzyLiquidityParams` for the 0.3% pool at price 1: a range of
/// usable ticks, and a liquidity from 1 to the most that `u128::MAX / 2` of each token buys
/// over it, never above a tick's maximum divided by `positions` (its tight bound, for tests
/// whose positions may share a tick).
pub(super) fn fuzzy_liquidity(positions: u128) -> impl Strategy<Value = ((i32, i32), u128)> {
    let usable = min_usable_tick(SPACING).unwrap()..=max_usable_tick(SPACING).unwrap();
    (usable.clone(), usable)
        .prop_map(|(a, b)| bound_ticks(a, b))
        .prop_filter("a range that holds liquidity", move |range| {
            most_liquidity(*range, positions) > 0
        })
        .prop_flat_map(move |range| (Just(range), 1..=most_liquidity(range, positions)))
}

/// `Fuzzers.boundTicks`: both ticks rounded toward zero to the spacing and sorted; equal
/// ticks move one spacing apart.
fn bound_ticks(a: i32, b: i32) -> (i32, i32) {
    let (a, b) = (a / SPACING * SPACING, b / SPACING * SPACING);
    let (lower, upper) = (a.min(b), a.max(b));
    if lower < upper {
        (lower, upper)
    } else if lower != min_usable_tick(SPACING).unwrap() {
        (lower - SPACING, upper)
    } else {
        (lower, upper + SPACING)
    }
}

/// `Fuzzers.getLiquidityDeltaFromAmounts` over `range`, bounded as `boundLiquidityDelta`
/// bounds it.
fn most_liquidity((lower, upper): (i32, i32), positions: u128) -> u128 {
    let price = U160::ONE << 96;
    let a = get_sqrt_price_at_tick(lower).unwrap();
    let b = get_sqrt_price_at_tick(upper).unwrap();
    let (most0, most1) = get_amounts_for_liquidity(price, a, b, i128::MAX.unsigned_abs()).unwrap();
    let half = U256::from(u128::MAX / 2);
    let by_amounts =
        get_liquidity_for_amounts(price, a, b, most0.min(half), most1.min(half)).unwrap();
    by_amounts.min(max_liquidity_per_tick(SPACING).unwrap() / positions)
}

/// Uniswap's `TickBitmap.position` of an initialized tick: its word and its bit.
fn bitmap_position(tick: i32) -> (i16, usize) {
    let compressed = tick / SPACING;
    let word = i16::try_from(compressed.div_euclid(256)).unwrap();
    let bit = usize::try_from(compressed.rem_euclid(256)).unwrap();
    (word, bit)
}

/// The ticks of a get_ticks listing.
fn tick_numbers(views: &[TickView]) -> Vec<i32> {
    views.iter().map(|view| view.tick).collect()
}

/// StateView's `getTickLiquidity` of each tick of a listing: the tick, the liquidity that
/// uses it and its net change.
fn tick_liquidity(views: &[TickView]) -> Vec<(i32, Nat, Int)> {
    views
        .iter()
        .map(|view| {
            let used = view.liquidity_gross.clone();
            (view.tick, used, view.liquidity_net.clone())
        })
        .collect()
}

#[test]
fn test_get_tick_liquidity() {
    let mut pool = StateViewPool::new();
    let liquidity = 10 * ETHER;
    pool.open((-60, 60), liquidity);
    assert_eq!(
        tick_liquidity(&pool.ticks()),
        [
            (-60, Nat::from(liquidity), Int::from(signed(liquidity))),
            (60, Nat::from(liquidity), Int::from(-signed(liquidity))),
        ]
    );
}

#[test]
fn test_get_tick_bitmap() {
    let mut pool = StateViewPool::new();
    let (lower, upper) = (-300, 300);
    pool.open((lower, upper), 10_000 * ETHER);
    let (word, bit) = bitmap_position(lower);
    assert_eq!(pool.word(word), U256::ONE << bit);
    let (word, bit) = bitmap_position(upper);
    assert_eq!(pool.word(word), U256::ONE << bit);
    // get_ticks lists exactly the ticks the bitmap marks.
    assert_eq!(pool.marked_ticks(), [lower, upper]);
    assert_eq!(tick_numbers(&pool.ticks()), pool.marked_ticks());
}

#[test]
fn test_get_tick_fee_growth_outside() {
    let (pool, _, _) = StateViewPool::crossed();
    assert_eq!(pool.view().tick, -139);
    // Uniswap's number, which it checked against the pool manager's own getter.
    let lower = pool.tick(-60);
    assert_eq!(
        lower.fee_growth_outside0_x128,
        Nat::from(3_076_214_778_951_936_192_155_253_373_200_636_u128)
    );
    assert_eq!(lower.fee_growth_outside1_x128, Nat::from(0u8));
    let upper = pool.tick(60);
    assert_eq!(upper.fee_growth_outside0_x128, Nat::from(0u8));
    assert_eq!(upper.fee_growth_outside1_x128, Nat::from(0u8));
}

#[test]
fn test_get_tick_info() {
    let (pool, _, _) = StateViewPool::crossed();
    assert_eq!(pool.view().tick, -139);
    let info = pool.tick(-60);
    assert_eq!(info.liquidity_gross, Nat::from(10_000 * ETHER));
    assert_eq!(info.liquidity_net, Int::from(signed(10_000 * ETHER)));
    assert_ne!(info.fee_growth_outside0_x128, Nat::from(0u8));
    assert_eq!(info.fee_growth_outside1_x128, Nat::from(0u8));
    // StateView's getTickInfo, getTickLiquidity and getTickFeeGrowthOutside are one get_ticks
    // entry here, the same whether the page starts at the tick or lists the whole pool.
    let listed = pool.ticks().into_iter().find(|view| view.tick == -60);
    assert_eq!(listed, Some(info));
}

proptest! {
    // A fresh canister costs most of a case, so the cases are few.
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn test_fuzz_get_tick_liquidity((range, liquidity) in fuzzy_liquidity(1)) {
        let mut pool = StateViewPool::new();
        pool.open(range, liquidity);
        let expected = [
            (range.0, Nat::from(liquidity), Int::from(signed(liquidity))),
            (range.1, Nat::from(liquidity), Int::from(-signed(liquidity))),
        ];
        prop_assert_eq!(tick_liquidity(&pool.ticks()), expected);
        // StateView's getTickInfo agrees: the same entries, read one at a time.
        prop_assert_eq!(vec![pool.tick(range.0), pool.tick(range.1)], pool.ticks());
    }

    #[test]
    fn test_fuzz_get_tick_liquidity_two_positions(
        (a, liquidity_a) in fuzzy_liquidity(2),
        (b, liquidity_b) in fuzzy_liquidity(2),
    ) {
        let mut pool = StateViewPool::new();
        pool.open(a, liquidity_a);
        pool.open(b, liquidity_b);
        // A tick holds the liquidity of every range that ends on it: the range's liquidity is
        // added where it starts and taken where it ends. Shared ticks hold both.
        let mut expected: BTreeMap<i32, (u128, i128)> = BTreeMap::new();
        for ((lower, upper), liquidity) in [(a, liquidity_a), (b, liquidity_b)] {
            let at = expected.entry(lower).or_default();
            *at = (at.0 + liquidity, at.1 + signed(liquidity));
            let at = expected.entry(upper).or_default();
            *at = (at.0 + liquidity, at.1 - signed(liquidity));
        }
        let expected: Vec<(i32, Nat, Int)> = expected
            .into_iter()
            .map(|(tick, (used, net))| (tick, Nat::from(used), Int::from(net)))
            .collect();
        prop_assert_eq!(tick_liquidity(&pool.ticks()), expected);
    }

    #[test]
    fn test_fuzz_get_tick_bitmap((range, liquidity) in fuzzy_liquidity(1)) {
        let mut pool = StateViewPool::new();
        pool.open(range, liquidity);
        let (word, bit) = bitmap_position(range.0);
        let (word_upper, bit_upper) = bitmap_position(range.1);
        // The two ticks may share a word.
        if word == word_upper {
            prop_assert_eq!(pool.word(word), (U256::ONE << bit) | (U256::ONE << bit_upper));
        } else {
            prop_assert_eq!(pool.word(word), U256::ONE << bit);
            prop_assert_eq!(pool.word(word_upper), U256::ONE << bit_upper);
        }
        // get_ticks lists exactly the ticks the bitmap marks.
        prop_assert_eq!(pool.marked_ticks(), vec![range.0, range.1]);
        prop_assert_eq!(tick_numbers(&pool.ticks()), pool.marked_ticks());
    }
}

/// TickLens's full range liquidity: what 1,000,000 of each token buys over the full range at
/// price 1.
const FULL_RANGE_LIQUIDITY: u128 = 1_000_000;

/// TickLens's fixture: ledgers 1 and 2 approved, and their 0.3% pool created at price 1 with
/// a full range position of 1,000,000 of each token, as its `createPool` mints it.
fn tick_lens() -> (kit::TestCustody, TestEnv) {
    let (custody, env, _) = kit::setup();
    kit::approve(&env, 1);
    kit::approve(&env, 2);
    kit::create_pool(&custody, 1, 2);
    let liquidity = mint(&custody, &env, kit::FULL_RANGE, 1_000_000);
    assert_eq!(liquidity, FULL_RANGE_LIQUIDITY);
    (custody, env)
}

/// TickLens's `mint`: a position over `range`, opened through `open_position` with `amount`
/// of each token from the caller's DEX balance, as the position manager mints it. Returns its
/// liquidity.
fn mint(custody: &kit::TestCustody, env: &TestEnv, range: (i32, i32), amount: u128) -> u128 {
    let token = |byte| read_state(|state| state.store.token_by_ledger(&ledger(byte))).unwrap();
    kit::fund(env, kit::alice(), token(1), amount);
    kit::fund(env, kit::alice(), token(2), amount);
    let args = OpenPositionArgs {
        tick_lower: range.0,
        tick_upper: range.1,
        ..kit::open_args((1, 2), amount, amount, kit::dex_balance())
    };
    let opened = kit::run(flows::open_position(custody, &args)).unwrap();
    u128_from_nat(&opened.liquidity_added).unwrap()
}

/// TickLens's `getTickBitmapIndex`: the bitmap word of `tick`.
fn tick_bitmap_index(tick: i32) -> i16 {
    i16::try_from(tick.div_euclid(SPACING).div_euclid(256)).unwrap()
}

/// TickLens's `getPopulatedTicksInWord` through get_ticks: the initialized ticks of bitmap
/// word `word`, one page that starts at the word's first tick. TickLens lists them highest
/// first, get_ticks lowest first.
fn populated_ticks_in_word(word: i16) -> Vec<(i32, Nat, Int)> {
    let first = i32::from(word) * 256 * SPACING;
    let last = first + 255 * SPACING;
    let args = GetTicksArgs {
        pool: wire_pool(3_000),
        start_after: Some(first - 1),
        limit: Some(256),
    };
    let page = read_state(|state| ticks_page(state, &args));
    let in_word: Vec<TickView> = page
        .into_iter()
        .take_while(|view| view.tick <= last)
        .collect();
    tick_liquidity(&in_word)
}

/// A populated tick as TickLens shows it: the tick, the liquidity that uses it and its net
/// change.
fn populated(tick: i32, used: u128, net: i128) -> (i32, Nat, Int) {
    (tick, Nat::from(used), Int::from(net))
}

#[test]
fn works_for_min_max() {
    let _lens = tick_lens();
    let (min, max) = kit::FULL_RANGE;
    let full = FULL_RANGE_LIQUIDITY;
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(min)),
        [populated(min, full, signed(full))]
    );
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(max)),
        [populated(max, full, -signed(full))]
    );
}

#[test]
fn works_for_min_max_and_minus_2_minus_1_0_1() {
    let (custody, env) = tick_lens();
    let (minus, plus) = (-SPACING, SPACING);
    let liquidity = [
        mint(&custody, &env, (minus * 2, minus), 2),
        mint(&custody, &env, (minus * 2, 0), 3),
        mint(&custody, &env, (minus * 2, plus), 5),
        mint(&custody, &env, (minus, 0), 7),
        mint(&custody, &env, (minus, plus), 11),
        mint(&custody, &env, (0, plus), 13),
    ];
    let [l0, l1, l2, l3, l4, l5] = liquidity;
    let [n0, n1, n2, n3, n4, n5] = liquidity.map(signed);
    let (min, max) = kit::FULL_RANGE;
    let full = FULL_RANGE_LIQUIDITY;
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(min)),
        [populated(min, full, signed(full))]
    );
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(minus)),
        [
            populated(minus * 2, l0 + l1 + l2, n0 + n1 + n2),
            populated(minus, l3 + l4 + l0, n3 + n4 - n0),
        ]
    );
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(plus)),
        [
            populated(0, l5 + l1 + l3, n5 - n1 - n3),
            populated(plus, l2 + l4 + l5, -n2 - n4 - n5),
        ]
    );
    assert_eq!(
        populated_ticks_in_word(tick_bitmap_index(max)),
        [populated(max, full, -signed(full))]
    );
}

#[test]
fn fully_populated_ticks() {
    let (custody, env) = tick_lens();
    // Ranges nested around the middle of word 0 initialize each of its 256 ticks.
    for i in 0..128 {
        mint(&custody, &env, (i * SPACING, (255 - i) * SPACING), 100);
    }
    let ticks = populated_ticks_in_word(tick_bitmap_index(0));
    assert_eq!(ticks.len(), 256);
    let listed: Vec<i32> = ticks.iter().map(|(tick, _, _)| *tick).collect();
    let every: Vec<i32> = (0..256).map(|i| i * SPACING).collect();
    assert_eq!(listed, every);
}
