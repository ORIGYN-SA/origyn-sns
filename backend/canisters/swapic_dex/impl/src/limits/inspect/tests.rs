use std::path::Path;

use candid::types::FuncMode;
use candid_parser::utils::CandidSource;

use super::*;
use crate::testing::{user, GOVERNANCE, GUARDIANS};

/// Every method of the committed can.did, and whether it is a query.
fn interface() -> Vec<(String, bool)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/can.did");
    let (env, actor) = CandidSource::File(&path).load().unwrap();
    let actor = actor.unwrap();
    env.as_service(&actor)
        .unwrap()
        .iter()
        .map(|(name, method)| {
            let modes = &env.as_func(method).unwrap().modes;
            (name.clone(), modes.contains(&FuncMode::Query))
        })
        .collect()
}

fn names(ingress: Ingress) -> Vec<&'static str> {
    METHODS
        .iter()
        .filter(|(_, rule)| *rule == ingress)
        .map(|(name, _)| *name)
        .collect()
}

/// A refusal for a caller that is no guardian key.
fn refused(method: &str, caller: Principal, arg_bytes: usize) -> Option<IngressRefusal> {
    refusal(method, caller, arg_bytes, |_| false)
}

/// The refusal's text, as the trap shows it.
fn reason(method: &str, caller: Principal, arg_bytes: usize) -> String {
    refused(method, caller, arg_bytes).unwrap().to_string()
}

#[test]
fn every_method_of_the_interface_has_its_ingress_rule() {
    let interface = interface();
    let mut listed: Vec<&str> = interface.iter().map(|(name, _)| name.as_str()).collect();
    let mut ruled: Vec<&str> = METHODS.iter().map(|(name, _)| *name).collect();
    listed.sort_unstable();
    ruled.sort_unstable();
    assert_eq!(listed, ruled);
    for (name, query) in &interface {
        let (_, ingress) = rule(name).unwrap();
        let open = *query || name == "icrc21_canister_call_consent_message";
        assert_eq!(ingress == Ingress::Anyone, open, "{name}");
    }
}

#[test]
fn queries_called_as_updates_stay_open_to_everyone() {
    let queries = interface()
        .into_iter()
        .filter(|(_, query)| *query)
        .map(|(name, _)| name);
    let hidden = HIDDEN_QUERIES.map(str::to_string);
    for query in queries.chain(hidden) {
        for caller in [Principal::anonymous(), user(1), GOVERNANCE] {
            assert_eq!(refused(&query, caller, 0), None, "{query}");
        }
    }
}

#[test]
fn anonymous_callers_of_update_methods_are_refused() {
    let signed = names(Ingress::Signed);
    assert_eq!(
        signed,
        [
            "add_liquidity",
            "collect_fees",
            "create_pool",
            "deposit",
            "open_position",
            "remove_liquidity",
            "swap",
            "withdraw"
        ]
    );
    for method in signed {
        assert_eq!(
            refused(method, Principal::anonymous(), 0),
            Some(IngressRefusal::Anonymous { method })
        );
        assert_eq!(refused(method, user(1), 0), None);
    }
    assert_eq!(
        reason("create_pool", Principal::anonymous(), 0),
        "anonymous callers cannot call create_pool"
    );
}

#[test]
fn the_consent_message_is_open_to_anonymous_callers() {
    let method = "icrc21_canister_call_consent_message";
    assert_eq!(refused(method, Principal::anonymous(), 0), None);
    assert_eq!(refused(method, user(1), 0), None);
}

#[test]
fn the_validators_and_executors_refuse_all_ingress() {
    let never = names(Ingress::Never);
    assert_eq!(
        never,
        [
            "safety_actions",
            "settings_actions",
            "treasury_actions",
            "validate_safety_actions",
            "validate_settings_actions",
            "validate_treasury_actions"
        ]
    );
    for method in never {
        for caller in [GOVERNANCE, GUARDIANS[0], user(1), Principal::anonymous()] {
            assert_eq!(
                refusal(method, caller, 0, |_| true),
                Some(IngressRefusal::GovernanceOnly { method })
            );
        }
    }
    assert_eq!(
        reason("validate_safety_actions", GOVERNANCE, 0),
        "validate_safety_actions: only SNS governance calls this method, never by ingress"
    );
}

#[test]
fn guardian_pause_needs_a_guardian_key() {
    let is_guardian = |caller| GUARDIANS.contains(&caller);
    for guardian in GUARDIANS {
        assert_eq!(refusal("guardian_pause", guardian, 0, is_guardian), None);
    }
    for caller in [user(1), GOVERNANCE, Principal::anonymous()] {
        assert_eq!(
            refusal("guardian_pause", caller, 0, is_guardian),
            Some(IngressRefusal::NotGuardian)
        );
    }
    assert_eq!(
        reason("guardian_pause", user(1), 0),
        "guardian_pause: the caller is not a guardian key"
    );
}

#[test]
fn the_guardian_keys_are_read_only_for_guardian_pause() {
    let all = METHODS.iter().map(|(name, _)| *name).chain(HIDDEN_QUERIES);
    for method in all.filter(|name| *name != "guardian_pause") {
        let asked = |_| panic!("{method} asked for the guardian keys");
        let _ = refusal(method, user(1), 0, asked);
    }
}

#[test]
fn unknown_methods_are_refused() {
    let old_dex = [
        "cross_chain_swap",
        "minter_order",
        "get_crosschain_swap_status",
        "update_minters",
        "remove_minter",
        "get_minters",
        "admin_rescue_unassigned",
        "mint_position",
        "increase_liquidity",
        "decrease_liquidity",
        "burn",
        "multi_quote",
        "user_balance",
        "user_balances",
    ];
    for method in old_dex
        .into_iter()
        .chain(["", "Swap", "swap ", "canister_inspect_message"])
    {
        assert_eq!(
            refused(method, user(1), 0),
            Some(IngressRefusal::UnknownMethod {
                shown: method.to_string()
            })
        );
    }
    assert_eq!(
        reason("cross_chain_swap", user(1), 0),
        "the DEX has no method \"cross_chain_swap\""
    );
    assert_eq!(
        reason("a\nb\u{202e}", user(1), 0),
        "the DEX has no method \"a\\nb\\u{202e}\""
    );
}

#[test]
fn a_long_unknown_name_is_cut_between_two_characters() {
    let long = "x".repeat(100);
    assert_eq!(
        refused(&long, user(1), 0),
        Some(IngressRefusal::UnknownMethod {
            shown: "x".repeat(64)
        })
    );
    let wide = format!("{}é", "x".repeat(63));
    assert_eq!(
        refused(&wide, user(1), 0),
        Some(IngressRefusal::UnknownMethod {
            shown: "x".repeat(63)
        })
    );
}

#[test]
fn arguments_over_4_kb_are_refused() {
    assert_eq!(MAX_INGRESS_ARG_BYTES, 4_096);
    let all = METHODS.iter().map(|(name, _)| *name).chain(HIDDEN_QUERIES);
    for method in all {
        let is_guardian = |_| true;
        assert_eq!(
            refusal(method, user(1), 4_097, is_guardian),
            Some(IngressRefusal::ArgumentTooLong {
                method,
                bytes: 4_097
            })
        );
        let accepted = refusal(method, user(1), 4_096, is_guardian);
        assert!(
            !matches!(accepted, Some(IngressRefusal::ArgumentTooLong { .. })),
            "{method}"
        );
    }
    assert_eq!(
        reason("swap", user(1), 5_000),
        "swap: the argument has 5000 bytes; ingress arguments have at most 4096"
    );
}

#[test]
fn an_unknown_method_is_refused_before_its_argument_length() {
    assert!(matches!(
        refused("burn", user(1), 10_000),
        Some(IngressRefusal::UnknownMethod { .. })
    ));
}

#[cfg(not(feature = "inttest"))]
#[test]
fn the_debug_methods_do_not_exist_in_release_builds() {
    for method in [
        "debug_state_dump",
        "debug_set_paused",
        "lose_next_ledger_reply",
    ] {
        assert!(rule(method).is_none(), "{method}");
    }
}

#[cfg(feature = "inttest")]
#[test]
fn the_debug_methods_stay_callable_in_inttest_builds() {
    for (method, _) in DEBUG_METHODS {
        assert_eq!(refused(method, user(1), 0), None, "{method}");
    }
    assert_eq!(refused("debug_state_dump", Principal::anonymous(), 0), None);
    assert_eq!(refused("debug_custody", Principal::anonymous(), 0), None);
}
