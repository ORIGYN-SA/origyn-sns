use alloy_primitives::U256;
use candid::Principal;
use minicbor::{Decode, Encode};
use proptest::prelude::*;

use super::*;

fn round_trip<T>(value: &T) -> T
where
    T: Encode<()> + for<'b> Decode<'b, ()>,
{
    minicbor::decode(&minicbor::to_vec(value).unwrap()).unwrap()
}

fn principal(len: usize, byte: u8) -> Principal {
    Principal::from_slice(&vec![byte; len])
}

fn fee(pips: u32) -> Fee {
    Fee::new(pips).unwrap()
}

fn spacing(value: i32) -> TickSpacing {
    TickSpacing::new(value).unwrap()
}

#[test]
fn ids_count_up_and_stop_at_the_largest() {
    assert_eq!(TokenId(0).next(), Some(TokenId(1)));
    assert_eq!(TokenId(u32::MAX - 1).next(), Some(TokenId(u32::MAX)));
    assert_eq!(TokenId(u32::MAX).next(), None);
    assert_eq!(PoolId(0).next(), Some(PoolId(1)));
    assert_eq!(PoolId(u32::MAX).next(), None);
    assert_eq!(PositionId(0).next(), Some(PositionId(1)));
    assert_eq!(PositionId(u64::MAX).next(), None);
    assert_eq!(TransferId(0).next(), Some(TransferId(1)));
    assert_eq!(TransferId(u64::MAX).next(), None);
}

#[test]
fn ids_encode_as_plain_integers() {
    assert_eq!(minicbor::to_vec(TokenId(5)).unwrap(), vec![0x05]);
    assert_eq!(minicbor::to_vec(EventId(24)).unwrap(), vec![0x18, 24]);
    for v in [0, 1, u32::MAX - 1, u32::MAX] {
        assert_eq!(round_trip(&TokenId(v)), TokenId(v));
        assert_eq!(round_trip(&PoolId(v)), PoolId(v));
    }
    for v in [0, 1, u64::MAX - 1, u64::MAX] {
        assert_eq!(round_trip(&PositionId(v)), PositionId(v));
        assert_eq!(round_trip(&TransferId(v)), TransferId(v));
        assert_eq!(round_trip(&EventId(v)), EventId(v));
    }
    assert!(
        minicbor::decode::<TokenId>(&minicbor::to_vec(u64::from(u32::MAX) + 1).unwrap()).is_err()
    );
}

#[test]
fn a_missing_subaccount_is_the_zero_subaccount() {
    let owner = principal(10, 1);
    assert_eq!(
        Account::new(owner, None),
        Account::new(owner, Some([0; 32]))
    );
    assert_eq!(Account::new(owner, None).subaccount, DEFAULT_SUBACCOUNT);
    assert_eq!(
        Account::from_wire(owner, None).unwrap(),
        Account::new(owner, None)
    );
    assert_eq!(
        Account::from_wire(owner, Some(&[0; 32])).unwrap(),
        Account::new(owner, None)
    );
    assert_eq!(Account::new(owner, None).wire_subaccount(), None);
    assert_eq!(
        Account::new(owner, Some([2; 32])).wire_subaccount(),
        Some([2; 32])
    );
}

#[test]
fn account_with_31_byte_subaccount_is_refused() {
    let owner = principal(10, 1);
    assert_eq!(
        Account::from_wire(owner, Some(&[1; 31])),
        Err(AccountError::InvalidSubaccount { len: 31 })
    );
    assert_eq!(
        Account::from_wire(owner, Some(&[1; 33])),
        Err(AccountError::InvalidSubaccount { len: 33 })
    );
    assert_eq!(
        Account::from_wire(owner, Some(&[])),
        Err(AccountError::InvalidSubaccount { len: 0 })
    );
    assert_eq!(
        Account::from_wire(owner, Some(&[1; 32]))
            .unwrap()
            .subaccount,
        [1; 32]
    );
}

#[test]
fn account_cbor_refuses_a_31_byte_subaccount_and_a_30_byte_owner() {
    let mut e = minicbor::Encoder::new(Vec::new());
    e.array(2)
        .unwrap()
        .bytes(&[1; 10])
        .unwrap()
        .bytes(&[1; 31])
        .unwrap();
    assert!(minicbor::decode::<Account>(&e.into_writer()).is_err());
    let mut e = minicbor::Encoder::new(Vec::new());
    e.array(2)
        .unwrap()
        .bytes(&[1; 30])
        .unwrap()
        .bytes(&[])
        .unwrap();
    assert!(minicbor::decode::<Account>(&e.into_writer()).is_err());
}

#[test]
fn accounts_round_trip_at_the_edges() {
    for owner in [principal(0, 0), Principal::anonymous(), principal(29, 0xFF)] {
        for subaccount in [None, Some([1; 32]), Some([0xFF; 32])] {
            let account = Account::new(owner, subaccount);
            assert_eq!(round_trip(&account), account);
        }
    }
    // The default subaccount costs one byte.
    let account = Account::new(principal(0, 0), None);
    assert_eq!(minicbor::to_vec(account).unwrap(), vec![0x82, 0x40, 0x40]);
}

#[test]
fn fee_must_be_below_one_million_pips() {
    assert_eq!(Fee::new(0).unwrap().pips(), 0);
    assert_eq!(Fee::new(1).unwrap().pips(), 1);
    assert_eq!(Fee::new(999_999).unwrap().pips(), 999_999);
    assert_eq!(Fee::new(1_000_000), Err(FeeError { pips: 1_000_000 }));
    assert_eq!(Fee::new(u32::MAX), Err(FeeError { pips: u32::MAX }));
    for pips in [0, 1, 999_998, 999_999] {
        assert_eq!(round_trip(&fee(pips)), fee(pips));
    }
    assert!(minicbor::decode::<Fee>(&minicbor::to_vec(1_000_000u32).unwrap()).is_err());
    assert!(minicbor::decode::<Fee>(&minicbor::to_vec(-1i32).unwrap()).is_err());
}

#[test]
fn tick_spacing_must_be_1_to_16383() {
    for value in [1, 2, 16_382, 16_383] {
        assert_eq!(TickSpacing::new(value).unwrap().get(), value);
        assert_eq!(round_trip(&spacing(value)), spacing(value));
    }
    for value in [i32::MIN, -1, 0, 16_384, i32::MAX] {
        assert_eq!(
            TickSpacing::new(value),
            Err(TickSpacingError { spacing: value })
        );
        assert!(minicbor::decode::<TickSpacing>(&minicbor::to_vec(value).unwrap()).is_err());
    }
    assert!(minicbor::decode::<TickSpacing>(&minicbor::to_vec(u64::MAX).unwrap()).is_err());
}

#[test]
fn hardening_33_unsorted_pool_key_refused() {
    // The old conversion took the tokens in the order given, so reversed tokens silently
    // missed the pool. Here the wrong order is a clear error, and `sorted` finds the one key
    // for either order.
    let low = (TokenId(9), principal(10, 1));
    let high = (TokenId(3), principal(10, 2));
    let key = PoolKey::new(low, high, fee(3_000)).unwrap();
    assert_eq!(
        (key.token0, key.token1, key.fee),
        (TokenId(9), TokenId(3), fee(3_000))
    );
    assert_eq!(
        PoolKey::new(high, low, fee(3_000)),
        Err(PoolKeyError::NotSorted)
    );
    assert_eq!(PoolKey::sorted(high, low, fee(3_000)), Ok(key));
    assert_eq!(PoolKey::sorted(low, high, fee(3_000)), Ok(key));
    assert_eq!(
        PoolKey::new(low, low, fee(3_000)),
        Err(PoolKeyError::SameToken)
    );
    // One token id cannot have two ledgers, and one ledger cannot have two ids.
    assert_eq!(
        PoolKey::new(
            (TokenId(1), principal(10, 1)),
            (TokenId(1), principal(10, 2)),
            fee(1)
        ),
        Err(PoolKeyError::SameToken)
    );
    assert_eq!(
        PoolKey::new(
            (TokenId(1), principal(10, 1)),
            (TokenId(2), principal(10, 1)),
            fee(1)
        ),
        Err(PoolKeyError::SameToken)
    );
}

#[test]
fn pool_key_order_uses_principal_order_not_id_order() {
    // A shorter principal sorts first, whatever its bytes.
    let short = (TokenId(0), principal(1, 0xFF));
    let long = (TokenId(1), principal(29, 0));
    assert_eq!(
        PoolKey::new(short, long, fee(1)).unwrap().token0,
        TokenId(0)
    );
    assert_eq!(
        PoolKey::sorted(long, short, fee(1)).unwrap().token0,
        TokenId(0)
    );
    assert_eq!(
        PoolKey::sorted(short, long, fee(1)),
        PoolKey::sorted(long, short, fee(1))
    );
    assert_eq!(
        PoolKey::sorted(short, short, fee(1)),
        Err(PoolKeyError::SameToken)
    );
}

#[test]
fn pause_switches_are_independent() {
    let switches = [
        PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits,
        PauseSwitch::Withdrawals,
    ];
    for switch in switches {
        let mut state = PauseState::default();
        state.set(switch, true);
        for other in switches {
            assert_eq!(
                state.is_paused(other),
                other == switch,
                "{switch:?} {other:?}"
            );
        }
        state.set(switch, false);
        assert_eq!(state, PauseState::default());
    }
    let all = PauseState {
        swaps: true,
        add_liquidity: true,
        remove_liquidity: true,
        deposits: true,
        withdrawals: true,
    };
    assert!(switches.iter().all(|switch| all.is_paused(*switch)));
    assert_eq!(round_trip(&all), all);
}

fn sample_config() -> Config {
    Config {
        layout_version: 1,
        version: BuildVersion {
            major: 1,
            minor: 2,
            patch: 3,
        },
        commit_hash: "abc".to_owned(),
        test_mode: true,
        sns_governance: principal(10, 3),
        guardians: vec![principal(29, 1), Principal::anonymous()],
        paused: PauseState {
            deposits: true,
            ..PauseState::default()
        },
        protocol_fee_divisor: 4,
        fee_tiers: vec![
            FeeTier {
                fee: fee(500),
                tick_spacing: spacing(10),
            },
            FeeTier {
                fee: fee(3_000),
                tick_spacing: spacing(60),
            },
        ],
        limits: Limits {
            max_swap_steps: 1,
            max_quote_routes: 2,
            max_quote_steps: 3,
            max_page_size: 4,
            max_events_per_page: 5,
            max_in_flight_per_caller: 6,
            max_in_flight_total: 7,
            max_open_transfers_per_token: 8,
            ledger_call_timeout_seconds: 9,
            settle_interval_seconds: 10,
            settle_batch: u32::MAX,
        },
    }
}

#[test]
fn config_round_trips_and_finds_its_tiers() {
    let config = sample_config();
    assert_eq!(round_trip(&config), config);
    assert_eq!(config.fee_tier(3_000).unwrap().tick_spacing, spacing(60));
    assert_eq!(config.fee_tier(500).unwrap().fee, fee(500));
    assert_eq!(config.fee_tier(100), None);
}

#[test]
fn default_config_is_empty_and_running() {
    let config = Config::default();
    assert_eq!(config.layout_version, 0);
    assert_eq!(config.sns_governance, Principal::management_canister());
    assert!(config.guardians.is_empty() && config.fee_tiers.is_empty());
    assert_eq!(config.paused, PauseState::default());
    assert_eq!(config.limits, Limits::default());
    assert_eq!(round_trip(&config), config);
}

#[test]
fn config_from_a_later_version_with_an_extra_field_still_decodes() {
    // A later layout appends field 10; this version skips it.
    let mut bytes = minicbor::to_vec(sample_config()).unwrap();
    assert_eq!(bytes[0], 0x8a);
    bytes[0] = 0x8b;
    bytes.push(0x07);
    assert_eq!(minicbor::decode::<Config>(&bytes).unwrap(), sample_config());
}

#[test]
fn config_with_a_missing_field_is_refused() {
    let mut bytes = minicbor::to_vec(sample_config()).unwrap();
    // Nine fields instead of ten: drop the limits array at the end.
    let limits = minicbor::to_vec(sample_config().limits).unwrap();
    bytes.truncate(bytes.len() - limits.len());
    bytes[0] = 0x89;
    assert!(minicbor::decode::<Config>(&bytes).is_err());
}

fn sample_token() -> TokenInfo {
    TokenInfo {
        ledger: principal(10, 4),
        symbol: "ckBTC".to_owned(),
        decimals: 8,
        fee: 10,
        minting_account: Some(Account::new(principal(10, 5), None)),
        approved_event: EventId(3),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: Some([9; 32]),
        ledger_controllers: vec![principal(10, 6)],
        paused_by: None,
    }
}

#[test]
fn token_info_round_trips() {
    let token = sample_token();
    assert_eq!(round_trip(&token), token);
    let bare = TokenInfo {
        fee: u128::MAX,
        minting_account: None,
        ledger_kind: LedgerKind::Other,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        ..token.clone()
    };
    assert_eq!(round_trip(&bare), bare);
    for by in [
        TokenPauseBy::Sns,
        TokenPauseBy::Guardian,
        TokenPauseBy::Dex {
            transfer: TransferId(u64::MAX),
        },
    ] {
        let paused = token.clone().with_pause(Some(by));
        assert!(paused.paused);
        assert_eq!(paused.paused_by, Some(by));
        assert_eq!(round_trip(&paused), paused);
        assert_eq!(paused.with_pause(None), token);
    }
}

/// A running token stores no `paused_by`: its bytes are those of a row written before the
/// field existed (ten fields), and such a row decodes as running with no one named. A paused
/// token stores eleven.
#[test]
fn a_token_row_without_who_paused_decodes() {
    let token = sample_token();
    let bytes = minicbor::to_vec(&token).unwrap();
    assert_eq!(bytes[0], 0x8a);
    assert_eq!(minicbor::decode::<TokenInfo>(&bytes).unwrap(), token);
    let paused = token.with_pause(Some(TokenPauseBy::Sns));
    assert_eq!(minicbor::to_vec(&paused).unwrap()[0], 0x8b);
}

fn pool_state(sqrt_price: U256, tick: i32, liquidity: u128, reserves: u128) -> PoolState {
    PoolState {
        token0: TokenId(1),
        token1: TokenId(2),
        fee: fee(3_000),
        tick_spacing: spacing(60),
        sqrt_price_x96: sqrt_price,
        tick,
        liquidity,
        fee_growth_global0_x128: U256::MAX,
        fee_growth_global1_x128: sqrt_price,
        reserve0: reserves,
        reserve1: reserves,
        created_event: EventId(u64::MAX),
    }
}

#[test]
fn pool_state_knows_its_key() {
    let pool = pool_state(U256::ONE, 0, 0, 0);
    assert_eq!(
        pool.key(),
        PoolKey {
            token0: TokenId(1),
            token1: TokenId(2),
            fee: fee(3_000),
        }
    );
}

#[test]
fn rows_round_trip_at_the_edges() {
    let prices = [U256::ZERO, U256::ONE, U256::MAX - U256::ONE, U256::MAX];
    let ticks = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
    let amounts = [0, 1, u128::MAX - 1, u128::MAX];
    for (i, tick) in ticks.into_iter().enumerate() {
        let price = prices[i % prices.len()];
        let amount = amounts[i % amounts.len()];
        let pool = pool_state(price, tick, amount, amount);
        assert_eq!(round_trip(&pool), pool);
        let position = PositionState {
            owner: Account::new(principal(29, 0xFF), Some([0xFF; 32])),
            pool: PoolId(u32::MAX),
            tick_lower: tick,
            tick_upper: ticks[ticks.len() - 1 - i],
            liquidity: amount,
            fee_growth_inside0_last_x128: price,
            fee_growth_inside1_last_x128: U256::MAX,
            tokens_owed0: amount,
            tokens_owed1: u128::MAX,
        };
        assert_eq!(round_trip(&position), position);
    }
    let nets = [i128::MIN, i128::MIN + 1, -1, 0, 1, i128::MAX - 1, i128::MAX];
    for net in nets {
        let tick = TickInfo {
            liquidity_gross: net.unsigned_abs(),
            liquidity_net: net,
            fee_growth_outside0_x128: U256::MAX,
            fee_growth_outside1_x128: U256::ZERO,
        };
        assert_eq!(round_trip(&tick), tick);
    }
    let counters = IdCounters {
        next_token_id: TokenId(u32::MAX),
        next_pool_id: PoolId(0),
        next_position_id: PositionId(u64::MAX),
        next_transfer_id: TransferId(1),
    };
    assert_eq!(round_trip(&counters), counters);
    assert_eq!(round_trip(&IdCounters::default()), IdCounters::default());
}

#[test]
fn pool_state_with_a_bad_fee_or_spacing_is_refused() {
    let pool = pool_state(U256::ONE, 0, 0, 0);
    let bytes = minicbor::to_vec(pool).unwrap();
    // Field 2 is the fee: 3,000 is 19 0b b8. Make it 1,000,000 (1a 00 0f 42 40).
    let at = bytes
        .windows(3)
        .position(|w| w == [0x19, 0x0b, 0xb8])
        .unwrap();
    let mut bad = bytes[..at].to_vec();
    bad.extend_from_slice(&[0x1a, 0x00, 0x0f, 0x42, 0x40]);
    bad.extend_from_slice(&bytes[at + 3..]);
    assert!(minicbor::decode::<PoolState>(&bad).is_err());
}

#[test]
fn damaged_rows_are_refused() {
    use crate::store::testing::refuses_damaged_copies;
    let config = sample_config();
    refuses_damaged_copies(&config);
    refuses_damaged_copies(&config.version);
    refuses_damaged_copies(&config.fee_tiers[0]);
    refuses_damaged_copies(&config.limits);
    refuses_damaged_copies(&config.paused);
    refuses_damaged_copies(&sample_token());
    refuses_damaged_copies(&LedgerKind::Dfinity);
    refuses_damaged_copies(&LedgerKind::Other);
    refuses_damaged_copies(&pool_state(U256::MAX, -887_272, u128::MAX, 1));
    refuses_damaged_copies(&TickInfo {
        liquidity_gross: 1,
        liquidity_net: -1,
        fee_growth_outside0_x128: U256::MAX,
        fee_growth_outside1_x128: U256::ONE,
    });
    let owner = Account::new(principal(29, 0xFF), Some([0xFF; 32]));
    refuses_damaged_copies(&owner);
    refuses_damaged_copies(&Account::new(principal(0, 0), None));
    refuses_damaged_copies(&PositionState {
        owner,
        pool: PoolId(1),
        tick_lower: -60,
        tick_upper: 60,
        liquidity: 5,
        fee_growth_inside0_last_x128: U256::ONE,
        fee_growth_inside1_last_x128: U256::MAX,
        tokens_owed0: 1,
        tokens_owed1: 2,
    });
    refuses_damaged_copies(&IdCounters {
        next_token_id: TokenId(1),
        next_pool_id: PoolId(2),
        next_position_id: PositionId(3),
        next_transfer_id: TransferId(u64::MAX),
    });
}

fn any_principal() -> impl Strategy<Value = Principal> {
    prop::collection::vec(any::<u8>(), 0..=29).prop_map(|bytes| Principal::from_slice(&bytes))
}

fn any_u256() -> impl Strategy<Value = U256> {
    any::<[u8; 32]>().prop_map(U256::from_be_bytes)
}

fn any_account() -> impl Strategy<Value = Account> {
    (any_principal(), any::<Option<[u8; 32]>>()).prop_map(|(owner, sub)| Account::new(owner, sub))
}

proptest! {
    #[test]
    fn any_position_round_trips(
        owner in any_account(),
        pool in any::<u32>(),
        lower in any::<i32>(),
        upper in any::<i32>(),
        liquidity in any::<u128>(),
        inside0 in any_u256(),
        inside1 in any_u256(),
        owed in any::<(u128, u128)>(),
    ) {
        let position = PositionState {
            owner,
            pool: PoolId(pool),
            tick_lower: lower,
            tick_upper: upper,
            liquidity,
            fee_growth_inside0_last_x128: inside0,
            fee_growth_inside1_last_x128: inside1,
            tokens_owed0: owed.0,
            tokens_owed1: owed.1,
        };
        prop_assert_eq!(round_trip(&position), position);
    }

    #[test]
    fn any_tick_round_trips(liquidity_gross in any::<u128>(), liquidity_net in any::<i128>(), a in any_u256(), b in any_u256()) {
        let tick = TickInfo {
            liquidity_gross,
            liquidity_net,
            fee_growth_outside0_x128: a,
            fee_growth_outside1_x128: b,
        };
        prop_assert_eq!(round_trip(&tick), tick);
    }

    #[test]
    fn principal_order_is_length_then_bytes(a in any_principal(), b in any_principal()) {
        let expected = (a.as_slice().len(), a.as_slice()).cmp(&(b.as_slice().len(), b.as_slice()));
        prop_assert_eq!(a.cmp(&b), expected);
    }

    #[test]
    fn row_decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..96)) {
        let _ = minicbor::decode::<Account>(&bytes);
        let _ = minicbor::decode::<Config>(&bytes);
        let _ = minicbor::decode::<TokenInfo>(&bytes);
        let _ = minicbor::decode::<PoolState>(&bytes);
        let _ = minicbor::decode::<TickInfo>(&bytes);
        let _ = minicbor::decode::<PositionState>(&bytes);
        let _ = minicbor::decode::<IdCounters>(&bytes);
    }
}
