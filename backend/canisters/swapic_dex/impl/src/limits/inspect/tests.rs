use std::path::Path;

use candid::types::FuncMode;
use candid_parser::utils::CandidSource;

use super::*;
use crate::testing::{user, GOVERNANCE, GUARDIANS};

/// The config the rules read: the SNS governance and the guardian keys of the tests.
fn config() -> Config {
    Config {
        sns_governance: GOVERNANCE,
        guardians: GUARDIANS.to_vec(),
        ..Config::default()
    }
}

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

fn refused(method: &str, caller: Principal, arg_bytes: usize) -> Option<IngressRefusal> {
    refusal(method, caller, arg_bytes, config)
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
        assert_eq!(ingress == Ingress::Query, *query, "{name}");
        let open = name == "icrc21_canister_call_consent_message";
        assert_eq!(ingress == Ingress::Anyone, open, "{name}");
    }
}

/// Ingress asks for the update route, which the DEX pays for: every query refuses it, the
/// hidden ones too, whoever sends it.
#[test]
fn queries_called_as_updates_are_refused() {
    let queries = interface()
        .into_iter()
        .filter(|(_, query)| *query)
        .map(|(name, _)| name);
    let hidden = HIDDEN_QUERIES.map(str::to_string);
    for query in queries.chain(hidden) {
        for caller in [Principal::anonymous(), user(1), GOVERNANCE, GUARDIANS[0]] {
            let (method, _) = rule(&query).unwrap();
            assert_eq!(
                refused(&query, caller, 0),
                Some(IngressRefusal::QueryOnly { method }),
                "{query}"
            );
        }
    }
    assert_eq!(
        reason("quote_many", user(1), 0),
        "quote_many is a query: call it by a query call, which the DEX takes from anyone; the \
         DEX refuses it as an update"
    );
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

/// SNS governance never sends ingress, and no key can sign as its canister id, so on the IC
/// the governance methods get no ingress at all. Only a test can send ingress as SNS
/// governance, to stand in for it.
#[test]
fn the_validators_and_executors_take_ingress_only_as_sns_governance() {
    let governance = names(Ingress::SnsGovernance);
    assert_eq!(
        governance,
        [
            "safety_actions",
            "settings_actions",
            "treasury_actions",
            "validate_safety_actions",
            "validate_settings_actions",
            "validate_treasury_actions"
        ]
    );
    for method in governance {
        assert_eq!(refused(method, GOVERNANCE, 0), None, "{method}");
        for caller in [GUARDIANS[0], user(1), Principal::anonymous()] {
            assert_eq!(
                refused(method, caller, 0),
                Some(IngressRefusal::GovernanceOnly { method })
            );
        }
    }
    assert_eq!(
        reason("validate_safety_actions", user(1), 0),
        "validate_safety_actions: only SNS governance calls this method, never by ingress"
    );
}

#[test]
fn guardian_pause_needs_a_guardian_key() {
    for guardian in GUARDIANS {
        assert_eq!(refused("guardian_pause", guardian, 0), None);
    }
    for caller in [user(1), GOVERNANCE, Principal::anonymous()] {
        assert_eq!(
            refused("guardian_pause", caller, 0),
            Some(IngressRefusal::NotGuardian)
        );
    }
    assert_eq!(
        reason("guardian_pause", user(1), 0),
        "guardian_pause: the caller is not a guardian key"
    );
}

#[test]
fn the_config_is_read_only_by_the_rules_that_name_a_key() {
    let all = METHODS.iter().map(|(name, _)| *name).chain(HIDDEN_QUERIES);
    for method in all {
        let names_a_key = matches!(
            rule(method),
            Some((_, Ingress::GuardianKey | Ingress::SnsGovernance))
        );
        let read = std::cell::Cell::new(false);
        let _ = refusal(method, user(1), 0, || {
            read.set(true);
            config()
        });
        assert_eq!(read.get(), names_a_key, "{method}");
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
    // The timer library's method is exported, and only the DEX itself may call it.
    let timer_executor = "<ic-cdk internal> timer_executor";
    for method in old_dex.into_iter().chain([
        "",
        "Swap",
        "swap ",
        "canister_inspect_message",
        timer_executor,
    ]) {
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
        assert_eq!(
            refused(method, GUARDIANS[0], 4_097),
            Some(IngressRefusal::ArgumentTooLong {
                method,
                bytes: 4_097
            })
        );
        let accepted = refused(method, GUARDIANS[0], 4_096);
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

/// In inttest builds the debug methods take ingress from SNS governance only, and
/// `debug_replace_config_bytes` from any signed caller, without reading the config. The two
/// that are queries take no ingress.
#[cfg(feature = "inttest")]
#[test]
fn the_debug_methods_take_ingress_only_from_their_caller_in_inttest_builds() {
    for (method, ingress) in DEBUG_METHODS {
        if method == "debug_replace_config_bytes" {
            assert_eq!(ingress, Ingress::Signed);
            continue;
        }
        if ["debug_custody", "debug_state_dump"].contains(&method) {
            for caller in [GOVERNANCE, Principal::anonymous(), user(1), GUARDIANS[0]] {
                assert_eq!(
                    refused(method, caller, 0),
                    Some(IngressRefusal::QueryOnly { method }),
                    "{method}"
                );
            }
            continue;
        }
        assert_eq!(refused(method, GOVERNANCE, 0), None, "{method}");
        for caller in [Principal::anonymous(), user(1), GUARDIANS[0]] {
            assert_eq!(
                refused(method, caller, 0),
                Some(IngressRefusal::GovernanceOnly { method }),
                "{method}"
            );
        }
    }
    let undecodable = || -> Config { panic!("the config was read") };
    let method = "debug_replace_config_bytes";
    assert_eq!(refusal(method, user(1), 0, undecodable), None);
    assert_eq!(
        refusal(method, Principal::anonymous(), 0, undecodable),
        Some(IngressRefusal::Anonymous { method })
    );
}
