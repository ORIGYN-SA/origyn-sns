//! What a caller may send: the decode limits of every endpoint's argument, and
//! `canister_inspect_message` for ingress.
//!
//! Every endpoint names `quota::<Args>` as a guard. The cdk runs guards before it decodes the
//! argument, so the guard sees the bytes first. It refuses an argument longer than its class
//! allows, then decodes it as the endpoint will, under the class's quotas, and refuses with a
//! reason what the endpoint's own decode would trap on.
//!
//! The byte cap bounds what the quotas cannot: candid decodes a nat or an int in full, in
//! time quadratic in its length, before it charges for it. Each cap is twice the largest valid
//! argument of its class, but two. `guardian_pause` takes what an ingress message carries, so
//! inspect and the guard refuse at the same length. `http_request` takes at most 64 KiB, far
//! more than a browser's request with its headers and cookies, and little enough that decoding
//! the costliest argument of that length costs the DEX less than `quote_many` at its cap. It
//! refuses a nat or an int, which no gateway sends, before it decodes anything.
//!
//! The skipping quota is the cdk's own, 10,000: the guard skips what the endpoint's decode
//! skips, extra record fields and extra arguments as candid's subtyping allows them, and
//! refuses what that decode would trap on. The decoding quota lets every such argument within
//! the cap through: twice the cost of the largest valid argument, 4 for each byte of the cap
//! (candid charges 4 for each byte of the type table, where an extra field's type goes), and
//! 56 for each unit of the skipping quota (a skipped unit costs 50 on the decoding quota, and
//! an extra field costs 6 more for a value that costs at least 1). `tests.rs` measures the
//! largest valid arguments and checks that the guard decodes as the cdk does.
//!
//! A method that takes no argument has only its length checked: the cdk never reads its
//! argument.
//!
//! `swap`, `quote`, `quote_many` and `http_request` name `quota_kept` instead, and `kept` as
//! their decoder: the guard keeps the argument it decoded and the method takes it, so the
//! argument is decoded once. Candid parses the type table and builds its types before it
//! charges the decoding quota, so no quota bounds that work: for `http_request`, which any
//! canister may call, the byte cap and the one decode do.

pub mod door;
mod header;
pub mod inspect;

use std::any::Any;
use std::cell::RefCell;
use std::fmt;

use candid::utils::{decode_args_with_config, ArgumentDecoder};
use candid::DecoderConfig;
use icrc_ledger_types::icrc21::requests::ConsentMessageRequest;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
use swapic_dex_api_canister::create_pool::CreatePoolArgs;
use swapic_dex_api_canister::deposit::DepositArgs;
use swapic_dex_api_canister::get_balances::GetBalancesArgs;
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
    GetEventsArgs, PauseTarget, PoolKey, QuoteArgs, SafetyAction, SettingsAction, TreasuryAction,
};
use types::HttpRequest;

use inspect::MAX_INGRESS_ARG_BYTES;

/// The cdk's skipping quota for the argument of every endpoint it exports.
pub const CDK_SKIPPING_QUOTA: usize = 10_000;

/// What a skipped value costs on the decoding quota for each unit it costs on the skipping
/// quota.
const SKIP_PENALTY: usize = 50;

/// What an extra record field costs, typed, on top of its skipped value: 4 for its key, 1 for
/// its name and 1 for its value.
const EXTRA_FIELD_COST: usize = 6;

/// What candid charges for each byte of the type table.
const TYPE_TABLE_COST: usize = 4;

/// The longest `http_request` argument: 64 KiB. A browser's request, headers and cookies
/// included, is far below it. Any canister may call `http_request`, and canister calls never
/// pass `canister_inspect_message`, so this cap alone bounds the decoding work of one call.
pub const MAX_HTTP_REQUEST_BYTES: usize = 64 * 1024;

/// The decode limits of one class of methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeLimits {
    /// The longest argument in bytes, checked before any decoding.
    pub max_bytes: usize,
    /// Candid's decoding quota: all the work the decoder may do.
    pub decoding_quota: usize,
    /// Candid's skipping quota: the work it may spend on values the type does not name.
    pub skipping_quota: usize,
    /// Whether an argument whose types name a nat or an int is refused before decoding.
    pub refuses_nat: bool,
}

impl DecodeLimits {
    fn config(self) -> DecoderConfig {
        let mut config = DecoderConfig::new();
        config
            .set_decoding_quota(self.decoding_quota)
            .set_skipping_quota(self.skipping_quota)
            .set_full_error_message(false);
        config
    }
}

/// The classes of methods that share decode limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgClass {
    /// `deposit`, `withdraw`, `swap`, `create_pool` and the liquidity calls.
    User,
    /// `guardian_pause`: a list of pause targets.
    GuardianPause,
    /// The queries but `quote_many` and `http_request`.
    Query,
    /// `quote_many`: a list of routes.
    QuoteMany,
    /// The governance validators and executors: lists of actions.
    Governance,
    /// `icrc21_canister_call_consent_message`: a request that carries a user call's argument.
    Consent,
    /// `http_request`: a request from an HTTP gateway.
    Http,
}

impl ArgClass {
    /// The limits of the class, from its byte cap and the decoding cost of its largest valid
    /// argument, as `tests.rs` measures it.
    pub const fn limits(self) -> DecodeLimits {
        match self {
            // A four-hop swap from a wallet subaccount to another account's wallet.
            Self::User => limits_of(2 * 402, 1_591),
            // As many targets as an ingress message carries: all switches cost the most,
            // and every switch with 309 tokens is the most tokens.
            Self::GuardianPause => limits_of(MAX_INGRESS_ARG_BYTES, 65_233),
            // A four-hop quote.
            Self::Query => limits_of(2 * 172, 702),
            // Twenty four-hop routes: the most max_quote_routes may be.
            Self::QuoteMany => limits_of(2 * 2_018, 8_390),
            // Twenty actions: ApproveToken with ten controllers, for the bytes and the cost.
            Self::Governance => limits_of(2 * 8_422, 14_586),
            // A request whose argument is as long as a user call's limit.
            Self::Consent => limits_of(2 * 986, 3_761),
            // A browser's request of 64 KiB, most of it one cookie header.
            Self::Http => DecodeLimits {
                refuses_nat: true,
                ..limits_of(MAX_HTTP_REQUEST_BYTES, 66_067)
            },
        }
    }
}

/// The limits of arguments of at most `max_bytes` whose costliest valid one costs `cost` to
/// decode: the cdk's skipping quota, and a decoding quota for that argument twice, with
/// extra fields up to the cap and up to the skipping quota.
const fn limits_of(max_bytes: usize, cost: usize) -> DecodeLimits {
    DecodeLimits {
        max_bytes,
        decoding_quota: 2 * cost
            + TYPE_TABLE_COST * max_bytes
            + (SKIP_PENALTY + EXTRA_FIELD_COST) * CDK_SKIPPING_QUOTA,
        skipping_quota: CDK_SKIPPING_QUOTA,
        refuses_nat: false,
    }
}

/// An endpoint's argument: what the endpoint decodes, and the class whose limits apply.
pub trait Argument {
    /// The argument list as the endpoint decodes it: `(Self,)` for one argument, `()` for
    /// none.
    type Decoded: for<'a> ArgumentDecoder<'a>;
    const CLASS: ArgClass;

    /// Decodes `bytes`, within the class's length, as the endpoint's own decode does.
    fn decode_within(bytes: &[u8], limits: DecodeLimits) -> Result<Self::Decoded, ArgRefusal> {
        if limits.refuses_nat {
            match header::names_nat_or_int(bytes) {
                Ok(false) => {}
                Ok(true) => return Err(ArgRefusal::NatOrInt),
                Err(header::Unreadable) => {
                    return Err(ArgRefusal::NotDecoded {
                        reason: "the header does not parse".to_string(),
                    })
                }
            }
        }
        decode_args_with_config(bytes, &limits.config()).map_err(|error| ArgRefusal::NotDecoded {
            reason: format!("{error:#}"),
        })
    }
}

/// Each type, the argument of one or more endpoints, with its class.
macro_rules! arguments {
    ($class:ident: $($argument:ty),+ $(,)?) => {
        $(
            impl Argument for $argument {
                type Decoded = ($argument,);
                const CLASS: ArgClass = ArgClass::$class;
            }
        )+
    };
}

arguments!(User: DepositArgs, WithdrawArgs, SwapArgs, CreatePoolArgs, OpenPositionArgs,
    AddLiquidityArgs, RemoveLiquidityArgs, CollectFeesArgs);
arguments!(GuardianPause: Vec<PauseTarget>);
arguments!(Query: GetBalancesArgs, GetEventsArgs, PoolKey, GetPoolsArgs, u64, GetPositionsArgs,
    GetTicksArgs, GetTokensArgs, GetTransfersArgs, QuoteArgs);
arguments!(QuoteMany: Vec<QuoteArgs>);
arguments!(Governance: Vec<SafetyAction>, Vec<SettingsAction>, Vec<TreasuryAction>);
arguments!(Consent: ConsentMessageRequest);
arguments!(Http: HttpRequest);

/// The queries that take no argument.
impl Argument for () {
    type Decoded = ();
    const CLASS: ArgClass = ArgClass::Query;

    /// The cdk never reads the argument of a method that takes none, so neither does the
    /// guard: only its length counts.
    fn decode_within(_bytes: &[u8], _limits: DecodeLimits) -> Result<(), ArgRefusal> {
        Ok(())
    }
}

/// Why an argument was refused before its endpoint ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgRefusal {
    TooLong { bytes: usize, max: usize },
    NatOrInt,
    NotDecoded { reason: String },
}

impl fmt::Display for ArgRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong { bytes, max } => write!(
                f,
                "the argument has {bytes} bytes; this method takes at most {max}"
            ),
            Self::NatOrInt => write!(
                f,
                "the argument names a nat or an int, which this method never takes"
            ),
            Self::NotDecoded { reason } => write!(
                f,
                "the argument does not decode within this method's limits: {reason}"
            ),
        }
    }
}

/// The guard of every endpoint: refuses an argument that `decode` refuses, with its reason.
pub fn quota<A: Argument>() -> Result<(), String> {
    decode::<A>(&ic_cdk::api::msg_arg_data())
        .map(drop)
        .map_err(|refusal| refusal.to_string())
}

thread_local! {
    /// The argument `quota_kept` decoded, for its method to take. The cdk runs the method's
    /// decoder right after the guards, in the same message, so it never outlives the call.
    static KEPT: RefCell<Option<Box<dyn Any>>> = const { RefCell::new(None) };
}

/// `quota` for an endpoint whose decoder is `kept`: keeps the argument it decoded.
pub fn quota_kept<A>() -> Result<(), String>
where
    A: Argument<Decoded = (A,)> + 'static,
{
    keep::<A>(&ic_cdk::api::msg_arg_data())
}

/// Decodes `bytes` as `quota` does and keeps the argument for `kept`.
fn keep<A>(bytes: &[u8]) -> Result<(), String>
where
    A: Argument<Decoded = (A,)> + 'static,
{
    let (argument,) = decode::<A>(bytes).map_err(|refusal| refusal.to_string())?;
    KEPT.with(|kept| *kept.borrow_mut() = Some(Box::new(argument)));
    Ok(())
}

/// The `decode_with` of an endpoint guarded by `quota_kept`: the argument the guard kept.
/// Should none be kept, it decodes `bytes` as the guard does, and traps with the guard's
/// reason where the guard would refuse.
pub fn kept<A>(bytes: Vec<u8>) -> A
where
    A: Argument<Decoded = (A,)> + 'static,
{
    let kept = KEPT.with(|kept| kept.borrow_mut().take());
    if let Some(Ok(argument)) = kept.map(|kept| kept.downcast::<A>()) {
        return *argument;
    }
    match decode::<A>(&bytes) {
        Ok((argument,)) => argument,
        Err(refusal) => ic_cdk::trap(refusal.to_string()),
    }
}

/// Decodes `bytes` as `A`'s endpoint does, within the limits of `A`'s class: first the
/// length, then the argument itself.
pub fn decode<A: Argument>(bytes: &[u8]) -> Result<A::Decoded, ArgRefusal> {
    let limits = A::CLASS.limits();
    if bytes.len() > limits.max_bytes {
        return Err(ArgRefusal::TooLong {
            bytes: bytes.len(),
            max: limits.max_bytes,
        });
    }
    A::decode_within(bytes, limits)
}

#[cfg(test)]
mod tests;
