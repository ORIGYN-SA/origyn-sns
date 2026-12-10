use candid::Principal;
use swapic_dex_core::types::Config;

use super::*;
use crate::testkit;

fn config() -> Config {
    testkit::config()
}

#[test]
fn reads_the_install_argument_of_a_proposal() {
    let args = parse(&testkit::init_text(testkit::TEST_LIMITS)).unwrap();
    assert_eq!(args.commit_hash, "abc123");
    assert_eq!(args.sns_governance, testkit::governance());
    assert_eq!(args.limits.unwrap().max_page_size, 2);
}

#[test]
fn the_test_install_matches_its_argument() {
    let check = check(
        &parse(&testkit::init_text(testkit::TEST_LIMITS)).unwrap(),
        &config(),
    );
    assert!(check.passed());
    assert_eq!(check.default_limits, None);
    assert_eq!(
        check.lines(),
        vec!["init argument: the config of the install event (event 0) matches it".to_owned()]
    );
}

#[test]
fn each_field_that_differs_is_named_with_both_values() {
    let mut args = parse(&testkit::init_text(testkit::TEST_LIMITS)).unwrap();
    args.test_mode = true;
    args.commit_hash = "other".to_owned();
    args.guardians.push(Principal::anonymous());
    args.limits.as_mut().unwrap().settle_batch = 21;
    let check = check(&args, &config());
    assert!(!check.passed());
    let fields: Vec<&str> = check
        .mismatches
        .iter()
        .map(|mismatch| mismatch.field.as_str())
        .collect();
    assert_eq!(
        fields,
        vec![
            "test_mode",
            "commit_hash",
            "guardians",
            "limits.settle_batch"
        ]
    );
    assert_eq!(
        check.lines()[1],
        "init argument: commit_hash: argument \"other\", installed \"abc123\": FAILED"
    );
}

#[test]
fn limits_left_to_the_defaults_are_shown_and_not_compared() {
    let check = check(&parse(&testkit::init_text("null")).unwrap(), &config());
    assert!(check.passed());
    let lines = check.lines();
    assert_eq!(lines.len(), 2);
    assert!(lines[1].starts_with(
        "init argument: it leaves the limits to the DEX's defaults; the DEX installed [limits.max_swap_steps = 4000, "
    ));
}

#[test]
fn refuses_text_that_is_not_candid() {
    let error = parse("(variant {").unwrap_err();
    assert!(matches!(error, InitArgError::Parse(_)));
    assert!(error
        .to_string()
        .starts_with("the install argument is not candid text: "));
}

#[test]
fn refuses_values_of_another_type() {
    let error = parse("(record { test_mode = false })").unwrap_err();
    assert!(matches!(error, InitArgError::Type(_)));
    assert!(error
        .to_string()
        .starts_with("the install argument is not (variant { Init = record { ... } }): "));
}

#[test]
fn refuses_an_upgrade_argument() {
    let text = r#"(variant { Upgrade = record {
        version = record { major = 1 : nat32; minor = 0 : nat32; patch = 0 : nat32 };
        commit_hash = "x";
        resolve_transfers = null;
    } })"#;
    assert_eq!(parse(text), Err(InitArgError::NotInit));
    assert_eq!(
        InitArgError::NotInit.to_string(),
        "the argument is an upgrade argument, not (variant { Init = record { ... } })"
    );
}

#[test]
fn an_interface_without_an_install_argument_is_refused() {
    let error = parse_with("service : { f : () -> () }", "()").unwrap_err();
    assert_eq!(
        error,
        InitArgError::Interface("the service has no install argument".to_owned())
    );
    assert_eq!(
        error.to_string(),
        "the DEX's candid interface does not load: the service has no install argument"
    );
}
