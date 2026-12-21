use std::path::Path;

use candid::Principal;
use candid_parser::utils::{service_equal, CandidSource};
use swapic_dex_core::types::Config;

use super::check_controller;
use crate::guards::check_sns_governance;
use crate::testing::{user, DEX, GOVERNANCE, GUARDIANS};

/// The guard of every endpoint here but one.
const GOVERNANCE_GUARD: &str = "crate::guards::caller_is_sns_governance";

/// The guard of the endpoint that must run while the stored config does not decode.
const CONTROLLER_GUARD: &str = "super::caller_is_controller";
const CONTROLLER_ONLY: &str = "debug_replace_config_bytes";

/// The endpoints of an integration build, in name order.
const ENDPOINTS: [&str; 10] = [
    "debug_approve_token",
    "debug_custody",
    "debug_fill_ticks",
    "debug_replace_config_bytes",
    "debug_set_door_budget",
    "debug_set_paused",
    "debug_set_token_paused",
    "debug_state_dump",
    "lose_next_ledger_reply",
    "trap_after_next_ledger_call",
];

/// SNS root, which controls the DEX on the IC.
const ROOT: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0xD0, 0, 3, 1, 1]);

/// Every endpoint of the inttest module as its source declares it: the name of the function
/// after each `#[update` or `#[query` line, with that line.
fn declared_endpoints() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/inttest");
    let mut endpoints = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap() == "tests.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = source.lines().collect();
        for pair in lines.windows(2) {
            if pair[0].starts_with("#[update") || pair[0].starts_with("#[query") {
                let name = pair[1]
                    .strip_prefix("fn ")
                    .and_then(|rest| rest.split('(').next())
                    .unwrap_or_else(|| panic!("no fn after {} in {path:?}", pair[0]));
                endpoints.push((name.to_string(), pair[0].to_string()));
            }
        }
    }
    endpoints.sort();
    endpoints
}

fn config() -> Config {
    Config {
        sns_governance: GOVERNANCE,
        guardians: GUARDIANS.to_vec(),
        ..Config::default()
    }
}

/// Callers that are neither SNS governance nor SNS root.
fn strangers() -> [Principal; 5] {
    [
        Principal::anonymous(),
        user(1),
        GUARDIANS[0],
        DEX,
        Principal::management_canister(),
    ]
}

/// Every endpoint is hidden and has the guard of its caller: SNS governance, or for
/// `debug_replace_config_bytes` a controller.
#[test]
fn fix_inttest_debug_methods_refuse_other_callers() {
    let endpoints = declared_endpoints();
    let names: Vec<&str> = endpoints.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ENDPOINTS);
    for (name, attribute) in &endpoints {
        let kind = if attribute.starts_with("#[query") {
            "query"
        } else {
            "update"
        };
        let guard = if name == CONTROLLER_ONLY {
            CONTROLLER_GUARD
        } else {
            GOVERNANCE_GUARD
        };
        assert_eq!(
            *attribute,
            format!("#[{kind}(hidden = true, guard = \"{guard}\")]"),
            "{name}"
        );
    }
}

/// The SNS governance guard refuses every other caller, SNS root included.
#[test]
fn fix_inttest_debug_methods_refuse_other_callers_than_sns_governance() {
    assert_eq!(check_sns_governance(GOVERNANCE, &config()), Ok(()));
    for caller in strangers().into_iter().chain([ROOT]) {
        assert_eq!(
            check_sns_governance(caller, &config()),
            Err(format!(
                "only SNS governance ({GOVERNANCE}) may call this method"
            )),
            "{caller}"
        );
    }
}

/// The controller guard refuses every caller that does not control the DEX, SNS governance
/// included.
#[test]
fn fix_inttest_debug_methods_refuse_other_callers_than_a_controller() {
    assert_eq!(check_controller(ROOT, true), Ok(()));
    for caller in strangers().into_iter().chain([GOVERNANCE]) {
        assert_eq!(
            check_controller(caller, false),
            Err(format!(
                "only a controller of the DEX may call this method, and {caller} is not one"
            )),
        );
    }
}

/// An integration build exports the release interface: the committed `can.did`, which the
/// release build's own test checks, and none of the test hooks.
#[test]
fn fix_can_did_has_no_inttest_methods() {
    let exported = crate::__export_service();
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/can.did");
    let result = service_equal(
        CandidSource::Text(&exported),
        CandidSource::File(&committed),
    );
    assert!(result.is_ok(), "the inttest interface differs: {result:?}");
    for name in ENDPOINTS {
        assert!(!exported.contains(name), "can.did names {name}");
    }
    assert!(!exported.contains("Debug"), "can.did names a debug type");
}
