use alloy_primitives::U256;
use candid::{Int, Nat, Principal};
use swapic_dex_api_canister as api;
use swapic_dex_core::events::{
    Delivery, DepositReceipt, DesiredAmounts, EventKind, FeesCollected, HopRecord, LiquidityAdded,
    LiquidityRemoved, Minimums, PauseBy, RefundReason, Source, Swapped, TokenFeeBy, TokenPauseBy,
};
use swapic_dex_core::journal::{
    ErrorText, FailCause, LedgerError, LedgerReply, Purpose, RetryReason,
};
use swapic_dex_core::route::{RouteError, SwapMode};
use swapic_dex_core::store::{MemStore, StoreMut};
use swapic_dex_core::types::{
    Account, AccountError, BuildVersion, Config, EventId, Fee, FeeTier, LedgerKind, PauseState,
    PauseSwitch, PoolId, PoolKey, PoolState, PositionId, TickSpacing, TokenId, TransferId,
};

use super::events::config_record;
use super::results::INTERNAL_ERROR_CODE;
use super::*;
use crate::flows::testkit::error_lines;
use crate::state::config::default_limits;
use crate::testing::{ledger, token_info, user};

fn nat(text: &str) -> Nat {
    text.parse().unwrap()
}

fn wire_account(owner: Principal, subaccount: Option<Vec<u8>>) -> api::Account {
    api::Account { owner, subaccount }
}

#[test]
fn u128_values_become_nats_and_back() {
    for value in [0, 1, u128::MAX - 1, u128::MAX] {
        let wire = nat_from_u128(value);
        assert_eq!(wire, nat(&value.to_string()));
        assert_eq!(u128_from_nat(&wire), Some(value));
    }
}

#[test]
fn a_nat_above_u128_does_not_fit() {
    let above = nat_from_u128(u128::MAX) + Nat::from(1u8);
    assert_eq!(u128_from_nat(&above), None);
}

#[test]
fn u256_values_become_nats() {
    let two_128 = U256::ONE << 128;
    for value in [
        U256::ZERO,
        U256::ONE,
        U256::from(u128::MAX),
        two_128,
        two_128 + U256::ONE,
        (U256::ONE << 160) - U256::ONE,
        U256::MAX - U256::ONE,
        U256::MAX,
    ] {
        assert_eq!(nat_from_u256(value), nat(&value.to_string()), "{value}");
    }
}

#[test]
fn i128_values_become_ints() {
    for value in [i128::MIN, i128::MIN + 1, -1, 0, 1, i128::MAX - 1, i128::MAX] {
        let expected: Int = value.to_string().parse().unwrap();
        assert_eq!(int_from_i128(value), expected);
    }
}

#[test]
fn build_versions_round_trip() {
    let version = BuildVersion {
        major: u32::MAX,
        minor: 0,
        patch: 7,
    };
    let wire = build_version_to_wire(version);
    assert_eq!((wire.major, wire.minor, wire.patch), (u32::MAX, 0, 7));
    assert_eq!(build_version_from_wire(&wire), version);
}

#[test]
fn the_default_subaccount_is_absent_on_the_wire() {
    let account = Account::new(user(1), None);
    assert_eq!(account_to_wire(&account), wire_account(user(1), None));
    assert_eq!(
        account_to_wire(&Account::new(user(1), Some([0; 32]))),
        wire_account(user(1), None)
    );
    assert_eq!(account_from_wire(&wire_account(user(1), None)), Ok(account));
    assert_eq!(
        account_from_wire(&wire_account(user(1), Some(vec![0; 32]))),
        Ok(account)
    );
}

#[test]
fn other_subaccounts_round_trip() {
    let account = Account::new(user(1), Some([9; 32]));
    let wire = account_to_wire(&account);
    assert_eq!(wire, wire_account(user(1), Some(vec![9; 32])));
    assert_eq!(account_from_wire(&wire), Ok(account));
}

#[test]
fn a_subaccount_of_another_length_is_refused() {
    for len in [0, 31, 33] {
        assert_eq!(
            account_from_wire(&wire_account(user(1), Some(vec![1; len]))),
            Err(AccountError::InvalidSubaccount { len })
        );
    }
}

#[test]
fn pause_states_and_switches_convert() {
    let paused = PauseState {
        swaps: true,
        add_liquidity: false,
        remove_liquidity: true,
        deposits: false,
        withdrawals: true,
    };
    assert_eq!(
        pause_state_to_wire(paused),
        api::PauseState {
            swaps: true,
            add_liquidity: false,
            remove_liquidity: true,
            deposits: false,
            withdrawals: true,
        }
    );
    let pairs = [
        (PauseSwitch::Swaps, api::PauseSwitch::Swaps),
        (PauseSwitch::AddLiquidity, api::PauseSwitch::AddLiquidity),
        (
            PauseSwitch::RemoveLiquidity,
            api::PauseSwitch::RemoveLiquidity,
        ),
        (PauseSwitch::Deposits, api::PauseSwitch::Deposits),
        (PauseSwitch::Withdrawals, api::PauseSwitch::Withdrawals),
    ];
    for (domain, wire) in pairs {
        assert_eq!(pause_switch_to_wire(domain), wire);
        assert_eq!(pause_switch_from_wire(wire), domain);
    }
}

#[test]
fn ledger_kinds_convert() {
    for (domain, wire) in [
        (LedgerKind::Dfinity, api::LedgerKind::Dfinity),
        (LedgerKind::Other, api::LedgerKind::Other),
    ] {
        assert_eq!(ledger_kind_to_wire(domain), wire);
        assert_eq!(ledger_kind_from_wire(wire), domain);
    }
}

#[test]
fn fee_tiers_convert_and_invalid_ones_are_refused() {
    for (fee, spacing) in [(0, 1), (3_000, 60), (999_999, 16_383)] {
        let wire = api::FeeTier {
            fee,
            tick_spacing: spacing,
        };
        let tier = fee_tier_from_wire(&wire).unwrap();
        assert_eq!((tier.fee.pips(), tier.tick_spacing.get()), (fee, spacing));
        assert_eq!(fee_tier_to_wire(tier), wire);
    }
    let tier = |fee, tick_spacing| api::FeeTier { fee, tick_spacing };
    assert_eq!(
        fee_tier_from_wire(&tier(1_000_000, 60)),
        Err(FeeTierError::Fee { pips: 1_000_000 })
    );
    for spacing in [i32::MIN, -1, 0, 16_384] {
        assert_eq!(
            fee_tier_from_wire(&tier(500, spacing)),
            Err(FeeTierError::TickSpacing { spacing })
        );
    }
}

#[test]
fn limits_round_trip_field_by_field() {
    let mut limits = default_limits();
    limits.max_swap_steps = 1;
    limits.max_quote_routes = 2;
    limits.max_quote_steps = 3;
    limits.max_page_size = 4;
    limits.max_events_per_page = 5;
    limits.max_in_flight_per_caller = 6;
    limits.max_in_flight_total = 7;
    limits.max_open_transfers_per_token = 8;
    limits.ledger_call_timeout_seconds = 9;
    limits.settle_interval_seconds = 10;
    limits.settle_batch = 11;
    let wire = limits_to_wire(limits);
    assert_eq!(
        [
            wire.max_swap_steps,
            wire.max_quote_routes,
            wire.max_quote_steps,
            wire.max_page_size,
            wire.max_events_per_page,
            wire.max_in_flight_per_caller,
            wire.max_in_flight_total,
            wire.max_open_transfers_per_token,
            wire.ledger_call_timeout_seconds,
            wire.settle_interval_seconds,
            wire.settle_batch,
        ],
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
    );
    assert_eq!(limits_from_wire(&wire), limits);
}

/// A store with tokens 0 (ledger 1), 1 (ledger 2) and 2 (ledger 3), and pool 0 of tokens 0 and
/// 1 at 0.3%.
fn named_store() -> MemStore {
    let mut store = MemStore::default();
    for (id, byte) in [(0, 1), (1, 2), (2, 3)] {
        store.write_token(TokenId(id), token_info(ledger(byte)));
    }
    store.write_pool(
        PoolId(0),
        PoolState {
            token0: TokenId(0),
            token1: TokenId(1),
            fee: Fee::new(3_000).unwrap(),
            tick_spacing: TickSpacing::new(60).unwrap(),
            sqrt_price_x96: U256::ONE << 96,
            tick: 0,
            liquidity: 0,
            fee_growth_global0_x128: U256::ZERO,
            fee_growth_global1_x128: U256::ZERO,
            reserve0: 0,
            reserve1: 0,
            created_event: EventId(4),
        },
    );
    store
}

fn wire_pool() -> api::PoolKey {
    api::PoolKey {
        token0: ledger(1),
        token1: ledger(2),
        fee: 3_000,
    }
}

#[test]
fn pool_keys_convert_through_the_token_rows() {
    let store = named_store();
    let key = PoolKey {
        token0: TokenId(0),
        token1: TokenId(1),
        fee: Fee::new(3_000).unwrap(),
    };
    assert_eq!(pool_key_to_wire(&key, &store), Some(wire_pool()));
    assert_eq!(pool_key_from_wire(&wire_pool(), &store), Some(key));
}

#[test]
fn a_pool_key_naming_a_missing_token_has_no_wire_form() {
    let store = named_store();
    let key = |token0, token1| PoolKey {
        token0: TokenId(token0),
        token1: TokenId(token1),
        fee: Fee::new(500).unwrap(),
    };
    assert_eq!(pool_key_to_wire(&key(0, 9), &store), None);
    assert_eq!(pool_key_to_wire(&key(9, 0), &store), None);
}

#[test]
fn a_wire_pool_key_that_no_pool_can_have_is_none() {
    let store = named_store();
    let key = |token0, token1, fee| api::PoolKey {
        token0,
        token1,
        fee,
    };
    // An unknown ledger on either side.
    assert_eq!(
        pool_key_from_wire(&key(ledger(9), ledger(2), 500), &store),
        None
    );
    assert_eq!(
        pool_key_from_wire(&key(ledger(1), ledger(9), 500), &store),
        None
    );
    // Not sorted, or one token twice.
    assert_eq!(
        pool_key_from_wire(&key(ledger(2), ledger(1), 500), &store),
        None
    );
    assert_eq!(
        pool_key_from_wire(&key(ledger(1), ledger(1), 500), &store),
        None
    );
    // A fee no pool can have.
    assert_eq!(
        pool_key_from_wire(&key(ledger(1), ledger(2), 1_000_000), &store),
        None
    );
}

fn config() -> Config {
    Config {
        layout_version: 1,
        version: BuildVersion {
            major: 1,
            minor: 2,
            patch: 3,
        },
        commit_hash: "abc".to_string(),
        test_mode: true,
        sns_governance: user(7),
        guardians: vec![user(8)],
        paused: PauseState {
            deposits: true,
            ..PauseState::default()
        },
        protocol_fee_divisor: 4,
        fee_tiers: vec![FeeTier {
            fee: Fee::new(500).unwrap(),
            tick_spacing: TickSpacing::new(10).unwrap(),
        }],
        limits: default_limits(),
    }
}

#[test]
fn the_config_record_shows_every_setting() {
    assert_eq!(
        config_record(&config()),
        api::ConfigRecord {
            layout_version: 1,
            version: bity_ic_types::BuildVersion {
                major: 1,
                minor: 2,
                patch: 3,
            },
            commit_hash: "abc".to_string(),
            test_mode: true,
            sns_governance: user(7),
            guardians: vec![user(8)],
            paused: api::PauseState {
                swaps: false,
                add_liquidity: false,
                remove_liquidity: false,
                deposits: true,
                withdrawals: false,
            },
            protocol_fee_divisor: 4,
            fee_tiers: vec![api::FeeTier {
                fee: 500,
                tick_spacing: 10,
            }],
            limits: limits_to_wire(default_limits()),
        }
    );
}

fn account(byte: u8) -> Account {
    Account::new(user(byte), Some([byte; 32]))
}

fn wire(byte: u8) -> api::Account {
    account_to_wire(&account(byte))
}

fn to_dex(token: u32, amount: u128) -> Delivery {
    Delivery::DexBalance {
        account: account(1),
        token: TokenId(token),
        amount,
    }
}

fn to_wallet(token: u32) -> Delivery {
    Delivery::Wallet {
        transfer: TransferId(8),
        to: account(2),
        token: TokenId(token),
        amount: 100,
        fee: 10,
    }
}

fn dex_record(token: Principal, amount: u128) -> api::DeliveryRecord {
    api::DeliveryRecord::DexBalance {
        account: wire(1),
        token,
        amount: Nat::from(amount),
    }
}

fn wallet_record(token: Principal) -> api::DeliveryRecord {
    api::DeliveryRecord::Wallet {
        transfer: 8,
        to: wire(2),
        token,
        amount: Nat::from(100u8),
        fee: Nat::from(10u8),
    }
}

fn hop() -> HopRecord {
    HopRecord {
        pool: PoolId(0),
        zero_for_one: true,
        amount_in: 1,
        amount_out: 2,
        lp_fee: 3,
        protocol_fee: 4,
        sqrt_price_after: U256::from(5u8),
        tick_after: -6,
        liquidity_after: 7,
        steps: 8,
        initialized_ticks_crossed: 9,
    }
}

fn hop_record() -> api::HopRecord {
    api::HopRecord {
        pool: wire_pool(),
        zero_for_one: true,
        amount_in: Nat::from(1u8),
        amount_out: Nat::from(2u8),
        lp_fee: Nat::from(3u8),
        protocol_fee: Nat::from(4u8),
        sqrt_price_after: Nat::from(5u8),
        tick_after: -6,
        liquidity_after: Nat::from(7u8),
        steps: 8,
        initialized_ticks_crossed: 9,
    }
}

/// The wallet deposit of 100 of token 0 (ledger 1) from account 3.
fn receipt() -> DepositReceipt {
    DepositReceipt {
        token: TokenId(0),
        from: account(3),
        amount: 100,
        memo: [5; 16],
        block_index: 44,
    }
}

fn receipt_record() -> api::DepositReceiptRecord {
    api::DepositReceiptRecord {
        token: ledger(1),
        from: wire(3),
        amount: Nat::from(100u8),
        memo: vec![5; 16],
        block_index: Nat::from(44u8),
    }
}

fn swapped(mode: SwapMode, leftover: Option<Delivery>) -> Swapped {
    Swapped {
        from: account(3),
        source: Source::Wallet,
        mode,
        token_in: TokenId(0),
        token_out: TokenId(1),
        amount_in: 100,
        amount_out: 90,
        amount_limit: 80,
        hops: vec![hop()],
        delivery: to_dex(1, 90),
        leftover,
        deposit: Some(receipt()),
    }
}

fn swapped_record(
    mode: api::SwapMode,
    leftover: Option<api::DeliveryRecord>,
) -> api::SwappedRecord {
    api::SwappedRecord {
        from: wire(3),
        source: api::SourceKind::Wallet,
        mode,
        token_in: ledger(1),
        token_out: ledger(2),
        amount_in: Nat::from(100u8),
        amount_out: Nat::from(90u8),
        amount_limit: Nat::from(80u8),
        hops: vec![hop_record()],
        delivery: dex_record(ledger(2), 90),
        leftover,
        deposit: Some(receipt_record()),
    }
}

fn minimums() -> Minimums {
    Minimums {
        amount0: 1,
        amount1: 2,
    }
}

fn wire_minimums() -> api::Minimums {
    api::Minimums {
        amount0: Nat::from(1u8),
        amount1: Nat::from(2u8),
    }
}

fn text(value: &str) -> ErrorText {
    ErrorText::new(value)
}

fn version() -> BuildVersion {
    BuildVersion {
        major: 2,
        minor: 0,
        patch: 1,
    }
}

fn wire_version() -> bity_ic_types::BuildVersion {
    build_version_to_wire(version())
}

/// Every kind of event with the view it must show, covering every variant of every nested
/// enum at least once.
fn kinds_and_views() -> Vec<(EventKind, api::EventKindView)> {
    use api::EventKindView as V;
    vec![
        (
            EventKind::Installed { config: config() },
            V::Installed {
                config: config_record(&config()),
            },
        ),
        (
            EventKind::Upgraded {
                version: version(),
                commit_hash: "def".to_string(),
            },
            V::Upgraded {
                version: wire_version(),
                commit_hash: "def".to_string(),
            },
        ),
        (
            EventKind::TokenApproved {
                token: TokenId(2),
                ledger: ledger(3),
                symbol: "OGY".to_string(),
                decimals: 8,
                fee: 200_000,
                minting_account: Some(account(4)),
                ledger_kind: LedgerKind::Other,
                ledger_controllers: vec![user(9)],
                ledger_module_hash: Some([7; 32]),
            },
            V::TokenApproved {
                ledger: ledger(3),
                symbol: "OGY".to_string(),
                decimals: 8,
                fee: Nat::from(200_000u32),
                minting_account: Some(wire(4)),
                ledger_kind: api::LedgerKind::Other,
                ledger_controllers: vec![user(9)],
                ledger_module_hash: Some(vec![7; 32]),
            },
        ),
        (
            EventKind::TokenApproved {
                token: TokenId(2),
                ledger: ledger(3),
                symbol: String::new(),
                decimals: 0,
                fee: 0,
                minting_account: None,
                ledger_kind: LedgerKind::Dfinity,
                ledger_controllers: Vec::new(),
                ledger_module_hash: None,
            },
            V::TokenApproved {
                ledger: ledger(3),
                symbol: String::new(),
                decimals: 0,
                fee: Nat::from(0u8),
                minting_account: None,
                ledger_kind: api::LedgerKind::Dfinity,
                ledger_controllers: Vec::new(),
                ledger_module_hash: None,
            },
        ),
        (
            EventKind::FeeTierAdded {
                fee: Fee::new(100).unwrap(),
                tick_spacing: TickSpacing::new(1).unwrap(),
            },
            V::FeeTierAdded(api::FeeTier {
                fee: 100,
                tick_spacing: 1,
            }),
        ),
        (
            EventKind::LimitsSet {
                limits: default_limits(),
            },
            V::LimitsSet {
                limits: limits_to_wire(default_limits()),
            },
        ),
        (
            EventKind::PauseChanged {
                by: PauseBy::Sns,
                paused: PauseState::default(),
            },
            V::PauseChanged {
                by: api::PauseBy::Sns,
                paused: api::PauseState::default(),
            },
        ),
        (
            EventKind::PauseChanged {
                by: PauseBy::Guardian,
                paused: PauseState {
                    swaps: true,
                    ..PauseState::default()
                },
            },
            V::PauseChanged {
                by: api::PauseBy::Guardian,
                paused: api::PauseState {
                    swaps: true,
                    ..api::PauseState::default()
                },
            },
        ),
        (
            EventKind::GuardiansChanged {
                guardians: vec![user(1), user(2)],
            },
            V::GuardiansChanged {
                guardians: vec![user(1), user(2)],
            },
        ),
        (
            EventKind::ProtocolFeeSet { divisor: 6 },
            V::ProtocolFeeSet { divisor: 6 },
        ),
        (
            EventKind::PoolCreated {
                pool: PoolId(0),
                token0: TokenId(0),
                token1: TokenId(1),
                fee: Fee::new(3_000).unwrap(),
                tick_spacing: TickSpacing::new(60).unwrap(),
                sqrt_price_x96: U256::MAX,
                tick: -887_272,
            },
            V::PoolCreated {
                pool_id: 0,
                pool: wire_pool(),
                tick_spacing: 60,
                sqrt_price_x96: nat_from_u256(U256::MAX),
                tick: -887_272,
            },
        ),
        (
            EventKind::DepositStarted {
                transfer: TransferId(1),
                token: TokenId(0),
                from: account(1),
                amount: u128::MAX,
                purpose: Purpose::Swap,
                memo: [7; 16],
                created_at_time: 5,
                reply: LedgerReply::Unknown {
                    message: text("timeout"),
                },
            },
            V::DepositStarted {
                transfer: 1,
                token: ledger(1),
                from: wire(1),
                amount: nat_from_u128(u128::MAX),
                purpose: api::TransferPurpose::Swap,
                memo: vec![7; 16],
                created_at_time: 5,
                reply: api::LedgerReplyRecord::Unknown {
                    message: "timeout".to_string(),
                },
            },
        ),
        (
            EventKind::WithdrawStarted {
                transfer: TransferId(2),
                token: TokenId(1),
                from: account(1),
                to: account(2),
                amount: 100,
                fee: 10,
            },
            V::WithdrawStarted {
                transfer: 2,
                token: ledger(2),
                from: wire(1),
                to: wire(2),
                amount: Nat::from(100u8),
                fee: Nat::from(10u8),
            },
        ),
        (
            EventKind::Swapped(Box::new(swapped(SwapMode::ExactInput, None))),
            V::Swapped(Box::new(swapped_record(api::SwapMode::ExactInput, None))),
        ),
        (
            EventKind::Swapped(Box::new(swapped(SwapMode::ExactOutput, Some(to_wallet(0))))),
            V::Swapped(Box::new(swapped_record(
                api::SwapMode::ExactOutput,
                Some(wallet_record(ledger(1))),
            ))),
        ),
        (
            EventKind::Swapped(Box::new(Swapped {
                source: Source::DexBalance,
                deposit: None,
                ..swapped(SwapMode::ExactInput, None)
            })),
            V::Swapped(Box::new(api::SwappedRecord {
                source: api::SourceKind::DexBalance,
                deposit: None,
                ..swapped_record(api::SwapMode::ExactInput, None)
            })),
        ),
        (
            EventKind::LiquidityAdded(Box::new(LiquidityAdded {
                position: PositionId(9),
                opened: true,
                owner: account(1),
                from: account(2),
                source: Source::Wallet,
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_added: 10,
                liquidity_after: 11,
                amount0: 12,
                amount1: 13,
                fees_owed0: 14,
                fees_owed1: 15,
                minimums: minimums(),
                returned: vec![to_dex(0, 1), to_wallet(1)],
                deposits: vec![receipt()],
                desired: DesiredAmounts {
                    amount0: 16,
                    amount1: 17,
                },
            })),
            V::LiquidityAdded(api::LiquidityAddedRecord {
                position: 9,
                opened: true,
                owner: wire(1),
                from: wire(2),
                source: api::SourceKind::Wallet,
                pool: wire_pool(),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_added: Nat::from(10u8),
                liquidity_after: Nat::from(11u8),
                amount0: Nat::from(12u8),
                amount1: Nat::from(13u8),
                fees_owed0: Nat::from(14u8),
                fees_owed1: Nat::from(15u8),
                minimums: wire_minimums(),
                returned: vec![dex_record(ledger(1), 1), wallet_record(ledger(2))],
                deposits: vec![receipt_record()],
                desired: api::DesiredAmounts {
                    amount0: Nat::from(16u8),
                    amount1: Nat::from(17u8),
                },
            }),
        ),
        (
            EventKind::LiquidityRemoved(Box::new(LiquidityRemoved {
                position: PositionId(9),
                owner: account(1),
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_removed: 10,
                liquidity_after: 0,
                closed: true,
                amount0: 12,
                amount1: 13,
                fees0: 14,
                fees1: 15,
                minimums: minimums(),
                deliveries: vec![to_wallet(0)],
            })),
            V::LiquidityRemoved(api::LiquidityRemovedRecord {
                position: 9,
                owner: wire(1),
                pool: wire_pool(),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_removed: Nat::from(10u8),
                liquidity_after: Nat::from(0u8),
                closed: true,
                amount0: Nat::from(12u8),
                amount1: Nat::from(13u8),
                fees0: Nat::from(14u8),
                fees1: Nat::from(15u8),
                minimums: wire_minimums(),
                deliveries: vec![wallet_record(ledger(1))],
            }),
        ),
        (
            EventKind::FeesCollected(Box::new(FeesCollected {
                position: PositionId(9),
                owner: account(1),
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                fees0: 14,
                fees1: 15,
                deliveries: vec![to_dex(1, 15)],
            })),
            V::FeesCollected(api::FeesCollectedRecord {
                position: 9,
                owner: wire(1),
                pool: wire_pool(),
                tick_lower: -60,
                tick_upper: 60,
                fees0: Nat::from(14u8),
                fees1: Nat::from(15u8),
                deliveries: vec![dex_record(ledger(2), 15)],
            }),
        ),
        (
            EventKind::TransferSettled {
                transfer: TransferId(1),
                block_index: u128::MAX,
                duplicate: true,
            },
            V::TransferSettled {
                transfer: 1,
                block_index: nat_from_u128(u128::MAX),
                duplicate: true,
            },
        ),
        (
            EventKind::TransferFailed {
                transfer: TransferId(1),
                cause: FailCause::FeeChanged {
                    old_fee: 10,
                    new_fee: Some(20),
                },
            },
            V::TransferFailed {
                transfer: 1,
                cause: api::FailCauseRecord::FeeChanged {
                    old_fee: Nat::from(10u8),
                    new_fee: Some(Nat::from(20u8)),
                },
            },
        ),
        (
            EventKind::TransferFailed {
                transfer: TransferId(1),
                cause: FailCause::FeeChanged {
                    old_fee: u128::MAX,
                    new_fee: None,
                },
            },
            V::TransferFailed {
                transfer: 1,
                cause: api::FailCauseRecord::FeeChanged {
                    old_fee: nat_from_u128(u128::MAX),
                    new_fee: None,
                },
            },
        ),
        (
            EventKind::TransferFailed {
                transfer: TransferId(1),
                cause: FailCause::Reply(LedgerReply::Rejected {
                    message: text("stopped"),
                }),
            },
            V::TransferFailed {
                transfer: 1,
                cause: api::FailCauseRecord::Reply(api::LedgerReplyRecord::Rejected {
                    message: "stopped".to_string(),
                }),
            },
        ),
        (
            EventKind::TransferPending {
                transfer: TransferId(1),
                attempt: 3,
                reply: LedgerReply::Unknown {
                    message: text("timeout"),
                },
            },
            V::TransferPending {
                transfer: 1,
                attempt: 3,
                reply: api::LedgerReplyRecord::Unknown {
                    message: "timeout".to_string(),
                },
            },
        ),
        (
            EventKind::TransferPending {
                transfer: TransferId(1),
                attempt: 4,
                reply: LedgerReply::Executed { block_index: 77 },
            },
            V::TransferPending {
                transfer: 1,
                attempt: 4,
                reply: api::LedgerReplyRecord::Executed {
                    block_index: Nat::from(77u8),
                },
            },
        ),
        (
            EventKind::TransferRetried {
                transfer: TransferId(1),
                reason: RetryReason::TooOld,
                created_at_time: 6,
            },
            V::TransferRetried {
                transfer: 1,
                reason: api::RetryReasonRecord::TooOld,
                created_at_time: 6,
            },
        ),
        (
            EventKind::TransferRetried {
                transfer: TransferId(1),
                reason: RetryReason::CreatedInFuture,
                created_at_time: 7,
            },
            V::TransferRetried {
                transfer: 1,
                reason: api::RetryReasonRecord::CreatedInFuture,
                created_at_time: 7,
            },
        ),
        (
            EventKind::TransferStuck {
                transfer: TransferId(1),
            },
            V::TransferStuck { transfer: 1 },
        ),
        (
            EventKind::TransferResolved {
                transfer: TransferId(1),
                executed: true,
                block_index: Some(9),
                version: version(),
            },
            V::TransferResolved {
                transfer: 1,
                executed: true,
                block_index: Some(Nat::from(9u8)),
                version: wire_version(),
            },
        ),
        (
            EventKind::TransferResolved {
                transfer: TransferId(1),
                executed: false,
                block_index: None,
                version: version(),
            },
            V::TransferResolved {
                transfer: 1,
                executed: false,
                block_index: None,
                version: wire_version(),
            },
        ),
        (
            EventKind::TokenFeeUpdated {
                token: TokenId(2),
                old_fee: 10,
                new_fee: 20,
                by: TokenFeeBy::Dex,
            },
            V::TokenFeeUpdated {
                token: ledger(3),
                old_fee: Nat::from(10u8),
                new_fee: Nat::from(20u8),
                by: api::TokenFeeBy::Dex,
            },
        ),
        (
            EventKind::TokenFeeUpdated {
                token: TokenId(2),
                old_fee: 20,
                new_fee: 20,
                by: TokenFeeBy::Sns,
            },
            V::TokenFeeUpdated {
                token: ledger(3),
                old_fee: Nat::from(20u8),
                new_fee: Nat::from(20u8),
                by: api::TokenFeeBy::Sns,
            },
        ),
        (
            EventKind::ProtocolFeesCollected {
                token: TokenId(0),
                amount: 50,
                to: account(5),
                transfer: TransferId(6),
                fee: 10,
            },
            V::ProtocolFeesCollected {
                token: ledger(1),
                amount: Nat::from(50u8),
                to: wire(5),
                transfer: 6,
                fee: Nat::from(10u8),
            },
        ),
        (
            EventKind::TokenPauseChanged {
                token: TokenId(1),
                paused: true,
                by: TokenPauseBy::Sns,
            },
            V::TokenPauseChanged {
                token: ledger(2),
                paused: true,
                by: api::TokenPauseBy::Sns,
            },
        ),
        (
            EventKind::TokenPauseChanged {
                token: TokenId(1),
                paused: false,
                by: TokenPauseBy::Guardian,
            },
            V::TokenPauseChanged {
                token: ledger(2),
                paused: false,
                by: api::TokenPauseBy::Guardian,
            },
        ),
        (
            EventKind::TokenPauseChanged {
                token: TokenId(1),
                paused: true,
                by: TokenPauseBy::Dex {
                    transfer: TransferId(5),
                },
            },
            V::TokenPauseChanged {
                token: ledger(2),
                paused: true,
                by: api::TokenPauseBy::Dex { transfer: 5 },
            },
        ),
        (
            EventKind::DepositRefunded {
                purpose: Purpose::Swap,
                reason: RefundReason::OperationFailed {
                    error: text("slippage"),
                },
                refunds: vec![to_wallet(0)],
                deposits: vec![DepositReceipt {
                    token: TokenId(1),
                    from: account(3),
                    amount: 1_000,
                    memo: [7; 16],
                    block_index: u128::MAX,
                }],
            },
            V::DepositRefunded {
                purpose: api::TransferPurpose::Swap,
                reason: api::RefundReasonRecord::OperationFailed {
                    error: "slippage".to_string(),
                },
                refunds: vec![wallet_record(ledger(1))],
                deposits: vec![api::DepositReceiptRecord {
                    token: ledger(2),
                    from: account_to_wire(&account(3)),
                    amount: nat_from_u128(1_000),
                    memo: vec![7; 16],
                    block_index: nat_from_u128(u128::MAX),
                }],
            },
        ),
        (
            EventKind::DepositRefunded {
                purpose: Purpose::AddLiquidity,
                reason: RefundReason::OtherDepositFailed {
                    token: TokenId(1),
                    transfer: Some(TransferId(3)),
                },
                refunds: Vec::new(),
                deposits: Vec::new(),
            },
            V::DepositRefunded {
                purpose: api::TransferPurpose::AddLiquidity,
                reason: api::RefundReasonRecord::OtherDepositFailed {
                    token: ledger(2),
                    transfer: Some(3),
                },
                refunds: Vec::new(),
                deposits: Vec::new(),
            },
        ),
        (
            EventKind::DepositRefunded {
                purpose: Purpose::AddLiquidity,
                reason: RefundReason::OtherDepositFailed {
                    token: TokenId(0),
                    transfer: None,
                },
                refunds: vec![to_wallet(1)],
                deposits: Vec::new(),
            },
            V::DepositRefunded {
                purpose: api::TransferPurpose::AddLiquidity,
                reason: api::RefundReasonRecord::OtherDepositFailed {
                    token: ledger(1),
                    transfer: None,
                },
                refunds: vec![wallet_record(ledger(2))],
                deposits: Vec::new(),
            },
        ),
        (
            EventKind::DepositRefunded {
                purpose: Purpose::Swap,
                reason: RefundReason::LateSettle {
                    transfer: TransferId(4),
                    block_index: u128::MAX,
                    duplicate: true,
                },
                refunds: vec![to_dex(1, 3)],
                deposits: Vec::new(),
            },
            V::DepositRefunded {
                purpose: api::TransferPurpose::Swap,
                reason: api::RefundReasonRecord::LateSettle {
                    transfer: 4,
                    block_index: nat_from_u128(u128::MAX),
                    duplicate: true,
                },
                refunds: vec![dex_record(ledger(2), 3)],
                deposits: Vec::new(),
            },
        ),
        (
            EventKind::Deposited {
                token: TokenId(2),
                from: account(3),
                amount: 1_000,
                memo: [9; 16],
                block_index: 812_345,
            },
            V::Deposited {
                token: ledger(3),
                from: wire(3),
                amount: Nat::from(1_000u16),
                memo: vec![9; 16],
                block_index: Nat::from(812_345u32),
            },
        ),
    ]
}

/// Every ledger error a refused reply can carry, with its record.
fn ledger_errors() -> Vec<(LedgerError, api::LedgerErrorRecord)> {
    use api::LedgerErrorRecord as R;
    vec![
        (
            LedgerError::BadFee { expected_fee: 1 },
            R::BadFee {
                expected_fee: Nat::from(1u8),
            },
        ),
        (
            LedgerError::BadBurn { min_burn_amount: 2 },
            R::BadBurn {
                min_burn_amount: Nat::from(2u8),
            },
        ),
        (
            LedgerError::InsufficientFunds { balance: 3 },
            R::InsufficientFunds {
                balance: Nat::from(3u8),
            },
        ),
        (
            LedgerError::InsufficientAllowance { allowance: 4 },
            R::InsufficientAllowance {
                allowance: Nat::from(4u8),
            },
        ),
        (LedgerError::TooOld, R::TooOld),
        (
            LedgerError::CreatedInFuture { ledger_time: 5 },
            R::CreatedInFuture { ledger_time: 5 },
        ),
        (
            LedgerError::Duplicate { duplicate_of: 6 },
            R::Duplicate {
                duplicate_of: Nat::from(6u8),
            },
        ),
        (
            LedgerError::TemporarilyUnavailable,
            R::TemporarilyUnavailable,
        ),
        (
            LedgerError::GenericError {
                error_code: 7,
                message: text("nope"),
            },
            R::GenericError {
                error_code: Nat::from(7u8),
                message: "nope".to_string(),
            },
        ),
    ]
}

#[test]
fn every_event_kind_shows_ledgers_pool_keys_and_nats() {
    let store = named_store();
    let mut numbers = std::collections::BTreeSet::new();
    for (kind, view) in kinds_and_views() {
        numbers.insert(kind.number());
        assert_eq!(event_kind_view(&kind, &store), Some(view), "{kind:?}");
    }
    // Every kind number but the retired 11.
    let expected: std::collections::BTreeSet<u8> = (0..=26).filter(|n| *n != 11).collect();
    assert_eq!(numbers, expected, "every kind number is covered");
}

/// A hop's reply view names its pool's key and the tokens it moved, in its direction, and
/// carries the ticks it crossed and its steps.
#[test]
fn hop_results_name_the_tokens_each_hop_moves() {
    let store = named_store();
    let back = HopRecord {
        zero_for_one: false,
        ..hop()
    };
    let results = hop_results(&[hop(), back], &store).unwrap();
    let expected = |token_in, token_out| api::HopResult {
        pool: wire_pool(),
        token_in,
        token_out,
        amount_in: Nat::from(1u8),
        amount_out: Nat::from(2u8),
        lp_fee: Nat::from(3u8),
        protocol_fee: Nat::from(4u8),
        sqrt_price_x96_after: Nat::from(5u8),
        tick_after: -6,
        liquidity_after: Nat::from(7u8),
        initialized_ticks_crossed: 9,
        steps: 8,
    };
    assert_eq!(
        results,
        vec![
            expected(ledger(1), ledger(2)),
            expected(ledger(2), ledger(1))
        ]
    );
    let missing = HopRecord {
        pool: PoolId(5),
        ..hop()
    };
    assert_eq!(hop_results(&[missing], &store), None);
}

#[test]
fn every_refused_ledger_reply_shows_its_error() {
    let store = named_store();
    for (error, record) in ledger_errors() {
        let kind = EventKind::TransferFailed {
            transfer: TransferId(1),
            cause: FailCause::Reply(LedgerReply::Refused(error)),
        };
        assert_eq!(
            event_kind_view(&kind, &store),
            Some(api::EventKindView::TransferFailed {
                transfer: 1,
                cause: api::FailCauseRecord::Reply(api::LedgerReplyRecord::Refused(record)),
            })
        );
    }
}

#[test]
fn a_kind_naming_a_token_or_pool_without_a_row_has_no_view() {
    let store = named_store();
    let missing = [
        EventKind::DepositStarted {
            transfer: TransferId(1),
            token: TokenId(9),
            from: account(1),
            amount: 1,
            purpose: Purpose::Deposit,
            memo: [0; 16],
            created_at_time: 1,
            reply: LedgerReply::Executed { block_index: 1 },
        },
        EventKind::PoolCreated {
            pool: PoolId(0),
            token0: TokenId(0),
            token1: TokenId(9),
            fee: Fee::new(500).unwrap(),
            tick_spacing: TickSpacing::new(10).unwrap(),
            sqrt_price_x96: U256::ONE,
            tick: 0,
        },
        EventKind::Swapped(Box::new(Swapped {
            hops: vec![HopRecord {
                pool: PoolId(5),
                ..hop()
            }],
            ..swapped(SwapMode::ExactInput, None)
        })),
        EventKind::Swapped(Box::new(swapped(SwapMode::ExactInput, Some(to_dex(9, 1))))),
        EventKind::DepositRefunded {
            purpose: Purpose::Swap,
            reason: RefundReason::LateSettle {
                transfer: TransferId(1),
                block_index: 1,
                duplicate: false,
            },
            refunds: vec![to_dex(0, 1), to_wallet(9)],
            deposits: Vec::new(),
        },
        EventKind::DepositRefunded {
            purpose: Purpose::AddLiquidity,
            reason: RefundReason::OtherDepositFailed {
                token: TokenId(9),
                transfer: None,
            },
            refunds: Vec::new(),
            deposits: Vec::new(),
        },
        EventKind::DepositRefunded {
            purpose: Purpose::Swap,
            reason: RefundReason::OperationFailed {
                error: text("slippage"),
            },
            refunds: Vec::new(),
            deposits: vec![DepositReceipt {
                token: TokenId(9),
                from: account(1),
                amount: 1,
                memo: [0; 16],
                block_index: 1,
            }],
        },
        EventKind::Deposited {
            token: TokenId(9),
            from: account(1),
            amount: 1,
            memo: [0; 16],
            block_index: 1,
        },
    ];
    for kind in missing {
        assert_eq!(event_kind_view(&kind, &store), None, "{kind:?}");
    }
}

#[test]
fn every_purpose_keeps_its_name() {
    let purposes = [
        (Purpose::Deposit, api::TransferPurpose::Deposit),
        (Purpose::Withdraw, api::TransferPurpose::Withdraw),
        (Purpose::Swap, api::TransferPurpose::Swap),
        (Purpose::AddLiquidity, api::TransferPurpose::AddLiquidity),
        (
            Purpose::RemoveLiquidity,
            api::TransferPurpose::RemoveLiquidity,
        ),
        (Purpose::CollectFees, api::TransferPurpose::CollectFees),
        (Purpose::Refund, api::TransferPurpose::Refund),
        (Purpose::ProtocolFees, api::TransferPurpose::ProtocolFees),
    ];
    for (purpose, wire) in purposes {
        assert_eq!(purpose_to_wire(purpose), wire);
    }
}

#[test]
fn every_route_refusal_has_its_public_name() {
    let (a, b) = (ledger(1), ledger(2));
    let cases = [
        (RouteError::EmptyPath, api::SwapFailure::EmptyPath),
        (
            RouteError::TooManyHops { hops: 5 },
            api::SwapFailure::PathTooLong { max: 4, len: 5 },
        ),
        (
            RouteError::TokenNotApproved(a),
            api::SwapFailure::TokenNotApproved { token: a },
        ),
        (
            RouteError::RepeatedToken(b),
            api::SwapFailure::RepeatedToken { token: b },
        ),
        (
            RouteError::FeeTierNotFound { fee: 7 },
            api::SwapFailure::FeeTierNotFound { fee: 7 },
        ),
        (
            RouteError::PoolNotFound {
                token0: a,
                token1: b,
                fee: 3_000,
            },
            api::SwapFailure::PoolNotInitialized {
                pool: api::PoolKey {
                    token0: a,
                    token1: b,
                    fee: 3_000,
                },
            },
        ),
    ];
    for (error, failure) in cases {
        assert_eq!(route_error(error), failure);
    }
}

/// The reply of an internal error: the code alone.
fn internal() -> String {
    INTERNAL_ERROR_CODE.to_string()
}

/// The canister log's line for an internal error about `failure`.
fn internal_line(failure: &impl std::fmt::Debug) -> Vec<String> {
    vec![format!("internal error: {failure:?}")]
}

#[test]
fn every_swap_refusal_gets_its_public_name() {
    use api::SwapFailure as Wire;
    use swapic_dex_core::ops::SwapFailure as Core;
    let store = named_store();
    let cases = [
        (
            Core::DeadlinePassed {
                deadline: 1,
                now: 2,
            },
            Wire::DeadlinePassed {
                deadline: 1,
                now: 2,
            },
        ),
        (
            Core::Paused(PauseSwitch::Swaps),
            Wire::Paused(api::PauseSwitch::Swaps),
        ),
        (
            Core::TokenPaused(TokenId(1)),
            Wire::TokenPaused { token: ledger(2) },
        ),
        (Core::AmountZero, Wire::AmountZero),
        (
            Core::TooLittleReceived {
                amount_out: 1,
                amount_out_minimum: 2,
            },
            Wire::TooLittleReceived {
                amount_out: Nat::from(1u8),
                amount_out_minimum: Nat::from(2u8),
            },
        ),
        (
            Core::TooMuchRequested {
                amount_in: 3,
                amount_in_maximum: 2,
            },
            Wire::TooMuchRequested {
                amount_in: Nat::from(3u8),
                amount_in_maximum: Nat::from(2u8),
            },
        ),
        (
            Core::NotEnoughLiquidity { pool: PoolId(0) },
            Wire::NotEnoughLiquidity { pool: wire_pool() },
        ),
        (
            Core::ZeroOutput { pool: PoolId(0) },
            Wire::ZeroOutput { pool: wire_pool() },
        ),
        (
            Core::TooManySteps { limit: 9 },
            Wire::TooManySteps { limit: 9 },
        ),
        (
            Core::InsufficientDexBalance {
                token: TokenId(2),
                balance: 4,
                required: 5,
            },
            Wire::InsufficientDexBalance {
                token: ledger(3),
                balance: Nat::from(4u8),
                required: Nat::from(5u8),
            },
        ),
        (
            Core::AmountOutBelowFee {
                amount_out: 6,
                fee: 10,
            },
            Wire::AmountOutBelowFee {
                amount_out: Nat::from(6u8),
                fee: Nat::from(10u8),
            },
        ),
        (
            Core::ReserveShortfall { pool: PoolId(0) },
            Wire::NotEnoughLiquidity { pool: wire_pool() },
        ),
        (Core::AmountTooLarge, Wire::AmountTooLarge),
    ];
    for (failure, wire) in cases {
        assert_eq!(swap_failure(failure, &store), wire);
    }
}

#[test]
fn a_swap_refusal_only_a_bug_can_cause_is_an_internal_error() {
    use swapic_dex_core::ops::{SwapFailure as Core, Unexpected};
    let store = named_store();
    let cases = [
        Core::TokenPaused(TokenId(9)),
        Core::NotEnoughLiquidity { pool: PoolId(9) },
        Core::ZeroOutput { pool: PoolId(9) },
        Core::InsufficientDexBalance {
            token: TokenId(9),
            balance: 0,
            required: 1,
        },
        Core::ReserveShortfall { pool: PoolId(9) },
        Core::Unexpected(Box::new(Unexpected::DepositMismatch)),
    ];
    for failure in cases {
        let line = internal_line(&failure);
        let (reply, lines) = error_lines(|| swap_failure(failure, &store));
        assert_eq!(
            reply,
            api::SwapFailure::InternalError {
                message: internal()
            }
        );
        assert_eq!(lines, line);
    }
}

#[test]
fn every_liquidity_refusal_gets_its_public_name() {
    use api::LiquidityFailure as Wire;
    use swapic_dex_core::ops::LiquidityFailure as Core;
    let store = named_store();
    let owner = Account::new(user(4), None);
    let cases = [
        (
            Core::DeadlinePassed {
                deadline: 1,
                now: 2,
            },
            Wire::DeadlinePassed {
                deadline: 1,
                now: 2,
            },
        ),
        (
            Core::Paused(PauseSwitch::AddLiquidity),
            Wire::Paused(api::PauseSwitch::AddLiquidity),
        ),
        (
            Core::TokenPaused(TokenId(0)),
            Wire::TokenPaused { token: ledger(1) },
        ),
        (Core::AmountZero, Wire::AmountZero),
        (
            Core::PoolNotInitialized(PoolId(0)),
            Wire::PoolNotInitialized { pool: wire_pool() },
        ),
        (
            Core::TicksMisordered {
                tick_lower: 60,
                tick_upper: 0,
            },
            Wire::TicksMisordered {
                tick_lower: 60,
                tick_upper: 0,
            },
        ),
        (
            Core::TickLowerOutOfBounds { tick_lower: -1 },
            Wire::TickLowerOutOfBounds { tick_lower: -1 },
        ),
        (
            Core::TickUpperOutOfBounds { tick_upper: 1 },
            Wire::TickUpperOutOfBounds { tick_upper: 1 },
        ),
        (
            Core::TickMisaligned {
                tick: 7,
                tick_spacing: 60,
            },
            Wire::TickMisaligned {
                tick: 7,
                tick_spacing: 60,
            },
        ),
        (Core::ZeroLiquidity, Wire::ZeroLiquidity),
        (
            Core::PriceSlippageCheck {
                amount0: 1,
                amount1: 2,
                amount0_min: 3,
                amount1_min: 4,
            },
            Wire::PriceSlippageCheck {
                amount0: Nat::from(1u8),
                amount1: Nat::from(2u8),
                amount0_min: Nat::from(3u8),
                amount1_min: Nat::from(4u8),
            },
        ),
        (
            Core::TickLiquidityOverflow { tick: 120 },
            Wire::TickLiquidityOverflow { tick: 120 },
        ),
        (
            Core::InsufficientDexBalance {
                token: TokenId(1),
                balance: 4,
                required: 5,
            },
            Wire::InsufficientDexBalance {
                token: ledger(2),
                balance: Nat::from(4u8),
                required: Nat::from(5u8),
            },
        ),
        (
            Core::PositionNotFound(PositionId(3)),
            Wire::PositionNotFound { position_id: 3 },
        ),
        (
            Core::NotOwner {
                position: PositionId(3),
                owner,
            },
            Wire::NotOwner {
                position_id: 3,
                owner: account_to_wire(&owner),
            },
        ),
        (
            Core::LiquidityAboveOwned { owned: 7 },
            Wire::LiquidityAboveOwned {
                liquidity: Nat::from(8u8),
                owned: Nat::from(7u8),
            },
        ),
        (
            Core::ReserveShortfall(PoolId(0)),
            Wire::NotEnoughLiquidity { pool: wire_pool() },
        ),
        (Core::AmountTooLarge, Wire::AmountTooLarge),
    ];
    for (failure, wire) in cases {
        assert_eq!(liquidity_failure(failure, &store, Some(8)), wire);
    }
}

#[test]
fn a_liquidity_refusal_only_a_bug_can_cause_is_an_internal_error() {
    use swapic_dex_core::ops::{LiquidityFailure as Core, Unexpected};
    let store = named_store();
    let cases = [
        (Core::TokenPaused(TokenId(9)), None),
        (Core::PoolNotInitialized(PoolId(9)), None),
        (
            Core::InsufficientDexBalance {
                token: TokenId(9),
                balance: 0,
                required: 1,
            },
            None,
        ),
        (Core::ReserveShortfall(PoolId(9)), None),
        // Only a removal names the liquidity it asked for.
        (Core::LiquidityAboveOwned { owned: 7 }, None),
        (
            Core::Unexpected(Box::new(Unexpected::TokenMissing(TokenId(9)))),
            Some(1),
        ),
    ];
    for (failure, liquidity) in cases {
        let line = internal_line(&failure);
        let (reply, lines) = error_lines(|| liquidity_failure(failure, &store, liquidity));
        assert_eq!(
            reply,
            api::LiquidityFailure::InternalError {
                message: internal()
            }
        );
        assert_eq!(lines, line);
    }
}

#[test]
fn every_create_pool_refusal_gets_its_public_name() {
    use api::create_pool::CreatePoolError as Wire;
    use swapic_dex_core::ops::{CreatePoolFailure as Core, Unexpected};
    let store = named_store();
    let cases = [
        (
            Core::Paused(PauseSwitch::AddLiquidity),
            Wire::Paused(api::PauseSwitch::AddLiquidity),
        ),
        (
            Core::TokensOutOfOrderOrEqual {
                token0: ledger(2),
                token1: ledger(1),
            },
            Wire::TokensOutOfOrderOrEqual {
                token0: ledger(2),
                token1: ledger(1),
            },
        ),
        (
            Core::TokenNotApproved(ledger(7)),
            Wire::TokenNotApproved { token: ledger(7) },
        ),
        (
            Core::TokenPaused(TokenId(2)),
            Wire::TokenPaused { token: ledger(3) },
        ),
        (Core::FeeTierNotFound(42), Wire::FeeTierNotFound { fee: 42 }),
        (
            Core::PoolAlreadyInitialized { pool_id: PoolId(0) },
            Wire::PoolAlreadyInitialized { pool_id: 0 },
        ),
        (
            Core::InvalidSqrtPrice {
                sqrt_price_x96: U256::from(5u8),
            },
            Wire::InvalidSqrtPrice {
                sqrt_price_x96: Nat::from(5u8),
            },
        ),
    ];
    for (failure, wire) in cases {
        assert_eq!(create_pool_failure(failure, &store), wire);
    }
    for failure in [
        Core::TokenPaused(TokenId(9)),
        Core::Unexpected(Box::new(Unexpected::DepositMismatch)),
    ] {
        let line = internal_line(&failure);
        let (reply, lines) = error_lines(|| create_pool_failure(failure, &store));
        assert_eq!(
            reply,
            Wire::InternalError {
                message: internal()
            }
        );
        assert_eq!(lines, line);
    }
}

#[test]
fn a_key_that_names_no_pool_is_never_sorted_for_the_caller() {
    use swapic_dex_core::ops::PoolKeyFailure;
    let key = api::PoolKey {
        token0: ledger(2),
        token1: ledger(1),
        fee: 3_000,
    };
    assert_eq!(
        pool_key_failure(PoolKeyFailure::TokenNotApproved(ledger(7)), key),
        api::LiquidityFailure::TokenNotApproved { token: ledger(7) }
    );
    let unsorted = PoolKeyFailure::TokensOutOfOrderOrEqual {
        token0: ledger(2),
        token1: ledger(1),
    };
    for failure in [unsorted, PoolKeyFailure::PoolNotInitialized] {
        assert_eq!(
            pool_key_failure(failure, key),
            api::LiquidityFailure::PoolNotInitialized { pool: key }
        );
    }
}

/// An internal error replies one short code whatever went wrong, so a reply never shows
/// internal values; what went wrong goes to the canister log only, on a line that starts with
/// the code.
#[test]
fn fix_internal_error_replies_carry_a_stable_code() {
    assert_eq!(INTERNAL_ERROR_CODE, "internal error");
    let row = ("no row", PoolId(3));
    let unexpected = swapic_dex_core::ops::Unexpected::TokenMissing(TokenId(9));
    let (replies, lines) = error_lines(|| {
        let replies: [api::CommonError; 3] = [
            internal_error(&row),
            internal_error(&unexpected),
            internal_error(&"a principal: aaaaa-aa"),
        ];
        replies
    });
    for reply in replies {
        assert_eq!(
            reply,
            api::CommonError::InternalError {
                message: "internal error".to_string(),
            }
        );
    }
    assert_eq!(
        lines,
        [
            "internal error: (\"no row\", PoolId(3))",
            "internal error: TokenMissing(TokenId(9))",
            "internal error: \"a principal: aaaaa-aa\"",
        ]
    );
}
