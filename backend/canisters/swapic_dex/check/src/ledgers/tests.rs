use super::*;
use crate::source::CanisterInfo;
use crate::testkit::{hash, ledger, user, FakeSource};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn outcome_with(source: &FakeSource, reviewed: &mut Reviewed, ack: Option<Ack>) -> LedgersOutcome {
    run(ledgers(source, reviewed, ack)).unwrap()
}

fn outcome(source: &FakeSource) -> LedgersOutcome {
    outcome_with(source, &mut Reviewed::default(), None)
}

/// The result of ledger `n`.
fn check_of(outcome: &LedgersOutcome, n: u8) -> LedgerCheck {
    outcome
        .ledgers
        .iter()
        .find(|check| check.ledger == ledger(n))
        .cloned()
        .unwrap()
}

/// The controller each test ledger was approved with.
fn approved_controller(n: u8) -> Principal {
    user(0xC0 + n)
}

/// Ledger `n` runs `module_hash` and has `controllers` now.
fn set_ledger(
    source: &FakeSource,
    n: u8,
    module_hash: Option<Hash256>,
    controllers: Vec<Principal>,
) {
    source.canisters.borrow_mut().insert(
        ledger(n),
        CanisterInfo {
            module_hash,
            controllers,
        },
    );
}

/// Ledger `n` runs the new code `[0x77; 32]` with its approved controller.
fn upgrade(source: &FakeSource, n: u8) {
    set_ledger(source, n, Some(hash(0x77)), vec![approved_controller(n)]);
}

fn sns(source: &FakeSource, ledgers: &[u8]) {
    *source.sns_ledgers.borrow_mut() = Ok(ledgers.iter().map(|n| ledger(*n)).collect());
}

fn reason(check: &LedgerCheck) -> String {
    match &check.verdict {
        Verdict::ChangedNotExplained { reason } => reason.clone(),
        other => panic!("expected not explained, got {other:?}"),
    }
}

fn ack_hint(n: u8, hash: Hash256) -> String {
    format!(
        "; check the ledger, then record it as reviewed with: ledgers --ack {} {hash}",
        ledger(n)
    )
}

fn sns_w_down() -> SourceError {
    SourceError::Call {
        canister: crate::agent::SNS_W,
        method: "list_deployed_snses".to_owned(),
        message: "no such canister".to_owned(),
    }
}

#[test]
fn ledgers_as_approved_are_unchanged() {
    let source = FakeSource::session();
    let outcome = outcome(&source);
    assert!(outcome.passed());
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    assert_eq!(
        outcome.lines(),
        vec![
            format!(
                "event log: {events} events, tip {}, certified by the IC and chained from the first event",
                outcome.tip
            ),
            format!("TOK1 ({}): unchanged", ledger(1)),
            format!("TOK2 ({}): unchanged", ledger(2)),
            "result: ok".to_owned(),
        ]
    );
    assert_eq!(
        check_of(&outcome, 1).approved,
        LedgerValues::new(Some(hash(1)), vec![approved_controller(1)])
    );
    assert!(!source.called("list_deployed_snses"));
    assert!(!source.called("get_wasm"));
}

#[test]
fn the_same_controllers_in_another_order_are_unchanged() {
    let source = FakeSource::session();
    set_ledger(
        &source,
        1,
        Some(hash(1)),
        vec![approved_controller(1), approved_controller(1)],
    );
    assert_eq!(check_of(&outcome(&source), 1).verdict, Verdict::Unchanged);
    let values = LedgerValues::new(None, vec![user(3), user(1), user(3)]);
    assert_eq!(values.controllers, vec![user(1), user(3)]);
}

#[test]
fn new_code_that_sns_w_blesses_for_an_sns_ledger_is_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    source
        .sns_wasms
        .borrow_mut()
        .insert(hash(0x77), crate::source::SNS_LEDGER_TYPE);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    let check = check_of(&outcome, 1);
    assert_eq!(check.verdict, Verdict::ChangedBlessed);
    assert_eq!(
        check.line(),
        format!(
            "TOK1 ({}): changed and blessed: SNS-W blesses the code {} as an SNS ledger wasm (approved {})",
            ledger(1),
            hash(0x77),
            hash(1)
        )
    );
}

#[test]
fn new_code_sns_w_blesses_for_another_canister_type_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    source.sns_wasms.borrow_mut().insert(hash(0x77), 1);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        reason(&check_of(&outcome, 1)),
        format!(
            "the code changed to {}, which SNS-W does not bless as an SNS ledger wasm{}",
            hash(0x77),
            ack_hint(1, hash(0x77))
        )
    );
    assert_eq!(
        outcome.lines().last().unwrap(),
        "result: FAILED, 1 ledgers changed and not explained"
    );
}

#[test]
fn new_code_sns_w_does_not_know_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    let check = check_of(&outcome(&source), 1);
    assert!(reason(&check).starts_with(&format!(
        "the code changed to {}, which SNS-W does not bless as an SNS ledger wasm",
        hash(0x77)
    )));
    assert_eq!(
        check.line(),
        format!(
            "TOK1 ({}): changed and NOT explained: {} (approved module hash {}, controllers [{}]; now module hash {}, controllers [{}])",
            ledger(1),
            reason(&check),
            hash(1),
            approved_controller(1),
            hash(0x77),
            approved_controller(1)
        )
    );
}

#[test]
fn new_code_of_a_ledger_that_is_not_an_sns_ledger_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 2);
    sns(&source, &[1]);
    let check = check_of(&outcome(&source), 2);
    assert_eq!(
        reason(&check),
        format!(
            "the code changed to {} and this is not an SNS ledger: compare it with DFINITY's ledger releases{}",
            hash(0x77),
            ack_hint(2, hash(0x77))
        )
    );
    assert!(!source.called("get_wasm"));
}

#[test]
fn new_code_while_sns_w_does_not_answer_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    *source.sns_ledgers.borrow_mut() = Err(sns_w_down());
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        reason(&check_of(&outcome, 1)),
        format!(
            "SNS-W did not answer ({}), so the new code {} is not explained{}",
            sns_w_down(),
            hash(0x77),
            ack_hint(1, hash(0x77))
        )
    );
}

#[test]
fn new_code_while_sns_w_does_not_answer_get_wasm_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    *source.sns_wasm_error.borrow_mut() = Some(sns_w_down());
    assert!(
        reason(&check_of(&outcome(&source), 1)).starts_with(&format!(
            "SNS-W did not answer ({}), so the new code",
            sns_w_down()
        ))
    );
}

#[test]
fn sns_w_lists_its_ledgers_once() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    upgrade(&source, 2);
    sns(&source, &[1, 2]);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    let lists = source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == "list_deployed_snses")
        .count();
    assert_eq!(lists, 1);
    assert_eq!(
        outcome.lines().last().unwrap(),
        "result: FAILED, 2 ledgers changed and not explained"
    );

    // An SNS-W that does not answer is asked once too.
    let source = FakeSource::session();
    upgrade(&source, 1);
    upgrade(&source, 2);
    *source.sns_ledgers.borrow_mut() = Err(sns_w_down());
    let _ = outcome_with(&source, &mut Reviewed::default(), None);
    let lists = source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == "list_deployed_snses")
        .count();
    assert_eq!(lists, 1);
}

#[test]
fn new_controllers_are_not_explained() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(1)), vec![user(0x99)]);
    let check = check_of(&outcome(&source), 1);
    assert_eq!(
        reason(&check),
        format!(
            "the controllers changed from [{}] to [{}]{}",
            approved_controller(1),
            user(0x99),
            ack_hint(1, hash(1))
        )
    );
    assert!(!source.called("list_deployed_snses"));
}

#[test]
fn new_controllers_and_unexplained_code_are_both_named() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x77)), Vec::new());
    let check = check_of(&outcome(&source), 2);
    assert_eq!(
        reason(&check),
        format!(
            "the controllers changed from [{}] to []; the code changed to {} and this is not an SNS ledger: compare it with DFINITY's ledger releases{}",
            approved_controller(2),
            hash(0x77),
            ack_hint(2, hash(0x77))
        )
    );
}

#[test]
fn blessed_code_does_not_explain_new_controllers() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x77)), vec![user(0x99)]);
    sns(&source, &[1]);
    source
        .sns_wasms
        .borrow_mut()
        .insert(hash(0x77), crate::source::SNS_LEDGER_TYPE);
    let check = check_of(&outcome(&source), 1);
    assert!(reason(&check).starts_with("the controllers changed from"));
    assert!(!reason(&check).contains("SNS-W"));
    assert!(source.called("get_wasm"));
}

#[test]
fn a_ledger_without_code_is_not_explained() {
    let source = FakeSource::session();
    set_ledger(&source, 1, None, vec![approved_controller(1)]);
    let check = check_of(&outcome(&source), 1);
    assert_eq!(reason(&check), "the ledger has no code");
    assert!(check.line().ends_with(&format!(
        "now module hash none (no code), controllers [{}])",
        approved_controller(1)
    )));
}

#[test]
fn reviewed_values_explain_a_change() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x77)), vec![user(0x99)]);
    let mut reviewed = Reviewed::default();
    reviewed.ledgers.insert(
        ledger(1),
        LedgerValues::new(Some(hash(0x77)), vec![user(0x99)]),
    );
    let outcome = outcome_with(&source, &mut reviewed, None);
    assert!(outcome.passed());
    let check = check_of(&outcome, 1);
    assert_eq!(check.verdict, Verdict::ChangedReviewed);
    assert_eq!(
        check.line(),
        format!(
            "TOK1 ({}): changed and reviewed: module hash {}, controllers [{}]",
            ledger(1),
            hash(0x77),
            user(0x99)
        )
    );
    assert!(!source.called("list_deployed_snses"));
}

#[test]
fn reviewed_controllers_with_blessed_code_are_blessed() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x78)), vec![user(0x99)]);
    sns(&source, &[1]);
    source
        .sns_wasms
        .borrow_mut()
        .insert(hash(0x78), crate::source::SNS_LEDGER_TYPE);
    let mut reviewed = Reviewed::default();
    reviewed.ledgers.insert(
        ledger(1),
        LedgerValues::new(Some(hash(0x77)), vec![user(0x99)]),
    );
    let outcome = outcome_with(&source, &mut reviewed, None);
    assert_eq!(check_of(&outcome, 1).verdict, Verdict::ChangedBlessed);
}

#[test]
fn reviewed_values_of_an_older_change_do_not_explain_a_newer_one() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x78)), vec![approved_controller(2)]);
    let mut reviewed = Reviewed::default();
    reviewed.ledgers.insert(
        ledger(2),
        LedgerValues::new(Some(hash(0x77)), vec![approved_controller(2)]),
    );
    let outcome = outcome_with(&source, &mut reviewed, None);
    assert!(!outcome.passed());
}

#[test]
fn ack_records_the_current_values_and_explains_them() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x77)), vec![user(0x99), user(0x98)]);
    let mut reviewed = Reviewed::default();
    let ack = Ack {
        ledger: ledger(2),
        hash: hash(0x77),
    };
    let outcome = outcome_with(&source, &mut reviewed, Some(ack));
    let values = LedgerValues::new(Some(hash(0x77)), vec![user(0x98), user(0x99)]);
    assert_eq!(outcome.acked, Some((ledger(2), values.clone())));
    assert_eq!(reviewed.ledgers.get(&ledger(2)), Some(&values));
    assert!(outcome.passed());
    assert_eq!(check_of(&outcome, 2).verdict, Verdict::ChangedReviewed);
    assert_eq!(
        outcome.lines()[1],
        format!(
            "recorded as reviewed: {}: module hash {}, controllers [{}, {}]",
            ledger(2),
            hash(0x77),
            user(0x98),
            user(0x99)
        )
    );
}

#[test]
fn ack_of_other_code_than_the_ledger_runs_records_nothing() {
    let source = FakeSource::session();
    upgrade(&source, 2);
    let mut reviewed = Reviewed::default();
    let ack = Ack {
        ledger: ledger(2),
        hash: hash(0x78),
    };
    let error = run(ledgers(&source, &mut reviewed, Some(ack))).unwrap_err();
    assert_eq!(
        error,
        CommandError::AckMismatch {
            ledger: ledger(2),
            given: hash(0x78),
            running: Some(hash(0x77))
        }
    );
    assert_eq!(error.exit_code(), 2);
    assert!(reviewed.ledgers.is_empty());

    set_ledger(&source, 2, None, Vec::new());
    let error = run(ledgers(&source, &mut reviewed, Some(ack))).unwrap_err();
    assert_eq!(
        error,
        CommandError::AckMismatch {
            ledger: ledger(2),
            given: hash(0x78),
            running: None
        }
    );
    assert!(reviewed.ledgers.is_empty());
}

#[test]
fn ack_of_a_ledger_that_is_not_approved_is_refused() {
    let source = FakeSource::session();
    let mut reviewed = Reviewed::default();
    let ack = Ack {
        ledger: ledger(9),
        hash: hash(9),
    };
    assert_eq!(
        run(ledgers(&source, &mut reviewed, Some(ack))),
        Err(CommandError::NotApproved { ledger: ledger(9) })
    );
    assert!(!source.called("read_state"));
}

#[test]
fn ack_stops_on_a_failed_state_tree_read() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    let ack = Ack {
        ledger: ledger(1),
        hash: hash(1),
    };
    assert!(matches!(
        run(ledgers(&source, &mut Reviewed::default(), Some(ack))),
        Err(CommandError::Source(SourceError::Call { .. }))
    ));
}

#[test]
fn a_failed_state_tree_read_stops_the_command() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    let error = run(ledgers(&source, &mut Reviewed::default(), None)).unwrap_err();
    assert!(matches!(error, CommandError::Source(_)));
    assert_eq!(error.exit_code(), 2);

    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(Vec::new());
    assert!(matches!(
        run(ledgers(&source, &mut Reviewed::default(), None)),
        Err(CommandError::Log(_))
    ));
}

#[test]
fn the_outcome_serializes_for_json() {
    let source = FakeSource::session();
    upgrade(&source, 2);
    let outcome = outcome(&source);
    let value = serde_json::to_value(&outcome).unwrap();
    let check = &value["ledgers"][1];
    assert_eq!(check["ledger"], ledger(2).to_text().as_str());
    assert_eq!(check["verdict"], "changed_not_explained");
    assert_eq!(check["reason"], reason(&check_of(&outcome, 2)).as_str());
    assert_eq!(
        check["current"]["module_hash"],
        hash(0x77).to_string().as_str()
    );
    assert_eq!(value["ledgers"][0]["verdict"], "unchanged");
    assert_eq!(value["acked"], serde_json::Value::Null);
}
