use std::time::Duration;

use ic_stable_structures::VectorMemory;
use swapic_dex_core::store::StoreMut;

use alloy_primitives::U256;
use candid::{Int, Nat, Principal};
use swapic_dex_api_canister::get_balances::BalanceCursor;
use swapic_dex_api_canister::{
    Account as WireAccount, EventKindView, FeeTier as WireFeeTier, PauseState as WirePauseState,
    PoolKey as WirePoolKey,
};
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::journal::{
    ErrorText, Owner, Purpose, TransferKind, TransferRecord, TransferState,
};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{Account, EventId, PoolId, TickInfo, TokenId, TransferId};

use super::*;
use crate::state::config::default_limits;
use crate::testing::{
    add_pool, add_token, init_args, installed_state, ledger, reads_of, state_on, user, TestEnv,
    TestState, GOVERNANCE, GUARDIANS, START,
};
use crate::wire::{account_to_wire, limits_to_wire};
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
