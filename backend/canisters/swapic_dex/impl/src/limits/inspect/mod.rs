//! `canister_inspect_message`, the first filter on ingress. The IC runs it only for ingress
//! messages, never for calls from other canisters, so every rule here is also checked inside
//! the method; this only refuses a message early, before the DEX pays to execute it.
//!
//! A refused message traps here with a short reason that names the rule, so the caller learns
//! why. Nothing here writes state or awaits.

use std::fmt;

use candid::Principal;
use swapic_dex_core::store::Store;

use crate::guards::check_guardian;
use crate::state::read_state;

/// Ingress arguments longer than this are refused. Every valid argument is much shorter.
pub const MAX_INGRESS_ARG_BYTES: usize = 4 * 1024;

/// The most bytes of an unknown method's name a refusal repeats.
const MAX_NAME_SHOWN: usize = 64;

/// Who may send ingress to a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ingress {
    /// Every caller, the anonymous principal included: the queries, which also run as
    /// updates, and the consent message.
    Anyone,
    /// Every caller but the anonymous principal.
    Signed,
    /// A guardian key only.
    GuardianKey,
    /// No one: only SNS governance calls the method, from its own canister.
    Never,
}

/// Every method of the candid interface with its ingress rule.
pub const METHODS: [(&str, Ingress); 31] = [
    ("add_liquidity", Ingress::Signed),
    ("collect_fees", Ingress::Signed),
    ("create_pool", Ingress::Signed),
    ("deposit", Ingress::Signed),
    ("open_position", Ingress::Signed),
    ("remove_liquidity", Ingress::Signed),
    ("swap", Ingress::Signed),
    ("withdraw", Ingress::Signed),
    ("guardian_pause", Ingress::GuardianKey),
    ("icrc21_canister_call_consent_message", Ingress::Anyone),
    ("safety_actions", Ingress::Never),
    ("settings_actions", Ingress::Never),
    ("treasury_actions", Ingress::Never),
    ("validate_safety_actions", Ingress::Never),
    ("validate_settings_actions", Ingress::Never),
    ("validate_treasury_actions", Ingress::Never),
    ("get_balances", Ingress::Anyone),
    ("get_config", Ingress::Anyone),
    ("get_event_bytes", Ingress::Anyone),
    ("get_events", Ingress::Anyone),
    ("get_pool", Ingress::Anyone),
    ("get_pools", Ingress::Anyone),
    ("get_position", Ingress::Anyone),
    ("get_positions", Ingress::Anyone),
    ("get_ticks", Ingress::Anyone),
    ("get_tokens", Ingress::Anyone),
    ("get_transfer", Ingress::Anyone),
    ("get_transfers", Ingress::Anyone),
    ("icrc10_supported_standards", Ingress::Anyone),
    ("quote", Ingress::Anyone),
    ("quote_many", Ingress::Anyone),
];

/// The queries the candid interface does not list.
pub const HIDDEN_QUERIES: [&str; 2] = ["http_request", "__get_candid_interface_tmp_hack"];

/// The methods only integration test builds have, with their rules.
#[cfg(feature = "inttest")]
const DEBUG_METHODS: [(&str, Ingress); 8] = [
    ("debug_approve_token", Ingress::Signed),
    ("debug_custody", Ingress::Anyone),
    ("debug_replace_config_bytes", Ingress::Signed),
    ("debug_set_paused", Ingress::Signed),
    ("debug_set_token_paused", Ingress::Signed),
    ("debug_state_dump", Ingress::Anyone),
    ("lose_next_ledger_reply", Ingress::Signed),
    ("trap_after_next_ledger_call", Ingress::Signed),
];

#[cfg(not(feature = "inttest"))]
const DEBUG_METHODS: [(&str, Ingress); 0] = [];

/// The method's name as the table spells it, and its rule; `None` for a method the DEX does
/// not have.
pub fn rule(method: &str) -> Option<(&'static str, Ingress)> {
    let hidden = HIDDEN_QUERIES.map(|name| (name, Ingress::Anyone));
    METHODS
        .iter()
        .chain(&hidden)
        .chain(&DEBUG_METHODS)
        .find(|(name, _)| *name == method)
        .copied()
}

/// Why `canister_inspect_message` refuses an ingress message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngressRefusal {
    /// The name as the caller sent it, cut to `MAX_NAME_SHOWN` bytes.
    UnknownMethod {
        shown: String,
    },
    ArgumentTooLong {
        method: &'static str,
        bytes: usize,
    },
    GovernanceOnly {
        method: &'static str,
    },
    Anonymous {
        method: &'static str,
    },
    NotGuardian,
}

impl fmt::Display for IngressRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownMethod { shown } => write!(f, "the DEX has no method {shown:?}"),
            Self::ArgumentTooLong { method, bytes } => write!(
                f,
                "{method}: the argument has {bytes} bytes; ingress arguments have at most \
                 {MAX_INGRESS_ARG_BYTES}"
            ),
            Self::GovernanceOnly { method } => write!(
                f,
                "{method}: only SNS governance calls this method, never by ingress"
            ),
            Self::Anonymous { method } => write!(f, "anonymous callers cannot call {method}"),
            Self::NotGuardian => write!(f, "guardian_pause: the caller is not a guardian key"),
        }
    }
}

/// The refusal of an ingress message to `method` from `caller` with an argument of
/// `arg_bytes` bytes, or `None` to accept it. `is_guardian` is asked only about a call to
/// `guardian_pause`.
pub fn refusal(
    method: &str,
    caller: Principal,
    arg_bytes: usize,
    is_guardian: impl FnOnce(Principal) -> bool,
) -> Option<IngressRefusal> {
    let Some((method, ingress)) = rule(method) else {
        return Some(IngressRefusal::UnknownMethod {
            shown: shown_name(method),
        });
    };
    if arg_bytes > MAX_INGRESS_ARG_BYTES {
        return Some(IngressRefusal::ArgumentTooLong {
            method,
            bytes: arg_bytes,
        });
    }
    match ingress {
        Ingress::Anyone => None,
        Ingress::Never => Some(IngressRefusal::GovernanceOnly { method }),
        Ingress::Signed if caller == Principal::anonymous() => {
            Some(IngressRefusal::Anonymous { method })
        }
        Ingress::Signed => None,
        Ingress::GuardianKey if is_guardian(caller) => None,
        Ingress::GuardianKey => Some(IngressRefusal::NotGuardian),
    }
}

/// At most `MAX_NAME_SHOWN` bytes of `name`, cut between two characters.
pub(crate) fn shown_name(name: &str) -> String {
    let end = name.floor_char_boundary(MAX_NAME_SHOWN);
    name.get(..end).unwrap_or_default().to_string()
}

#[ic_cdk::inspect_message]
fn inspect_message() {
    let method = ic_cdk::api::msg_method_name();
    let caller = ic_cdk::api::msg_caller();
    let arg_bytes = ic_cdk::api::msg_arg_data().len();
    let is_guardian =
        |caller| read_state(|state| check_guardian(caller, &state.store.config()).is_ok());
    match refusal(&method, caller, arg_bytes, is_guardian) {
        None => ic_cdk::api::accept_message(),
        Some(refusal) => ic_cdk::trap(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests;
