use candid::types::{Serializer, Type, TypeInner};
use candid::utils::{decode_args_with_config_debug, encode_args};
use candid::{encode_one, CandidType, DecoderConfig, Nat, Principal};
use icrc_ledger_types::icrc21::requests::{
    ConsentMessageMetadata, ConsentMessageRequest, ConsentMessageSpec, DisplayMessageType,
};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
use swapic_dex_api_canister::create_pool::CreatePoolArgs;
use swapic_dex_api_canister::deposit::DepositArgs;
use swapic_dex_api_canister::get_balances::{BalanceCursor, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::withdraw::WithdrawArgs;
use swapic_dex_api_canister::{
    GetEventsArgs, LedgerKind, LimitsUpdate, PauseSwitch, PauseTarget, PoolKey, QuoteArgs,
    SafetyAction, SettingsAction, TreasuryAction,
};
use swapic_dex_core::math::tick_math::{MAX_TICK, MIN_TICK};
use types::HttpRequest;

use super::*;
use crate::flows::checks::MAX_SWAP_AMOUNT;
use crate::governance::MAX_ACTIONS;
use crate::state::config::{MAX_FEE_TIERS, MAX_GUARDIANS};

const CLASSES: [ArgClass; 7] = [
    ArgClass::User,
    ArgClass::GuardianPause,
    ArgClass::Query,
    ArgClass::QuoteMany,
    ArgClass::Governance,
    ArgClass::Consent,
    ArgClass::Http,
];

/// The longest method name of the interface.
const LONGEST_METHOD: &str = "icrc21_canister_call_consent_message";

/// The most targets a valid guardian request names: every switch and a hundred tokens.
const GUARDIAN_TOKENS: usize = 100;

/// A ledger: a canister id, always 10 bytes.
fn ledger_id(byte: u8) -> Principal {
    Principal::from_slice(&[byte, 0, 0, 0, 0, 0, 0xD0, 0, 1, 1])
}

/// A person: the longest principal, 29 bytes.
fn person(byte: u8) -> Principal {
    Principal::from_slice(&[byte; 29])
}

fn subaccount() -> Option<Vec<u8>> {
    Some(vec![0xFF; 32])
}

fn full_account() -> api::Account {
    api::Account {
        owner: person(9),
        subaccount: subaccount(),
    }
}

fn max_nat() -> Nat {
    Nat::from(u128::MAX)
}

fn max_swap_amount() -> Nat {
    Nat::from(MAX_SWAP_AMOUNT)
}

fn pool_key() -> PoolKey {
    PoolKey {
        token0: ledger_id(1),
        token1: ledger_id(2),
        fee: u32::MAX,
    }
}

fn longest_path() -> Vec<api::PathKey> {
    (2..=5)
        .map(|byte| api::PathKey {
            intermediary_token: ledger_id(byte),
            fee: u32::MAX,
        })
        .collect()
}

fn max_amounts() -> api::LiquidityAmounts {
    api::LiquidityAmounts {
        amount0_desired: max_nat(),
        amount1_desired: max_nat(),
        amount0_min: max_nat(),
        amount1_min: max_nat(),
    }
}

fn wallet() -> api::Source {
    api::Source::Wallet {
        subaccount: subaccount(),
    }
}

fn to_wallet() -> api::Destination {
    api::Destination::Wallet {
        account: Some(full_account()),
    }
}

fn longest_quote() -> QuoteArgs {
    QuoteArgs::ExactInput {
        token_in: ledger_id(1),
        path: longest_path(),
        amount_in: max_swap_amount(),
    }
}

/// An `http_request` argument with the same candid type as `types::HttpRequest`.
#[derive(CandidType, Clone)]
struct BrowserRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A large browser request: a 1 KiB url and 24 headers of 256 bytes each.
fn large_browser_request() -> BrowserRequest {
    BrowserRequest {
        method: "OPTIONS".to_string(),
        url: format!("/{}", "a".repeat(1_023)),
        headers: (0..24).map(|_| ("n".repeat(32), "v".repeat(224))).collect(),
        body: Vec::new(),
    }
}

/// Encodes a sample's argument with a second argument after it, made from the input.
type Then<T> = Box<dyn Fn(T) -> Vec<u8>>;

/// A valid argument as bytes, with its method, what decoding it costs, the same argument
/// with a second one after it, and the guard's decode of its endpoint.
struct Sample {
    method: &'static str,
    bytes: Vec<u8>,
    cost: usize,
    then_nat: Then<Nat>,
    then_nested: Then<usize>,
    then_null_vec: Then<usize>,
    decode: fn(&[u8]) -> Result<(), ArgRefusal>,
}

fn cost<A: Argument>(bytes: &[u8]) -> usize {
    let mut unlimited = DecoderConfig::new();
    unlimited
        .set_decoding_quota(usize::MAX)
        .set_skipping_quota(usize::MAX);
    let (_, used) = decode_args_with_config_debug::<A::Decoded>(bytes, &unlimited).unwrap();
    used.decoding_quota.unwrap()
}

fn checked<A: Argument>(bytes: &[u8]) -> Result<(), ArgRefusal> {
    decode::<A>(bytes).map(drop)
}

/// The sample of `argument`, which `A`'s endpoint decodes. `M` is its candid type, `A` itself
/// unless the endpoint's type cannot be built here.
fn sample_as<A: Argument, M: CandidType + Clone + 'static>(
    method: &'static str,
    argument: &M,
) -> Sample {
    let bytes = encode_one(argument).unwrap();
    let cost = cost::<A>(&bytes);
    let first = argument.clone();
    let second = argument.clone();
    let third = argument.clone();
    Sample {
        method,
        bytes,
        cost,
        then_nat: Box::new(move |nat| encode_args((&first, nat)).unwrap()),
        then_nested: Box::new(move |depth| encode_args((&second, Nested(depth))).unwrap()),
        then_null_vec: Box::new(move |length| encode_args((&third, NullVec(length))).unwrap()),
        decode: checked::<A>,
    }
}

fn sample<A: Argument + CandidType + Clone + 'static>(
    method: &'static str,
    argument: &A,
) -> Sample {
    sample_as::<A, A>(method, argument)
}

/// The argument of an endpoint that takes none.
fn no_argument(method: &'static str) -> Sample {
    let bytes = encode_args(()).unwrap();
    let cost = cost::<()>(&bytes);
    Sample {
        method,
        bytes,
        cost,
        then_nat: Box::new(|nat| encode_args((nat,)).unwrap()),
        then_nested: Box::new(|depth| encode_args((Nested(depth),)).unwrap()),
        then_null_vec: Box::new(|length| encode_args((NullVec(length),)).unwrap()),
        decode: checked::<()>,
    }
}

/// A value nested `.0` options deep, of the recursive type `μx. opt x`: deep on the wire,
/// with a type table of one entry.
struct Nested(usize);

impl CandidType for Nested {
    fn _ty() -> Type {
        TypeInner::Opt(Nested::ty()).into()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        match self.0.checked_sub(1) {
            None => serializer.serialize_option::<Nested>(None),
            Some(depth) => serializer.serialize_option(Some(&Nested(depth))),
        }
    }
}

/// A `vec null` of `.0` elements. A null takes no bytes, so on the wire the vector is its
/// length alone: a billion elements fit in five bytes.
struct NullVec(usize);

impl CandidType for NullVec {
    fn _ty() -> Type {
        TypeInner::Vec(TypeInner::Null.into()).into()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        serializer.serialize_vec(self.0).map(drop)
    }
}

/// A nat of exactly `len` LEB128 bytes: 2 to the power 7 * (len - 1).
fn nat_of_len(len: usize) -> Nat {
    let mut leb = vec![0x80; len - 1];
    leb.push(1);
    Nat::decode(&mut leb.as_slice()).unwrap()
}

/// The largest valid argument of every method of `class`.
fn largest_valid_arguments(class: ArgClass) -> Vec<Sample> {
    match class {
        ArgClass::User => user_arguments(),
        ArgClass::GuardianPause => vec![sample("guardian_pause", &largest_guardian_pause())],
        ArgClass::Query => query_arguments(),
        ArgClass::QuoteMany => {
            let routes = vec![longest_quote(); 20];
            vec![sample("quote_many", &routes)]
        }
        ArgClass::Governance => governance_arguments(),
        ArgClass::Consent => vec![sample(LONGEST_METHOD, &largest_consent_request())],
        ArgClass::Http => vec![sample_as::<HttpRequest, _>(
            "http_request",
            &large_browser_request(),
        )],
    }
}

fn user_arguments() -> Vec<Sample> {
    vec![
        sample(
            "deposit",
            &DepositArgs {
                token: ledger_id(1),
                amount: max_nat(),
                subaccount: subaccount(),
            },
        ),
        sample(
            "withdraw",
            &WithdrawArgs {
                token: ledger_id(1),
                amount: max_nat(),
                subaccount: subaccount(),
                to: Some(full_account()),
            },
        ),
        sample(
            "swap",
            &SwapArgs {
                route: api::SwapRoute::ExactInput(api::ExactInputParams {
                    token_in: ledger_id(1),
                    path: longest_path(),
                    amount_in: max_swap_amount(),
                    amount_out_minimum: max_swap_amount(),
                }),
                from: wallet(),
                to: to_wallet(),
                deadline: Some(u64::MAX),
            },
        ),
        sample(
            "create_pool",
            &CreatePoolArgs {
                pool: pool_key(),
                sqrt_price_x96: "1461446703485210103287273052203988822378723970341"
                    .parse()
                    .unwrap(),
            },
        ),
        sample(
            "open_position",
            &OpenPositionArgs {
                pool: pool_key(),
                tick_lower: MIN_TICK,
                tick_upper: MAX_TICK,
                amounts: max_amounts(),
                from: wallet(),
                deadline: Some(u64::MAX),
            },
        ),
        sample(
            "add_liquidity",
            &AddLiquidityArgs {
                position_id: u64::MAX,
                amounts: max_amounts(),
                from: wallet(),
                deadline: Some(u64::MAX),
            },
        ),
        sample(
            "remove_liquidity",
            &RemoveLiquidityArgs {
                position_id: u64::MAX,
                liquidity: Some(max_nat()),
                amount0_min: max_nat(),
                amount1_min: max_nat(),
                to: to_wallet(),
                deadline: Some(u64::MAX),
            },
        ),
        sample(
            "collect_fees",
            &CollectFeesArgs {
                position_id: u64::MAX,
                to: to_wallet(),
            },
        ),
    ]
}

fn largest_guardian_pause() -> Vec<PauseTarget> {
    let switches = [
        PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits,
        PauseSwitch::Withdrawals,
    ]
    .map(PauseTarget::Switch);
    let tokens = (0..GUARDIAN_TOKENS).map(|n| PauseTarget::Token(ledger_id(n as u8)));
    switches.into_iter().chain(tokens).collect()
}

fn query_arguments() -> Vec<Sample> {
    let events = GetEventsArgs {
        start: u64::MAX,
        length: u32::MAX,
    };
    vec![
        sample(
            "get_balances",
            &GetBalancesArgs {
                owner: person(1),
                start_after: Some(BalanceCursor {
                    subaccount: subaccount(),
                    token: ledger_id(1),
                }),
                limit: Some(u32::MAX),
            },
        ),
        no_argument("get_config"),
        sample("get_event_bytes", &events),
        sample("get_events", &events),
        sample("get_pool", &pool_key()),
        sample(
            "get_pools",
            &GetPoolsArgs {
                start_after: Some(u32::MAX),
                limit: Some(u32::MAX),
            },
        ),
        sample("get_position", &u64::MAX),
        sample(
            "get_positions",
            &GetPositionsArgs {
                owner: full_account(),
                start_after: Some(u64::MAX),
                limit: Some(u32::MAX),
            },
        ),
        sample(
            "get_ticks",
            &GetTicksArgs {
                pool: pool_key(),
                start_after: Some(i32::MIN),
                limit: Some(u32::MAX),
            },
        ),
        sample(
            "get_tokens",
            &GetTokensArgs {
                start_after: Some(ledger_id(1)),
                limit: Some(u32::MAX),
            },
        ),
        sample("get_transfer", &u64::MAX),
        sample(
            "get_transfers",
            &GetTransfersArgs {
                owner: Some(person(1)),
                start_after: Some(u64::MAX),
                limit: Some(u32::MAX),
            },
        ),
        sample("quote", &longest_quote()),
    ]
}

fn governance_arguments() -> Vec<Sample> {
    let approve = SettingsAction::ApproveToken {
        ledger: ledger_id(1),
        symbol: "S".repeat(32),
        decimals: u8::MAX,
        fee: max_nat(),
        ledger_kind: LedgerKind::Other,
    };
    let limits = SettingsAction::SetLimits(LimitsUpdate {
        max_swap_steps: Some(u32::MAX),
        max_quote_routes: Some(u32::MAX),
        max_quote_steps: Some(u32::MAX),
        max_page_size: Some(u32::MAX),
        max_events_per_page: Some(u32::MAX),
        max_in_flight_per_caller: Some(u32::MAX),
        max_in_flight_total: Some(u32::MAX),
        max_open_transfers_per_token: Some(u32::MAX),
        ledger_call_timeout_seconds: Some(u32::MAX),
        settle_interval_seconds: Some(u32::MAX),
        settle_batch: Some(u32::MAX),
    });
    let tier = SettingsAction::AddFeeTier(api::FeeTier {
        fee: u32::MAX,
        tick_spacing: i32::MAX,
    });
    let guardians = SafetyAction::SetGuardians {
        guardians: (0..MAX_GUARDIANS).map(|n| person(n as u8)).collect(),
    };
    let paused = SafetyAction::SetPaused {
        swaps: Some(true),
        add_liquidity: Some(true),
        remove_liquidity: Some(true),
        deposits: Some(true),
        withdrawals: Some(true),
    };
    let collect = TreasuryAction::CollectProtocolFees {
        token: ledger_id(1),
        amount: Some(max_nat()),
        to: full_account(),
    };
    let tiers = vec![tier; MAX_FEE_TIERS.min(MAX_ACTIONS)];
    vec![
        sample("settings_actions", &vec![approve; MAX_ACTIONS]),
        sample("settings_actions", &vec![limits; MAX_ACTIONS]),
        sample("settings_actions", &tiers),
        sample("safety_actions", &vec![guardians; MAX_ACTIONS]),
        sample("safety_actions", &vec![paused; MAX_ACTIONS]),
        sample("treasury_actions", &vec![collect; MAX_ACTIONS]),
    ]
}

fn largest_consent_request() -> ConsentMessageRequest {
    ConsentMessageRequest {
        method: LONGEST_METHOD.to_string(),
        arg: vec![0xFF; ArgClass::User.limits().max_bytes],
        user_preferences: ConsentMessageSpec {
            metadata: ConsentMessageMetadata {
                language: "x".repeat(64),
                utc_offset_minutes: Some(i16::MIN),
            },
            device_spec: Some(DisplayMessageType::FieldsDisplay),
        },
    }
}

/// The largest bytes and the largest cost of the valid arguments of `class`.
fn largest(class: ArgClass) -> (usize, usize) {
    let samples = largest_valid_arguments(class);
    let bytes = samples
        .iter()
        .map(|sample| sample.bytes.len())
        .max()
        .unwrap();
    let cost = samples.iter().map(|sample| sample.cost).max().unwrap();
    (bytes, cost)
}

#[test]
fn measured_largest_valid_arguments() {
    for class in CLASSES {
        for sample in largest_valid_arguments(class) {
            println!(
                "{class:?} {}: {} bytes, cost {}",
                sample.method,
                sample.bytes.len(),
                sample.cost
            );
        }
        println!("{class:?} largest: {:?}", largest(class));
    }
}

#[test]
fn each_limit_is_twice_the_largest_valid_argument_of_its_class() {
    for class in CLASSES {
        let (bytes, cost) = largest(class);
        assert_eq!(class.limits(), twice(bytes, cost), "{class:?}");
    }
}

#[test]
fn every_valid_argument_decodes_within_its_limits() {
    for class in CLASSES {
        for sample in largest_valid_arguments(class) {
            assert_eq!((sample.decode)(&sample.bytes), Ok(()), "{}", sample.method);
        }
    }
}

#[test]
fn skipping_never_reaches_the_cdk_skipping_quota() {
    // A skipped value costs fifty times its size on the decoding quota, so the guard never
    // lets through more skipping than the cdk's own decode allows (10,000).
    for class in CLASSES {
        assert!(class.limits().decoding_quota / 50 <= 10_000, "{class:?}");
    }
}

/// Asserts that the decoder stopped at the decoding quota.
fn assert_over_quota(decoded: Result<(), ArgRefusal>, method: &str) {
    let Err(ArgRefusal::NotDecoded { reason }) = decoded else {
        panic!("{method}: {decoded:?}");
    };
    assert!(
        reason.ends_with("Decoding cost exceeds the limit"),
        "{method}: {reason}"
    );
}

#[test]
fn finding_15_decode_quota_rejects_huge_nat() {
    for class in CLASSES {
        let limits = class.limits();
        for sample in largest_valid_arguments(class) {
            let huge = (sample.then_nat)(nat_of_len(limits.max_bytes));
            assert_eq!(
                (sample.decode)(&huge),
                Err(ArgRefusal::TooLong {
                    bytes: huge.len(),
                    max: limits.max_bytes
                }),
                "{}",
                sample.method
            );
            let fits = limits.max_bytes - sample.bytes.len() - 20;
            let skipped = (sample.then_nat)(nat_of_len(fits));
            assert!(skipped.len() <= limits.max_bytes, "{}", sample.method);
            assert_over_quota((sample.decode)(&skipped), sample.method);
        }
    }
}

#[test]
fn finding_15_decode_quota_rejects_huge_nat_in_an_amount() {
    let mut swap = SwapArgs {
        route: api::SwapRoute::ExactInput(api::ExactInputParams {
            token_in: ledger_id(1),
            path: longest_path(),
            amount_in: nat_of_len(ArgClass::User.limits().max_bytes),
            amount_out_minimum: Nat::from(0u8),
        }),
        from: wallet(),
        to: to_wallet(),
        deadline: None,
    };
    let bytes = encode_one(&swap).unwrap();
    assert!(matches!(
        decode::<SwapArgs>(&bytes),
        Err(ArgRefusal::TooLong { .. })
    ));
    // A long nat inside the limits decodes; the swap's own check refuses the amount.
    if let api::SwapRoute::ExactInput(params) = &mut swap.route {
        params.amount_in = nat_of_len(300);
    }
    let bytes = encode_one(&swap).unwrap();
    assert_eq!(decode::<SwapArgs>(&bytes), Ok((swap,)));
}

#[test]
fn a_deep_nesting_is_refused() {
    for class in CLASSES {
        let limits = class.limits();
        for sample in largest_valid_arguments(class) {
            let depth = (limits.max_bytes - sample.bytes.len() - 20).min(1_000);
            let nested = (sample.then_nested)(depth);
            assert!(nested.len() <= limits.max_bytes, "{}", sample.method);
            assert_over_quota((sample.decode)(&nested), sample.method);
        }
    }
    let alone = encode_one(Nested(500)).unwrap();
    assert!(matches!(
        decode::<SwapArgs>(&alone),
        Err(ArgRefusal::NotDecoded { .. })
    ));
}

#[test]
fn a_long_vec_null_is_refused() {
    // Each element costs the decoder at least one, and fifty when it is skipped.
    let length = 1 << 30;
    for class in CLASSES {
        for sample in largest_valid_arguments(class) {
            let bomb = (sample.then_null_vec)(length);
            assert!(bomb.len() <= class.limits().max_bytes, "{}", sample.method);
            assert_over_quota((sample.decode)(&bomb), sample.method);
        }
    }
    let alone = encode_one(NullVec(length)).unwrap();
    assert!(alone.len() < 16);
    assert!(matches!(
        decode::<SwapArgs>(&alone),
        Err(ArgRefusal::NotDecoded { .. })
    ));
}

#[test]
fn an_argument_of_another_type_is_refused() {
    let bytes = encode_one(GetPoolsArgs {
        start_after: None,
        limit: None,
    })
    .unwrap();
    let Err(ArgRefusal::NotDecoded { reason }) = decode::<SwapArgs>(&bytes) else {
        panic!("a get_pools argument decoded as a swap");
    };
    assert!(reason.starts_with("Fail to decode argument 0"), "{reason}");
}

#[test]
fn the_refusals_say_why() {
    assert_eq!(
        ArgRefusal::TooLong {
            bytes: 900,
            max: 804
        }
        .to_string(),
        "the argument has 900 bytes; this method takes at most 804"
    );
    assert_eq!(
        ArgRefusal::NotDecoded {
            reason: "Decoding cost exceeds the limit".to_string()
        }
        .to_string(),
        "the argument does not decode within this method's limits: Decoding cost exceeds the \
         limit"
    );
}

#[test]
fn the_limits_as_measured() {
    let limits = |class: ArgClass| {
        let limits = class.limits();
        (
            limits.max_bytes,
            limits.decoding_quota,
            limits.skipping_quota,
        )
    };
    assert_eq!(limits(ArgClass::User), (804, 3_182, 3_182));
    assert_eq!(limits(ArgClass::GuardianPause), (2_732, 9_566, 9_566));
    assert_eq!(limits(ArgClass::Query), (344, 1_404, 1_404));
    assert_eq!(limits(ArgClass::QuoteMany), (4_036, 16_780, 16_780));
    assert_eq!(limits(ArgClass::Governance), (4_032, 15_684, 15_684));
    assert_eq!(limits(ArgClass::Consent), (1_972, 7_522, 7_522));
    assert_eq!(limits(ArgClass::Http), (14_586, 15_406, 15_406));
}
