//! What a caller may send: the decode limits of every endpoint's argument, and
//! `canister_inspect_message` for ingress.
//!
//! Every endpoint names `quota::<Args>` as a guard. The cdk runs guards before it decodes the
//! argument, so the guard sees the bytes first: it refuses an argument longer than its class
//! allows, then decodes it under the class's decoding and skipping quotas. A huge nat or a
//! deep nesting is refused there, with a reason and without a trap. The cdk's own decode,
//! which sets no decoding quota, then only sees an argument that already decoded within the
//! quotas, so decoding twice costs at most twice the bounded work.
//!
//! Each limit is twice what the largest valid argument of its class needs; `tests.rs`
//! measures them. A skipped value costs fifty times its size on the decoding quota, so
//! skipping stops at a fiftieth of the decoding quota, far below the cdk's own skipping quota
//! of 10,000: the cdk's decode never traps on an argument the guard let through.

pub mod inspect;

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

/// The decode limits of one class of methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeLimits {
    /// The longest argument in bytes, checked before any decoding.
    pub max_bytes: usize,
    /// Candid's decoding quota: all the work the decoder may do.
    pub decoding_quota: usize,
    /// Candid's skipping quota: the work it may spend on values the type does not name.
    pub skipping_quota: usize,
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
    /// The limits of the class: twice the bytes and twice the decoding cost of its largest
    /// valid argument, as `tests.rs` measures them.
    pub const fn limits(self) -> DecodeLimits {
        match self {
            // A four-hop swap from a wallet subaccount to another account's wallet.
            Self::User => twice(402, 1_591),
            // Every switch and a hundred tokens.
            Self::GuardianPause => twice(1_366, 4_783),
            // A four-hop quote.
            Self::Query => twice(172, 702),
            // Twenty four-hop routes, the most quote_many prices.
            Self::QuoteMany => twice(2_018, 8_390),
            // Twenty actions: CollectProtocolFees for the bytes, SetLimits for the cost.
            Self::Governance => twice(2_016, 7_842),
            // A request whose argument is as long as a user call's limit.
            Self::Consent => twice(986, 3_761),
            // A 1 KiB url with 24 headers of 256 bytes.
            Self::Http => twice(7_293, 7_703),
        }
    }
}

/// Limits of twice `bytes` and twice `cost`.
const fn twice(bytes: usize, cost: usize) -> DecodeLimits {
    DecodeLimits {
        max_bytes: bytes * 2,
        decoding_quota: cost * 2,
        skipping_quota: cost * 2,
    }
}

/// An endpoint's argument: what the endpoint decodes, and the class whose limits apply.
pub trait Argument {
    /// The argument list as the endpoint decodes it: `(Self,)` for one argument, `()` for
    /// none.
    type Decoded: for<'a> ArgumentDecoder<'a>;
    const CLASS: ArgClass;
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
}

/// Why an argument was refused before its endpoint ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgRefusal {
    TooLong { bytes: usize, max: usize },
    NotDecoded { reason: String },
}

impl fmt::Display for ArgRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong { bytes, max } => write!(
                f,
                "the argument has {bytes} bytes; this method takes at most {max}"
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

/// Decodes `bytes` as `A`'s endpoint does, within the limits of `A`'s class: first the
/// length, then candid under the quotas.
pub fn decode<A: Argument>(bytes: &[u8]) -> Result<A::Decoded, ArgRefusal> {
    let limits = A::CLASS.limits();
    if bytes.len() > limits.max_bytes {
        return Err(ArgRefusal::TooLong {
            bytes: bytes.len(),
            max: limits.max_bytes,
        });
    }
    decode_args_with_config(bytes, &limits.config()).map_err(|error| ArgRefusal::NotDecoded {
        reason: format!("{error:#}"),
    })
}

#[cfg(test)]
mod tests;
