//! `canister_inspect_message`, the first filter on ingress. The IC runs it only for ingress
//! messages, never for calls from other canisters, so every rule here is also checked inside
//! the method; this only refuses a message early, before the DEX pays to execute it.
//!
//! Ingress always asks for the update route, which the DEX pays for. So the queries refuse
//! ingress: a person calls a query by the query route, which costs the DEX nothing. A
//! canister may still call a query, and pays for nothing either way. A `swap` passes the door
//! too (`limits::door`), which runs the swap without its ledger calls and refuses one that
//! would fail.
//!
//! A refused message traps here with a short reason that names the rule, so the caller learns
//! why. Nothing here writes state or awaits.

use std::fmt;

use candid::Principal;
use swapic_dex_core::ops::Commit;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{Config, EventId};

use super::door;
use crate::guards::{check_guardian, check_sns_governance};
use crate::state::read_state;

/// Ingress arguments longer than this are refused. Every valid argument is much shorter.
pub const MAX_INGRESS_ARG_BYTES: usize = 4 * 1024;

/// The most bytes of an unknown method's name a refusal repeats.
const MAX_NAME_SHOWN: usize = 64;

/// Who may send ingress to a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ingress {
    /// Every caller, the anonymous principal included: the consent message.
    Anyone,
    /// Every caller but the anonymous principal.
    Signed,
    /// A guardian key only.
    GuardianKey,
    /// The SNS governance principal only. SNS governance calls these methods from its own
    /// canister, never by ingress, and no key can sign an ingress message as a canister id:
    /// a canister id is not self-authenticating. So on the IC this rule refuses every ingress
    /// message. PocketIC lets a test send ingress as any principal, and the tests use that
    /// to stand in for the SNS.
    SnsGovernance,
    /// No ingress: a query, which a person calls by the query route.
    Query,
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
    ("safety_actions", Ingress::SnsGovernance),
    ("settings_actions", Ingress::SnsGovernance),
    ("treasury_actions", Ingress::SnsGovernance),
    ("validate_safety_actions", Ingress::SnsGovernance),
    ("validate_settings_actions", Ingress::SnsGovernance),
    ("validate_treasury_actions", Ingress::SnsGovernance),
    ("get_balances", Ingress::Query),
    ("get_config", Ingress::Query),
    ("get_event_bytes", Ingress::Query),
    ("get_events", Ingress::Query),
    ("get_pool", Ingress::Query),
    ("get_pools", Ingress::Query),
    ("get_position", Ingress::Query),
    ("get_positions", Ingress::Query),
    ("get_ticks", Ingress::Query),
    ("get_tokens", Ingress::Query),
    ("get_transfer", Ingress::Query),
    ("get_transfers", Ingress::Query),
    ("icrc10_supported_standards", Ingress::Query),
    ("quote", Ingress::Query),
    ("quote_many", Ingress::Query),
];

/// The queries the candid interface does not list.
pub const HIDDEN_QUERIES: [&str; 2] = ["http_request", "__get_candid_interface_tmp_hack"];

/// The methods only integration test builds have, with their rules: the rule of each one's
/// guard, and no ingress for a query. `debug_replace_config_bytes` must run while the stored
/// config does not decode, so this reads no config for it; its guard takes only a
/// controller.
#[cfg(feature = "inttest")]
const DEBUG_METHODS: [(&str, Ingress); 10] = [
    ("debug_approve_token", Ingress::SnsGovernance),
    ("debug_custody", Ingress::Query),
    ("debug_fill_ticks", Ingress::SnsGovernance),
    ("debug_replace_config_bytes", Ingress::Signed),
    ("debug_set_door_budget", Ingress::SnsGovernance),
    ("debug_set_paused", Ingress::SnsGovernance),
    ("debug_set_token_paused", Ingress::SnsGovernance),
    ("debug_state_dump", Ingress::Query),
    ("lose_next_ledger_reply", Ingress::SnsGovernance),
    ("trap_after_next_ledger_call", Ingress::SnsGovernance),
];

#[cfg(not(feature = "inttest"))]
const DEBUG_METHODS: [(&str, Ingress); 0] = [];

/// The method's name as the table spells it, and its rule; `None` for a method the DEX does
/// not have.
pub fn rule(method: &str) -> Option<(&'static str, Ingress)> {
    let hidden = HIDDEN_QUERIES.map(|name| (name, Ingress::Query));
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
    QueryOnly {
        method: &'static str,
    },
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
            Self::QueryOnly { method } => write!(
                f,
                "{method} is a query: call it by a query call, which the DEX takes from anyone; \
                 the DEX refuses it as an update"
            ),
        }
    }
}

/// The refusal of an ingress message to `method` from `caller` with an argument of
/// `arg_bytes` bytes, or `None` to accept it. `config` is read only for the rules that name
/// a key: `guardian_pause` and the governance methods.
pub fn refusal(
    method: &str,
    caller: Principal,
    arg_bytes: usize,
    config: impl FnOnce() -> Config,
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
        Ingress::Signed if caller == Principal::anonymous() => {
            Some(IngressRefusal::Anonymous { method })
        }
        Ingress::Signed => None,
        Ingress::GuardianKey => check_guardian(caller, &config())
            .err()
            .map(|_| IngressRefusal::NotGuardian),
        Ingress::SnsGovernance => check_sns_governance(caller, &config())
            .err()
            .map(|_| IngressRefusal::GovernanceOnly { method }),
        Ingress::Query => Some(IngressRefusal::QueryOnly { method }),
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
    let arg = ic_cdk::api::msg_arg_data();
    let config = || read_state(|state| state.store.config());
    if let Some(refusal) = refusal(&method, caller, arg.len(), config) {
        ic_cdk::trap(refusal.to_string());
    }
    if method == "swap" {
        #[cfg(feature = "inttest")]
        crate::inttest::record_check(0);
        let dex = ic_cdk::api::canister_self();
        let refused = read_state(|state| {
            let commit = Commit {
                now: ic_cdk::api::time(),
                event: EventId(state.log.len()),
            };
            door::refusal(&state.store, caller, dex, commit, &arg, door_meter)
        });
        if let Some(refusal) = refused {
            ic_cdk::trap(door_reason(&refusal));
        }
    }
    ic_cdk::api::accept_message();
}

/// The door's meter: whether the message has run fewer instructions than the door's budget.
/// The count only grows, so once it says stop it keeps saying so.
fn door_meter() -> bool {
    let ran = ic_cdk::api::instruction_counter();
    #[cfg(feature = "inttest")]
    crate::inttest::record_check(ran);
    ran < door_budget()
}

#[cfg(not(feature = "inttest"))]
fn door_budget() -> u64 {
    door::DOOR_BUDGET
}

/// In integration builds a test may lower the budget (`debug_set_door_budget`).
#[cfg(feature = "inttest")]
fn door_budget() -> u64 {
    crate::inttest::door_budget()
}

/// The reason a door refusal traps with.
#[cfg(not(feature = "inttest"))]
fn door_reason(refusal: &door::DoorRefusal) -> String {
    refusal.to_string()
}

/// The reason a door refusal traps with, and in integration test builds the instructions the
/// door ran and the count at its meter's last ask, which no other way shows:
/// `canister_inspect_message` costs the DEX nothing.
#[cfg(feature = "inttest")]
fn door_reason(refusal: &door::DoorRefusal) -> String {
    let ran = ic_cdk::api::instruction_counter();
    let checked = crate::inttest::last_check();
    format!("{refusal} [the door ran {ran} instructions, {checked} at its last step check]")
}

#[cfg(test)]
mod tests;
