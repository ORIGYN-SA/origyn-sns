use candid::types::{Compound, Field, Label, Serializer, Type, TypeInner};
use candid::utils::{decode_args_with_config, decode_args_with_config_debug, encode_args};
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
use crate::state::config::{default_limits, limit_ranges, MAX_FEE_TIERS, MAX_GUARDIANS};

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

/// A ledger: a canister id, always 10 bytes.
fn ledger_id(n: u16) -> Principal {
    let [high, low] = n.to_be_bytes();
    Principal::from_slice(&[high, low, 0, 0, 0, 0, 0xD0, 0, 1, 1])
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
        .map(|n| api::PathKey {
            intermediary_token: ledger_id(n),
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

/// The most routes `quote_many` prices: the ceiling governance may raise `max_quote_routes` to.
fn most_quote_routes() -> usize {
    let ranges = limit_ranges(&default_limits());
    let (range, _) = ranges
        .iter()
        .find(|(range, _)| range.name == "max_quote_routes")
        .unwrap();
    usize::try_from(range.max).unwrap()
}

/// The largest `n` up to `upper` for which `holds(n)`, which holds for 0 and, once it fails,
/// fails for every larger `n`.
fn largest_where(upper: usize, holds: impl Fn(usize) -> bool) -> usize {
    assert!(holds(0));
    if holds(upper) {
        return upper;
    }
    let (mut low, mut high) = (0, upper);
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if holds(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// An `http_request` argument with the same candid type as `types::HttpRequest`.
#[derive(CandidType, Clone)]
struct BrowserRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A browser's request of exactly `bytes` bytes: an 8 KiB url, 32 headers of 80 bytes and a
/// cookie header that takes the rest.
fn browser_request(bytes: usize) -> BrowserRequest {
    let mut headers: Vec<(String, String)> = (0..32)
        .map(|n| (format!("x-header-{n:06}"), "v".repeat(64)))
        .collect();
    headers.push(("cookie".to_string(), String::new()));
    let mut request = BrowserRequest {
        method: "GET".to_string(),
        url: format!("/{}", "a".repeat(8 * 1024 - 1)),
        headers,
        body: Vec::new(),
    };
    // The cookie's length takes three bytes once it is 16 KiB long.
    let cookie = bytes - encode_one(&request).unwrap().len() - 2;
    assert!(cookie >= 16 * 1024);
    request.headers.last_mut().unwrap().1 = "c".repeat(cookie);
    assert_eq!(encode_one(&request).unwrap().len(), bytes);
    request
}

/// What an HTTP gateway sends: the browser's request and `certificate_version`, a field the
/// DEX's type does not have.
#[derive(CandidType, Clone)]
struct GatewayRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    certificate_version: Option<u16>,
}

impl From<BrowserRequest> for GatewayRequest {
    fn from(request: BrowserRequest) -> Self {
        Self {
            method: request.method,
            url: request.url,
            headers: request.headers,
            body: request.body,
            certificate_version: Some(2),
        }
    }
}

/// A gateway's request for the DEX's metrics.
fn gateway_request() -> GatewayRequest {
    GatewayRequest {
        method: "GET".to_string(),
        url: "/metrics".to_string(),
        headers: vec![
            ("host".to_string(), "dex.example".to_string()),
            ("cookie".to_string(), "session=1".to_string()),
        ],
        body: Vec::new(),
        certificate_version: Some(2),
    }
}

/// Encodes a sample's argument with something after it or inside it, made from the input.
type Then<T> = Box<dyn Fn(T) -> Vec<u8>>;

/// A valid argument as bytes, with its method, what decoding it costs, the same argument with
/// more after it or inside it, the guard's decode of its endpoint, and the cdk's.
struct Sample {
    method: &'static str,
    bytes: Vec<u8>,
    cost: usize,
    /// The argument, then a nat of the given length, every bit set.
    then_nat: Then<usize>,
    /// The argument, then a value nested the given number of options deep.
    then_nested: Then<usize>,
    /// The argument, then a vector of the given number of nulls.
    then_null_vec: Then<usize>,
    /// The argument with an extra record field, when the argument is a record.
    extra: Option<Then<Extra>>,
    decode: fn(&[u8]) -> Result<(), ArgRefusal>,
    /// Whether the cdk's own decode of the endpoint takes the bytes.
    cdk: fn(&[u8]) -> bool,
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

/// Whether the cdk's decode takes `bytes` for `A`'s endpoint: no decoding quota, and its
/// skipping quota.
fn cdk_decodes<A: Argument>(bytes: &[u8]) -> bool {
    let mut config = DecoderConfig::new();
    config.set_skipping_quota(CDK_SKIPPING_QUOTA);
    decode_args_with_config::<A::Decoded>(bytes, &config).is_ok()
}

/// `bytes`, which end with a nat of 0, with that nat made `len` bytes long, every bit set: the
/// dearest nat of its length to decode. No nat is built, so any length is cheap.
fn with_long_nat(mut bytes: Vec<u8>, len: usize) -> Vec<u8> {
    assert_eq!(bytes.pop(), Some(0));
    bytes.extend(std::iter::repeat_n(0xff, len - 1));
    bytes.push(0x7f);
    bytes
}

/// `bytes`, which end with `Nested(1)`, with the nesting `depth` options deep instead. Built
/// without recursion, so any depth is cheap.
fn with_depth(mut bytes: Vec<u8>, depth: usize) -> Vec<u8> {
    let tail = bytes.split_off(bytes.len() - 2);
    assert_eq!(tail, [1, 0]);
    bytes.extend(std::iter::repeat_n(1, depth));
    bytes.push(0);
    bytes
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
    let fourth = argument.clone();
    let record = matches!(M::ty().as_ref(), TypeInner::Record(_));
    Sample {
        method,
        bytes,
        cost,
        then_nat: Box::new(move |len| {
            with_long_nat(encode_args((&first, Nat::from(0u8))).unwrap(), len)
        }),
        then_nested: Box::new(move |depth| {
            with_depth(encode_args((&second, Nested(1))).unwrap(), depth)
        }),
        then_null_vec: Box::new(move |length| encode_args((&third, NullVec(length))).unwrap()),
        extra: record.then(|| -> Then<Extra> { Box::new(move |extra| with_extra(&fourth, extra)) }),
        decode: checked::<A>,
        cdk: cdk_decodes::<A>,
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
        then_nat: Box::new(|len| with_long_nat(encode_args((Nat::from(0u8),)).unwrap(), len)),
        then_nested: Box::new(|depth| with_depth(encode_args((Nested(1),)).unwrap(), depth)),
        then_null_vec: Box::new(|length| encode_args((NullVec(length),)).unwrap()),
        extra: None,
        decode: checked::<()>,
        // The cdk never reads the argument of a method that takes none.
        cdk: |_| true,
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
#[derive(Clone)]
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

/// A nat of exactly `len` LEB128 bytes, every bit set.
fn all_ones(len: usize) -> Nat {
    Nat((Nat::from(1u8).0 << (7 * len)) - 1u8)
}

/// An extra record field, and its size.
#[derive(Clone, Copy, Debug)]
enum Extra {
    /// A blob of `.0` bytes.
    Blob(usize),
    /// A nat of `.0` bytes, every bit set.
    Nat(usize),
    /// A vector of `.0` nulls.
    NullVec(usize),
    /// Sixty four fields of type null, and a vector of `.0` nulls.
    Nulls(usize),
}

/// The record `value` with the extra field `extra`.
fn with_extra<T: CandidType + Clone>(value: &T, extra: Extra) -> Vec<u8> {
    match extra {
        Extra::Blob(len) => encode_one(WithExtra(value, vec![0xAB_u8; len])),
        Extra::Nat(len) => encode_one(WithExtra(value, all_ones(len))),
        Extra::NullVec(length) => encode_one(WithExtra(value, NullVec(length))),
        Extra::Nulls(length) => encode_one(WithExtra(
            &WithNulls::<T, 64>(value.clone()),
            NullVec(length),
        )),
    }
    .unwrap()
}

/// The fields of the record type `T`.
fn record_fields<T: CandidType>() -> Vec<Field> {
    match T::ty().as_ref() {
        TypeInner::Record(fields) => fields.clone(),
        other => panic!("not a record: {other}"),
    }
}

/// The record `.0` with one more field, `.1`, at the largest field id. A record's value is its
/// fields' values in id order, so the extra one comes last.
struct WithExtra<'a, T, E>(&'a T, E);

impl<T: CandidType, E: CandidType> CandidType for WithExtra<'_, T, E> {
    fn _ty() -> Type {
        let mut fields = record_fields::<T>();
        fields.push(Field {
            id: Label::Id(u32::MAX).into(),
            ty: E::ty(),
        });
        TypeInner::Record(fields).into()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        let mut record = serializer.serialize_struct()?;
        record.serialize_element(&Inline(self.0))?;
        record.serialize_element(&self.1)
    }
}

/// The record `.0` with `N` more fields of type null, at the smallest field ids. A null takes
/// no bytes, so the value is the record's own.
#[derive(Clone)]
struct WithNulls<T, const N: u32>(T);

impl<T: CandidType, const N: u32> CandidType for WithNulls<T, N> {
    fn _ty() -> Type {
        let own = record_fields::<T>();
        assert!(own.iter().all(|field| field.id.get_id() >= N));
        let mut fields: Vec<Field> = (0..N)
            .map(|id| Field {
                id: Label::Id(id).into(),
                ty: TypeInner::Null.into(),
            })
            .collect();
        fields.extend(own);
        TypeInner::Record(fields).into()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        self.0.idl_serialize(serializer)
    }
}

/// The value of `.0` written where one element goes: a record's fields one after another.
struct Inline<'a, T>(&'a T);

impl<T: CandidType> CandidType for Inline<'_, T> {
    fn _ty() -> Type {
        T::ty()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        self.0.idl_serialize(serializer)
    }
}

/// `quote_many`'s route with an extra field: the first case of `QuoteArgs`, and one more field.
#[derive(CandidType, Clone)]
enum WideRoute<E> {
    ExactInput {
        token_in: Principal,
        path: Vec<api::PathKey>,
        amount_in: Nat,
        zz_extra: E,
    },
}

/// A treasury action with an extra field.
#[derive(CandidType, Clone)]
enum WideTreasuryAction<E> {
    CollectProtocolFees {
        token: Principal,
        amount: Option<Nat>,
        to: api::Account,
        zz_extra: E,
    },
}

/// The most routes `quote_many` prices, each with the extra field `extra`.
fn wide_routes(extra: Extra) -> Vec<u8> {
    fn routes<E: CandidType + Clone>(extra: E) -> Vec<u8> {
        let route = WideRoute::ExactInput {
            token_in: ledger_id(1),
            path: longest_path(),
            amount_in: max_swap_amount(),
            zz_extra: extra,
        };
        encode_one(vec![route; most_quote_routes()]).unwrap()
    }
    match extra {
        Extra::Blob(len) => routes(vec![0xAB_u8; len]),
        Extra::Nat(len) => routes(all_ones(len)),
        Extra::NullVec(length) | Extra::Nulls(length) => routes(NullVec(length)),
    }
}

/// The most treasury actions a proposal takes, each with the extra field `extra`.
fn wide_treasury_actions(extra: Extra) -> Vec<u8> {
    fn actions<E: CandidType + Clone>(extra: E) -> Vec<u8> {
        let action = WideTreasuryAction::CollectProtocolFees {
            token: ledger_id(1),
            amount: Some(max_nat()),
            to: full_account(),
            zz_extra: extra,
        };
        encode_one(vec![action; MAX_ACTIONS]).unwrap()
    }
    match extra {
        Extra::Blob(len) => actions(vec![0xAB_u8; len]),
        Extra::Nat(len) => actions(all_ones(len)),
        Extra::NullVec(length) | Extra::Nulls(length) => actions(NullVec(length)),
    }
}

/// Valid arguments of every method of `class`: the largest of each, and for `guardian_pause`
/// and `http_request`, whose largest fill the byte cap, a small one too.
fn valid_arguments(class: ArgClass) -> Vec<Sample> {
    match class {
        ArgClass::User => user_arguments(),
        ArgClass::GuardianPause => vec![
            sample("guardian_pause", &largest_guardian_pause()),
            sample("guardian_pause", &most_guardian_switches()),
            sample("guardian_pause", &guardian_list(1)),
        ],
        ArgClass::Query => query_arguments(),
        ArgClass::QuoteMany => {
            let routes = vec![longest_quote(); most_quote_routes()];
            vec![sample("quote_many", &routes)]
        }
        ArgClass::Governance => governance_arguments(),
        ArgClass::Consent => vec![sample(LONGEST_METHOD, &largest_consent_request())],
        ArgClass::Http => vec![
            sample_as::<HttpRequest, _>("http_request", &browser_request(MAX_HTTP_REQUEST_BYTES)),
            sample_as::<HttpRequest, _>("http_request", &gateway_request()),
        ],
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

/// Every switch, then `tokens` tokens.
fn guardian_list(tokens: usize) -> Vec<PauseTarget> {
    let switches = [
        PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits,
        PauseSwitch::Withdrawals,
    ]
    .map(PauseTarget::Switch);
    let tokens = (0..tokens).map(|n| PauseTarget::Token(ledger_id(u16::try_from(n).unwrap())));
    switches.into_iter().chain(tokens).collect()
}

fn fits_in_ingress(list: &[PauseTarget]) -> bool {
    encode_one(list).unwrap().len() <= MAX_INGRESS_ARG_BYTES
}

/// Every switch and as many tokens as an ingress message carries: the most tokens a guardian
/// pauses in one call.
fn largest_guardian_pause() -> Vec<PauseTarget> {
    let tokens = largest_where(MAX_INGRESS_ARG_BYTES, |n| {
        fits_in_ingress(&guardian_list(n))
    });
    guardian_list(tokens)
}

/// As many targets as an ingress message carries, every one a switch: the most targets.
fn most_guardian_switches() -> Vec<PauseTarget> {
    let list =
        |n: usize| -> Vec<PauseTarget> { guardian_list(0).into_iter().cycle().take(n).collect() };
    list(largest_where(MAX_INGRESS_ARG_BYTES, |n| {
        fits_in_ingress(&list(n))
    }))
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
        ledger_module_hash: vec![0xFF; 32],
        ledger_controllers: (0..10).map(person).collect(),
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
    let samples = valid_arguments(class);
    let bytes = samples
        .iter()
        .map(|sample| sample.bytes.len())
        .max()
        .unwrap();
    let cost = samples.iter().map(|sample| sample.cost).max().unwrap();
    (bytes, cost)
}

/// The room after a sample for more within its class's cap, with 20 bytes to spare for the
/// type of what goes there.
fn room(class: ArgClass, sample: &Sample) -> usize {
    class
        .limits()
        .max_bytes
        .saturating_sub(sample.bytes.len() + 20)
}

#[test]
fn measured_largest_valid_arguments() {
    for class in CLASSES {
        for sample in valid_arguments(class) {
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
fn each_limit_follows_the_largest_valid_argument_of_its_class() {
    for class in CLASSES {
        let (bytes, cost) = largest(class);
        let max_bytes = match class {
            ArgClass::GuardianPause => MAX_INGRESS_ARG_BYTES,
            ArgClass::Http => MAX_HTTP_REQUEST_BYTES,
            _ => 2 * bytes,
        };
        assert!(bytes <= max_bytes, "{class:?}");
        let expected = DecodeLimits {
            refuses_nat: class == ArgClass::Http,
            ..limits_of(max_bytes, cost)
        };
        assert_eq!(class.limits(), expected, "{class:?}");
    }
}

#[test]
fn every_valid_argument_decodes_within_its_limits() {
    for class in CLASSES {
        for sample in valid_arguments(class) {
            assert_eq!((sample.decode)(&sample.bytes), Ok(()), "{}", sample.method);
            assert!((sample.cdk)(&sample.bytes), "{}", sample.method);
        }
    }
}

#[test]
fn the_skipping_quota_is_the_cdks() {
    // The guard skips what the endpoint's own decode skips, and that decode never traps on
    // an argument the guard let through.
    for class in CLASSES {
        assert_eq!(
            class.limits().skipping_quota,
            CDK_SKIPPING_QUOTA,
            "{class:?}"
        );
    }
}

/// guardian_pause takes the longest list an ingress message carries: every switch and the
/// most tokens that fit, and the list of most targets, every one a switch. A token more is
/// longer than inspect lets through.
#[test]
fn guardian_pause_takes_the_longest_list_an_ingress_message_carries() {
    let list = largest_guardian_pause();
    assert_eq!(list.len(), 5 + 309);
    let bytes = encode_one(&list).unwrap();
    assert!(bytes.len() <= MAX_INGRESS_ARG_BYTES);
    assert_eq!(decode::<Vec<PauseTarget>>(&bytes), Ok((list.clone(),)));
    let mut longer = list;
    longer.push(PauseTarget::Token(ledger_id(u16::MAX)));
    let bytes = encode_one(&longer).unwrap();
    assert_eq!(
        decode::<Vec<PauseTarget>>(&bytes),
        Err(ArgRefusal::TooLong {
            bytes: bytes.len(),
            max: MAX_INGRESS_ARG_BYTES
        })
    );
    let switches = most_guardian_switches();
    assert_eq!(switches.len(), 2_019);
    let bytes = encode_one(&switches).unwrap();
    assert_eq!(decode::<Vec<PauseTarget>>(&bytes), Ok((switches,)));
}

/// quote_many's cap is twice the most routes governance may let it price, twenty four-hop
/// routes. Within the cap a list may hold more routes than that, which the flow answers with
/// `TooManyRoutes`; a longer list is refused whole.
#[test]
fn quote_many_takes_more_routes_than_it_prices_within_its_cap() {
    let max = ArgClass::QuoteMany.limits().max_bytes;
    let one_hop = QuoteArgs::ExactInput {
        token_in: ledger_id(1),
        path: vec![api::PathKey {
            intermediary_token: ledger_id(2),
            fee: 3_000,
        }],
        amount_in: Nat::from(1u8),
    };
    let fits = |n: usize| encode_one(vec![one_hop.clone(); n]).unwrap().len() <= max;
    let most = largest_where(max, fits);
    assert!(most > 2 * most_quote_routes(), "{most}");
    let bytes = encode_one(vec![one_hop; most]).unwrap();
    let decoded = decode::<Vec<QuoteArgs>>(&bytes).map(|(routes,)| routes.len());
    assert_eq!(decoded, Ok(most));
    let twice = encode_one(vec![longest_quote(); 2 * most_quote_routes()]).unwrap();
    assert!(decode::<Vec<QuoteArgs>>(&twice).is_ok());
    let longer = encode_one(vec![longest_quote(); 2 * most_quote_routes() + 1]).unwrap();
    assert_eq!(
        decode::<Vec<QuoteArgs>>(&longer).map(drop),
        Err(ArgRefusal::TooLong {
            bytes: longer.len(),
            max
        })
    );
}

/// The arguments with a record an extra field can go into, each with its method, its builder,
/// the guard's decode and the cdk's.
fn extra_field_arguments(class: ArgClass) -> Vec<(&'static str, Then<Extra>, Sample)> {
    let mut arguments: Vec<(&'static str, Then<Extra>, Sample)> = Vec::new();
    for mut sample in valid_arguments(class) {
        if room(class, &sample) > 0 {
            if let Some(extra) = sample.extra.take() {
                arguments.push((sample.method, extra, sample));
            }
        }
    }
    let wide: Option<(&'static str, Then<Extra>, Sample)> = match class {
        ArgClass::QuoteMany => Some((
            "quote_many",
            Box::new(wide_routes),
            valid_arguments(class).remove(0),
        )),
        ArgClass::Governance => Some((
            "treasury_actions",
            Box::new(wide_treasury_actions),
            sample("treasury_actions", &Vec::<TreasuryAction>::new()),
        )),
        _ => None,
    };
    arguments.extend(wide);
    arguments
}

/// Candid's subtyping lets a caller send record fields the DEX does not know, as a newer
/// client may. Within the byte cap, the guard takes such an argument exactly when the cdk's
/// own decode does: a field of 64 bytes, the longest field the cap leaves room for, and the
/// most the cdk's skipping quota allows, just under it and just over. Each extra field is a
/// blob, a nat, a vector of nulls, or 64 fields of type null and a vector of nulls. The one
/// exception: http_request refuses a nat, which no gateway sends.
#[test]
fn extra_record_fields_decode_as_the_cdk_decodes() {
    let mut checked = 0;
    for class in CLASSES {
        let limits = class.limits();
        for (method, build, sample) in extra_field_arguments(class) {
            let bytes = build(Extra::Blob(64));
            assert_eq!(
                (sample.decode)(&bytes),
                Ok(()),
                "{method}: a field of 64 bytes"
            );
            for family in [Extra::Blob, Extra::Nat, Extra::NullVec, Extra::Nulls] {
                let what = |extra: Extra| format!("{method}: {extra:?}");
                if limits.refuses_nat && matches!(family(1), Extra::Nat(_)) {
                    for len in [1, 64, 4_096] {
                        let bytes = build(family(len));
                        assert_eq!((sample.decode)(&bytes), Err(ArgRefusal::NatOrInt));
                    }
                    continue;
                }
                // A blob's or a nat's size is in bytes; a vector of nulls takes a few bytes
                // whatever its length.
                let upper = match family(0) {
                    Extra::Blob(_) | Extra::Nat(_) => limits.max_bytes,
                    Extra::NullVec(_) | Extra::Nulls(_) => 1 << 20,
                };
                let fits = |n| build(family(n)).len() <= limits.max_bytes;
                let longest = largest_where(upper, fits);
                let mut sizes = vec![64.min(longest), longest];
                let cdk = |n| (sample.cdk)(&build(family(n)));
                if !cdk(longest) {
                    let most = largest_where(longest, cdk);
                    sizes.extend([most, most + 1]);
                }
                for size in sizes {
                    let bytes = build(family(size));
                    assert!(bytes.len() <= limits.max_bytes, "{}", what(family(size)));
                    assert_eq!(
                        (sample.decode)(&bytes).is_ok(),
                        (sample.cdk)(&bytes),
                        "{}",
                        what(family(size))
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 150, "{checked}");
}

/// Asserts that the decoder stopped at one of its quotas.
fn assert_over_quota(decoded: Result<(), ArgRefusal>, method: &str) {
    let Err(ArgRefusal::NotDecoded { reason }) = decoded else {
        panic!("{method}: {decoded:?}");
    };
    assert!(
        reason.ends_with("Decoding cost exceeds the limit")
            || reason.ends_with("Skipping cost exceeds the limit"),
        "{method}: {reason}"
    );
}

/// The largest nat, in bytes, that both our decode and the cdk's skip after an argument:
/// measured, and the cdk's skipping quota. One byte more is refused by both.
const LARGEST_SKIPPED_NAT: usize = 10_000;

/// A huge nat is refused by its length, before candid reads it. A nat the argument does not
/// take, within the cap, is skipped as the cdk's own decode skips it, and taken when it fits
/// the cdk's skipping quota; http_request refuses it for being a nat.
#[test]
fn finding_15_decode_quota_rejects_huge_nat() {
    let mut boundaries = 0;
    for class in CLASSES {
        let limits = class.limits();
        for sample in valid_arguments(class) {
            let huge = (sample.then_nat)(limits.max_bytes);
            assert_eq!(
                (sample.decode)(&huge),
                Err(ArgRefusal::TooLong {
                    bytes: huge.len(),
                    max: limits.max_bytes
                }),
                "{}",
                sample.method
            );
            let room = room(class, &sample);
            if room == 0 {
                continue;
            }
            let skipped = (sample.then_nat)(room);
            assert!(skipped.len() <= limits.max_bytes, "{}", sample.method);
            if limits.refuses_nat {
                assert_eq!((sample.decode)(&skipped), Err(ArgRefusal::NatOrInt));
            } else {
                assert_eq!(
                    (sample.decode)(&skipped).is_ok(),
                    (sample.cdk)(&skipped),
                    "{}",
                    sample.method
                );
                // The cdk charges a skipping unit per byte of a skipped nat, whatever the room.
                let skippable = (sample.then_nat)(room.min(CDK_SKIPPING_QUOTA));
                assert_eq!((sample.decode)(&skippable), Ok(()), "{}", sample.method);
                assert!((sample.cdk)(&skippable), "{}", sample.method);
                if room > LARGEST_SKIPPED_NAT {
                    let largest = (sample.then_nat)(LARGEST_SKIPPED_NAT);
                    assert_eq!((sample.decode)(&largest), Ok(()), "{}", sample.method);
                    assert!((sample.cdk)(&largest), "{}", sample.method);
                    let more = (sample.then_nat)(LARGEST_SKIPPED_NAT + 1);
                    assert!(
                        matches!((sample.decode)(&more), Err(ArgRefusal::NotDecoded { .. })),
                        "{}",
                        sample.method
                    );
                    assert!(!(sample.cdk)(&more), "{}", sample.method);
                    boundaries += 1;
                }
            }
        }
    }
    // The Governance class has room for both sides of the boundary.
    assert!(boundaries > 0);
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

/// A nesting after the argument is skipped as the cdk's own decode skips it: within the
/// skipping quota it decodes, and past it, where the cap leaves room, it is refused.
#[test]
fn a_nesting_decodes_as_the_cdk_decodes() {
    let mut refused = 0;
    for class in CLASSES {
        for sample in valid_arguments(class) {
            let room = room(class, &sample);
            for (deep, depth) in [(false, room.min(500)), (true, room.min(4_000))] {
                if depth == 0 {
                    continue;
                }
                let nested = (sample.then_nested)(depth);
                let decoded = (sample.decode)(&nested);
                assert_eq!(
                    decoded.is_ok(),
                    (sample.cdk)(&nested),
                    "{} at {depth}",
                    sample.method
                );
                if deep && !(sample.cdk)(&nested) {
                    assert!(
                        matches!(decoded, Err(ArgRefusal::NotDecoded { .. })),
                        "{}",
                        sample.method
                    );
                    refused += 1;
                }
            }
        }
    }
    assert!(refused >= 2, "{refused}");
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
        for sample in valid_arguments(class) {
            let bomb = (sample.then_null_vec)(length);
            if bomb.len() > class.limits().max_bytes {
                continue;
            }
            if (sample.cdk)(&bomb) {
                // A method that takes no argument never reads it.
                assert_eq!((sample.decode)(&bomb), Ok(()), "{}", sample.method);
            } else {
                assert_over_quota((sample.decode)(&bomb), sample.method);
            }
        }
    }
    let alone = encode_one(NullVec(length)).unwrap();
    assert!(alone.len() < 16);
    assert!(matches!(
        decode::<SwapArgs>(&alone),
        Err(ArgRefusal::NotDecoded { .. })
    ));
}

/// get_config and the candid query take no argument, and the cdk never reads theirs, so the
/// guard checks its length alone: no bytes at all, or bytes that are no candid, pass.
#[test]
fn a_method_without_an_argument_checks_only_the_length() {
    let max = ArgClass::Query.limits().max_bytes;
    assert_eq!(decode::<()>(&[]), Ok(()));
    assert_eq!(decode::<()>(&encode_args(()).unwrap()), Ok(()));
    assert_eq!(decode::<()>(b"no candid"), Ok(()));
    assert_eq!(decode::<()>(&vec![0xff; max]), Ok(()));
    assert_eq!(
        decode::<()>(&vec![0; max + 1]),
        Err(ArgRefusal::TooLong {
            bytes: max + 1,
            max
        })
    );
}

/// A gateway forwards a browser's headers, its cookies among them, and adds
/// `certificate_version`. http_request takes such a request of up to 64 KiB, and refuses a nat
/// or an int in it before decoding.
#[test]
fn http_request_takes_a_browser_request_of_up_to_64_kib() {
    for bytes in [32 * 1024, 48 * 1024, MAX_HTTP_REQUEST_BYTES - 16] {
        let request = GatewayRequest::from(browser_request(bytes));
        let encoded = encode_one(&request).unwrap();
        assert!(encoded.len() <= MAX_HTTP_REQUEST_BYTES, "{bytes}");
        let (decoded,) = decode::<HttpRequest>(&encoded).unwrap();
        assert_eq!(decoded.headers, request.headers, "{bytes}");
    }
    let with_nat = encode_args((gateway_request(), Nat::from(0u8))).unwrap();
    assert_eq!(
        decode::<HttpRequest>(&with_nat).map(drop),
        Err(ArgRefusal::NatOrInt)
    );
    let with_int = encode_args((gateway_request(), candid::Int::from(0))).unwrap();
    assert_eq!(
        decode::<HttpRequest>(&with_int).map(drop),
        Err(ArgRefusal::NatOrInt)
    );
    let unreadable = b"DIDL\x01\x68\x00".to_vec();
    assert_eq!(
        decode::<HttpRequest>(&unreadable).map(drop),
        Err(ArgRefusal::NotDecoded {
            reason: "the header does not parse".to_string()
        })
    );
}

/// http_request refuses an argument of more than 64 KiB by its length alone, before it
/// decodes anything: a browser's request one byte too long, and bytes that do not even parse.
/// One byte less is taken.
#[test]
fn fix_http_request_over_64_kib_is_refused() {
    let limits = ArgClass::Http.limits();
    assert_eq!((limits.max_bytes, limits.refuses_nat), (64 * 1024, true));
    let too_long = ArgRefusal::TooLong {
        bytes: 64 * 1024 + 1,
        max: 64 * 1024,
    };
    let request = encode_one(browser_request(64 * 1024 + 1)).unwrap();
    assert_eq!(
        decode::<HttpRequest>(&request).map(drop),
        Err(too_long.clone())
    );
    let unreadable = vec![0xff; 64 * 1024 + 1];
    assert_eq!(decode::<HttpRequest>(&unreadable).map(drop), Err(too_long));
    let at_the_cap = encode_one(browser_request(64 * 1024)).unwrap();
    assert_eq!(decode::<HttpRequest>(&at_the_cap).map(drop), Ok(()));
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
        ArgRefusal::NatOrInt.to_string(),
        "the argument names a nat or an int, which this method never takes"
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
            limits.refuses_nat,
        )
    };
    assert_eq!(limits(ArgClass::User), (804, 566_398, 10_000, false));
    assert_eq!(
        limits(ArgClass::GuardianPause),
        (4_096, 706_850, 10_000, false)
    );
    assert_eq!(limits(ArgClass::Query), (344, 562_780, 10_000, false));
    assert_eq!(limits(ArgClass::QuoteMany), (4_036, 592_924, 10_000, false));
    assert_eq!(
        limits(ArgClass::Governance),
        (16_844, 656_548, 10_000, false)
    );
    assert_eq!(limits(ArgClass::Consent), (1_972, 575_410, 10_000, false));
    assert_eq!(limits(ArgClass::Http), (65_536, 954_278, 10_000, true));
}

fn longest_swap() -> SwapArgs {
    SwapArgs {
        route: api::SwapRoute::ExactInput(api::ExactInputParams {
            token_in: ledger_id(1),
            path: longest_path(),
            amount_in: max_swap_amount(),
            amount_out_minimum: max_swap_amount(),
        }),
        from: wallet(),
        to: to_wallet(),
        deadline: Some(u64::MAX),
    }
}

/// The method takes the argument its guard kept, once: the bytes it gets are not read. With
/// nothing kept, or an argument of another type kept, it decodes its bytes as the guard does.
#[test]
fn a_method_takes_the_argument_its_guard_kept() {
    let swap = encode_one(longest_swap()).unwrap();
    assert_eq!(keep::<SwapArgs>(&swap), Ok(()));
    assert_eq!(kept::<SwapArgs>(Vec::new()), longest_swap());
    assert_eq!(kept::<SwapArgs>(swap.clone()), longest_swap());

    let quote = encode_one(longest_quote()).unwrap();
    assert_eq!(keep::<QuoteArgs>(&quote), Ok(()));
    assert_eq!(kept::<SwapArgs>(swap), longest_swap());
    assert_eq!(kept::<QuoteArgs>(quote), longest_quote());

    let routes = vec![longest_quote(); most_quote_routes()];
    assert_eq!(
        keep::<Vec<QuoteArgs>>(&encode_one(&routes).unwrap()),
        Ok(())
    );
    assert_eq!(kept::<Vec<QuoteArgs>>(Vec::new()), routes);
}

/// A guard that refuses keeps nothing, and gives the reason `quota` gives.
#[test]
fn a_refusing_guard_keeps_nothing() {
    let too_long = vec![0; ArgClass::User.limits().max_bytes + 1];
    assert_eq!(
        keep::<SwapArgs>(&too_long),
        Err(decode::<SwapArgs>(&too_long).unwrap_err().to_string())
    );
    assert_eq!(
        keep::<SwapArgs>(b"DIDL"),
        Err(decode::<SwapArgs>(b"DIDL").unwrap_err().to_string())
    );
    let swap = encode_one(longest_swap()).unwrap();
    assert_eq!(kept::<SwapArgs>(swap), longest_swap());
}

/// With nothing kept, bytes the guard refuses trap.
#[test]
#[should_panic(expected = "trap should only be called inside canisters")]
fn a_method_without_a_kept_argument_traps_on_bytes_the_guard_refuses() {
    kept::<SwapArgs>(b"DIDL".to_vec());
}
