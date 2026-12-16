use swapic_dex_core::events::PauseBy;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{EventId, LedgerKind};

use super::*;
use crate::log::DEFAULT_MAX_EVENTS;
use crate::source::{CanisterInfo, RootKey};
use crate::testkit::{
    self, account, dex_hash, hash, ledger, pins, sns_version, user, FakeDex, FakeSource,
};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn outcome_with(source: &FakeSource, reviewed: &mut Reviewed, ack: Option<Ack>) -> LedgersOutcome {
    run(ledgers(source, reviewed, ack, DEFAULT_MAX_EVENTS, &pins())).unwrap()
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
        Some(CanisterInfo {
            module_hash,
            controllers,
        }),
    );
}

/// Ledger `n` runs the new code `[0x77; 32]` with its approved controller.
fn upgrade(source: &FakeSource, n: u8) {
    set_ledger(source, n, Some(hash(0x77)), vec![approved_controller(n)]);
}

/// The governance canister of the SNS of ledger `n`.
fn sns_governance(n: u8) -> Principal {
    Principal::from_slice(&[0x60, 0x10 + n])
}

/// SNS-W deployed an SNS for each of `ledgers`.
fn sns(source: &FakeSource, ledgers: &[u8]) {
    *source.snses.borrow_mut() = Ok(ledgers
        .iter()
        .map(|n| DeployedSns {
            governance: Some(sns_governance(*n)),
            ledger: Some(ledger(*n)),
        })
        .collect());
}

/// SNS-W's main upgrade path: one version per byte, every wasm hash `[byte; 32]`.
fn main_path(source: &FakeSource, bytes: &[u8]) {
    source
        .upgrade_paths
        .borrow_mut()
        .insert(None, bytes.iter().map(|byte| sns_version(*byte)).collect());
}

/// A path of `count` versions, each with its own ledger hash: `[0, .., n as 4 bytes]`.
fn long_path(count: u32) -> Vec<SnsVersion> {
    (0..count).map(numbered_version).collect()
}

fn numbered_version(n: u32) -> SnsVersion {
    let mut hash = vec![0; 28];
    hash.extend(n.to_be_bytes());
    SnsVersion {
        ledger_wasm_hash: hash.clone(),
        governance_wasm_hash: hash,
        ..SnsVersion::default()
    }
}

fn reason(check: &LedgerCheck) -> String {
    match &check.verdict {
        Verdict::ChangedNotExplained { reason } => reason.clone(),
        other => panic!("expected not explained, got {other:?}"),
    }
}

fn not_checked(check: &LedgerCheck) -> String {
    match &check.verdict {
        Verdict::NotChecked { reason } => reason.clone(),
        other => panic!("expected not checked, got {other:?}"),
    }
}

fn ack_hint(n: u8, hash: Hash256, controllers: &str) -> String {
    format!(
        "; check the ledger, then record it as reviewed with: ledgers --ack {} {hash} --controllers {controllers}",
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

fn count_calls(source: &FakeSource, method: &str) -> usize {
    source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == method)
        .count()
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
                "event log: {events} events, tip {}, certified by the IC (mainnet root key, built in) and chained from the first event",
                outcome.log.tip
            ),
            format!(
                "module hash: {}; the code was not checked against an expected hash (--expect-module-hash)",
                dex_hash()
            ),
            format!(
                "controllers: [{}]; not checked against expected controllers (--expect-controllers)",
                testkit::governance()
            ),
            format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {events}:{}",
                outcome.log.tip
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
    assert!(!source.called("list_upgrade_steps"));
}

#[test]
fn the_lines_name_a_fetched_root_key() {
    let source = FakeSource::session();
    *source.root_key.borrow_mut() = RootKey::Fetched {
        url: "http://127.0.0.1:8080".to_owned(),
    };
    let outcome = outcome(&source);
    assert!(outcome.lines()[0].ends_with(
        "certified by the root key fetched from http://127.0.0.1:8080 (a local test network, not mainnet) and chained from the first event"
    ));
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
fn new_code_after_the_approved_code_on_the_upgrade_path_of_its_sns_is_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    main_path(&source, &[0x70, 0x01, 0x76, 0x77, 0x78]);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    let check = check_of(&outcome, 1);
    assert_eq!(check.verdict, Verdict::ChangedBlessed);
    assert_eq!(
        check.line(),
        format!(
            "TOK1 ({}): changed and blessed: the code {} comes after the approved code {} on SNS-W's upgrade path for this SNS",
            ledger(1),
            hash(0x77),
            hash(1)
        )
    );
    // The path is asked for by the SNS's governance canister.
    assert!(source.called("list_upgrade_steps"));
}

#[test]
fn a_downgrade_on_the_upgrade_path_is_not_explained() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x70)), vec![approved_controller(1)]);
    sns(&source, &[1]);
    main_path(&source, &[0x70, 0x01, 0x77]);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        reason(&check_of(&outcome, 1)),
        format!(
            "the code changed to {}, which comes before the approved code on SNS-W's upgrade path for this SNS: a downgrade{}",
            hash(0x70),
            ack_hint(1, hash(0x70), &approved_controller(1).to_text())
        )
    );
}

#[test]
fn the_path_runs_from_the_last_version_with_the_approved_code() {
    // The approved ledger code comes back on the path after a version with other ledger
    // code: only what comes after its last version is an upgrade from it.
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x70)), vec![approved_controller(1)]);
    sns(&source, &[1]);
    let mut back = sns_version(0x70);
    back.ledger_wasm_hash = vec![0x01; 32];
    source.upgrade_paths.borrow_mut().insert(
        None,
        vec![
            sns_version(0x01),
            sns_version(0x70),
            back,
            sns_version(0x77),
        ],
    );
    assert!(reason(&check_of(&outcome(&source), 1)).contains("a downgrade"));
    upgrade(&source, 1);
    assert_eq!(
        check_of(&outcome(&source), 1).verdict,
        Verdict::ChangedBlessed
    );
}

#[test]
fn new_code_when_the_approved_code_is_not_on_the_upgrade_path_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    main_path(&source, &[0x70, 0x77, 0x78]);
    assert_eq!(
        reason(&check_of(&outcome(&source), 1)),
        format!(
            "the code changed to {}, and the approved code {} is not a ledger wasm on SNS-W's upgrade path for this SNS, so the change cannot be placed on it{}",
            hash(0x77),
            hash(1),
            ack_hint(1, hash(0x77), &approved_controller(1).to_text())
        )
    );
}

/// The token row `FakeDex::approve(n, LedgerKind::Dfinity)` writes, approved by `event`.
fn approved_row(n: u8, event: u64) -> TokenInfo {
    TokenInfo {
        ledger: ledger(n),
        symbol: format!("TOK{n}"),
        decimals: 8,
        fee: 10,
        minting_account: Some(account(0xF0, None)),
        approved_event: EventId(event),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: Some([n; 32]),
        ledger_controllers: vec![approved_controller(n)],
        paused_by: None,
    }
}

/// A `TokenApproved` event that names the values of `row` for `token`.
fn approval_kind(token: TokenId, row: &TokenInfo) -> EventKind {
    EventKind::TokenApproved {
        token,
        ledger: row.ledger,
        symbol: row.symbol.clone(),
        decimals: row.decimals,
        fee: row.fee,
        minting_account: row.minting_account,
        ledger_kind: row.ledger_kind,
        ledger_controllers: row.ledger_controllers.clone(),
        ledger_module_hash: row.ledger_module_hash,
    }
}

fn approvals_error(dex: FakeDex) -> CommandError {
    run(ledgers(
        &FakeSource::new(dex),
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err()
}

#[test]
fn a_second_approval_of_a_ledger_fails_even_when_it_names_the_code_the_ledger_runs() {
    let mut dex = FakeDex::session();
    let event = dex.next_event().0;
    let mut row = dex.live.token(TokenId(0)).unwrap();
    row.ledger_module_hash = Some([0x77; 32]);
    row.approved_event = EventId(event);
    let kind = approval_kind(TokenId(0), &row);
    dex.commit(testkit::governance(), |ov, _| {
        ov.set_token(TokenId(0), row);
        kind
    });
    // Ledger 1 runs the code the second approval names: read from that approval, it would
    // be unchanged.
    let source = FakeSource::new(dex);
    upgrade(&source, 1);
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert_eq!(
        error,
        CommandError::Approvals(ApprovalFailure::Twice {
            ledger: ledger(1),
            first: 1,
            second: event
        })
    );
    assert_eq!(error.exit_code(), 1);
    assert_eq!(
        error.to_string(),
        format!(
            "the approvals in the event log fail their check: the ledger {} is approved twice, by events 1 and {event}",
            ledger(1)
        )
    );
}

/// A change to one field of a token row, by the field's name.
type FieldChange = (&'static str, fn(&mut TokenInfo));

#[test]
fn an_approval_that_names_other_values_than_its_row_fails() {
    let changes: [FieldChange; 4] = [
        ("ledger_module_hash", |row| {
            row.ledger_module_hash = Some([0x77; 32]);
        }),
        ("ledger_controllers", |row| row.ledger_controllers.clear()),
        ("symbol", |row| row.symbol = "OTHER".to_owned()),
        ("approved_event", |row| row.approved_event = EventId(0)),
    ];
    for (field, change) in changes {
        let mut dex = FakeDex::session();
        let event = dex.next_event().0;
        let row = approved_row(3, event);
        let mut named = row.clone();
        change(&mut named);
        // The event names `named`; its changes write `row`, or the other way round for the
        // approval event, which only the row holds.
        let (written, named) = if field == "approved_event" {
            (named, row)
        } else {
            (row, named)
        };
        let kind = approval_kind(TokenId(2), &named);
        dex.commit(testkit::governance(), |ov, _| {
            let token = ov.alloc_token_id().unwrap();
            ov.set_token(token, written);
            kind
        });
        let error = approvals_error(dex);
        assert_eq!(
            error,
            CommandError::Approvals(ApprovalFailure::Differs {
                event,
                token: TokenId(2),
                field
            }),
            "{field}"
        );
        assert!(error.to_string().ends_with(&format!(
            "event {event} approves token 2 with another {field} than the token row its changes write"
        )));
    }
}

#[test]
fn an_approval_that_writes_no_row_fails() {
    let mut dex = FakeDex::session();
    let event = dex.next_event().0;
    let kind = approval_kind(TokenId(2), &approved_row(3, event));
    dex.commit(testkit::governance(), |_, _| kind);
    let error = approvals_error(dex);
    assert_eq!(
        error,
        CommandError::Approvals(ApprovalFailure::NoRow {
            event,
            token: TokenId(2)
        })
    );
    assert!(error.to_string().ends_with(&format!(
        "event {event} approves token 2 but its changes write no row for it"
    )));
}

#[test]
fn a_token_row_written_by_another_kind_of_event_is_checked() {
    let mut dex = FakeDex::session();
    let row = approved_row(3, 0);
    dex.commit(testkit::governance(), |ov, _| {
        let token = ov.alloc_token_id().unwrap();
        ov.set_token(token, row);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    upgrade(&source, 3);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(outcome.ledgers.len(), 3);
    assert_eq!(
        check_of(&outcome, 3).approved,
        LedgerValues::new(Some(hash(3)), vec![approved_controller(3)])
    );
    assert!(reason(&check_of(&outcome, 3)).starts_with(&format!(
        "the code changed to {} and this is not an SNS ledger",
        hash(0x77)
    )));
}

#[test]
fn a_token_row_whose_approved_code_changes_later_fails() {
    let mut dex = FakeDex::installed();
    dex.approve(1, LedgerKind::Dfinity);
    dex.commit(testkit::governance(), |ov, _| {
        let mut token = ov.token(TokenId(0)).unwrap();
        token.ledger_module_hash = None;
        ov.set_token(TokenId(0), token);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    // A row rewritten after its approval fails before any ledger is read.
    assert_eq!(
        error,
        CommandError::Approvals(ApprovalFailure::Rewritten {
            event: 2,
            token: TokenId(0),
            field: "ledger_module_hash"
        })
    );
    assert!(error
        .to_string()
        .ends_with("event 2 changes the ledger_module_hash that token 0 was written with"));
    assert!(!source.called("read_state"));

    // The controllers too.
    let mut dex = FakeDex::installed();
    dex.approve(1, LedgerKind::Dfinity);
    dex.commit(testkit::governance(), |ov, _| {
        let mut token = ov.token(TokenId(0)).unwrap();
        token.ledger_controllers.push(user(0x99));
        ov.set_token(TokenId(0), token);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    assert_eq!(
        approvals_error(dex),
        CommandError::Approvals(ApprovalFailure::Rewritten {
            event: 2,
            token: TokenId(0),
            field: "ledger_controllers"
        })
    );
}

#[test]
fn a_paused_token_keeps_its_approval() {
    let mut dex = FakeDex::session();
    dex.pause_token(TokenId(0), swapic_dex_core::types::TokenPauseBy::Sns);
    let outcome = outcome(&FakeSource::new(dex));
    assert!(outcome.passed());
    assert_eq!(outcome.ledgers.len(), 2);
}

#[test]
fn new_code_of_a_ledger_approved_without_code_is_not_explained() {
    let mut dex = FakeDex::installed();
    let event = dex.next_event().0;
    let mut row = approved_row(1, event);
    row.ledger_module_hash = None;
    let kind = approval_kind(TokenId(0), &row);
    dex.commit(testkit::governance(), |ov, _| {
        let token = ov.alloc_token_id().unwrap();
        ov.set_token(token, row);
        kind
    });
    let source = FakeSource::new(dex);
    upgrade(&source, 1);
    sns(&source, &[1]);
    main_path(&source, &[0x70, 0x77]);
    assert_eq!(
        reason(&check_of(&outcome(&source), 1)),
        format!(
            "the code changed to {}, and the approved code none (no code) is not a ledger wasm on SNS-W's upgrade path for this SNS, so the change cannot be placed on it{}",
            hash(0x77),
            ack_hint(1, hash(0x77), &approved_controller(1).to_text())
        )
    );
}

#[test]
fn an_sns_without_a_governance_canister_blesses_nothing() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    *source.snses.borrow_mut() = Ok(vec![DeployedSns {
        governance: None,
        ledger: Some(ledger(1)),
    }]);
    // The main path holds the change, but this SNS may follow a path of its own.
    main_path(&source, &[0x01, 0x77]);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        reason(&check_of(&outcome, 1)),
        format!(
            "the code changed to {} and SNS-W names no governance canister for this ledger's SNS, so its upgrade path is not known{}",
            hash(0x77),
            ack_hint(1, hash(0x77), &approved_controller(1).to_text())
        )
    );
    assert!(!source.called("list_upgrade_steps"));
}

#[test]
fn an_sns_follows_its_own_upgrade_path() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    upgrade(&source, 2);
    sns(&source, &[1, 2]);
    main_path(&source, &[0x02, 0x70]);
    // SNS 1 has a path of its own that reaches the new code; SNS 2 follows the main path.
    source.upgrade_paths.borrow_mut().insert(
        Some(sns_governance(1)),
        vec![sns_version(0x01), sns_version(0x77)],
    );
    let outcome = outcome(&source);
    assert_eq!(check_of(&outcome, 1).verdict, Verdict::ChangedBlessed);
    assert_eq!(
        reason(&check_of(&outcome, 2)),
        format!(
            "the code changed to {}, which is not a ledger wasm on SNS-W's upgrade path for this SNS{}",
            hash(0x77),
            ack_hint(2, hash(0x77), &approved_controller(2).to_text())
        )
    );
}

#[test]
fn new_code_that_is_not_on_the_upgrade_path_is_not_explained() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    main_path(&source, &[0x01, 0x70, 0x71]);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    let check = check_of(&outcome, 1);
    assert_eq!(
        reason(&check),
        format!(
            "the code changed to {}, which is not a ledger wasm on SNS-W's upgrade path for this SNS{}",
            hash(0x77),
            ack_hint(1, hash(0x77), &approved_controller(1).to_text())
        )
    );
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
    assert_eq!(
        outcome.lines().last().unwrap(),
        "result: FAILED, 1 ledgers changed and not explained"
    );
}

#[test]
fn a_hash_of_another_sns_canister_does_not_bless_a_ledger() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    // The path holds 0x77 as a governance wasm, not as a ledger wasm.
    let mut version = sns_version(0x70);
    version.governance_wasm_hash = vec![0x77; 32];
    source
        .upgrade_paths
        .borrow_mut()
        .insert(None, vec![sns_version(0x01), version]);
    assert!(
        reason(&check_of(&outcome(&source), 1)).starts_with(&format!(
            "the code changed to {}, which is not a ledger wasm",
            hash(0x77)
        ))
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
            ack_hint(2, hash(0x77), &approved_controller(2).to_text())
        )
    );
    assert!(!source.called("list_upgrade_steps"));
}

#[test]
fn new_code_while_sns_w_does_not_answer_is_not_checked() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    *source.snses.borrow_mut() = Err(sns_w_down());
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(outcome.exit_code(), 2);
    assert_eq!(
        not_checked(&check_of(&outcome, 1)),
        format!(
            "the code changed to {} and SNS-W did not answer ({}), so the change is not checked; run ledgers again later",
            hash(0x77),
            sns_w_down()
        )
    );
}

#[test]
fn new_code_while_the_upgrade_path_does_not_come_is_not_checked() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    main_path(&source, &[0x01, 0x77]);
    *source.upgrade_steps_error.borrow_mut() = Some(sns_w_down());
    assert_eq!(
        not_checked(&check_of(&outcome(&source), 1)),
        format!(
            "the code changed to {} and SNS-W did not answer ({}), so the change is not checked; run ledgers again later",
            hash(0x77),
            sns_w_down()
        )
    );
}

#[test]
fn sns_w_is_asked_once_for_its_snses_and_once_per_path() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    upgrade(&source, 2);
    main_path(&source, &[0x01, 0x02, 0x77]);
    // Both ledgers in one SNS: its path is walked once.
    *source.snses.borrow_mut() = Ok(vec![
        DeployedSns {
            governance: Some(sns_governance(1)),
            ledger: Some(ledger(1)),
        },
        DeployedSns {
            governance: Some(sns_governance(1)),
            ledger: Some(ledger(2)),
        },
    ]);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(count_calls(&source, "list_deployed_snses"), 1);
    // The first call brings the path; the second, from its last version, brings nothing new.
    assert_eq!(count_calls(&source, "list_upgrade_steps"), 2);

    // An SNS-W that does not answer is asked once too.
    let source = FakeSource::session();
    upgrade(&source, 1);
    upgrade(&source, 2);
    *source.snses.borrow_mut() = Err(sns_w_down());
    let outcome = outcome_with(&source, &mut Reviewed::default(), None);
    assert_eq!(count_calls(&source, "list_deployed_snses"), 1);
    assert_eq!(
        outcome.lines().last().unwrap(),
        "result: NOT COMPLETE, 2 ledgers not checked"
    );
}

#[test]
fn a_long_upgrade_path_is_walked_page_by_page() {
    let source = FakeSource::session();
    let new_code = Hash256::from_slice(&numbered_version(440).ledger_wasm_hash).unwrap();
    set_ledger(&source, 1, Some(new_code), vec![approved_controller(1)]);
    sns(&source, &[1]);
    let mut path = vec![sns_version(0x01)];
    path.extend(long_path(450));
    source.upgrade_paths.borrow_mut().insert(None, path);
    assert_eq!(
        check_of(&outcome(&source), 1).verdict,
        Verdict::ChangedBlessed
    );
    // 200 versions, then 200 new from the 200th, then the last 51, then nothing new.
    assert_eq!(count_calls(&source, "list_upgrade_steps"), 4);
}

#[test]
fn an_upgrade_path_that_does_not_end_is_not_checked() {
    let source = FakeSource::session();
    upgrade(&source, 1);
    sns(&source, &[1]);
    let steps = u32::try_from(MAX_STEP_CALLS).unwrap() * STEPS_PER_CALL;
    source
        .upgrade_paths
        .borrow_mut()
        .insert(None, long_path(steps + 2));
    assert_eq!(
        not_checked(&check_of(&outcome(&source), 1)),
        format!(
            "the code changed to {} and SNS-W's upgrade path did not end within 50 calls of 200 steps, so the change is not checked; run ledgers again later",
            hash(0x77)
        )
    );
    assert_eq!(count_calls(&source, "list_upgrade_steps"), MAX_STEP_CALLS);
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
            ack_hint(1, hash(1), &user(0x99).to_text())
        )
    );
    assert!(!source.called("list_deployed_snses"));
}

#[test]
fn new_controllers_and_new_code_are_both_named() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x77)), Vec::new());
    let check = check_of(&outcome(&source), 2);
    assert_eq!(
        reason(&check),
        format!(
            "the controllers changed from [{}] to []; the code changed to {}{}",
            approved_controller(2),
            hash(0x77),
            ack_hint(2, hash(0x77), "none")
        )
    );
}

#[test]
fn blessed_code_does_not_explain_new_controllers() {
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x77)), vec![user(0x99), user(0x98)]);
    sns(&source, &[1]);
    main_path(&source, &[0x01, 0x77]);
    let check = check_of(&outcome(&source), 1);
    assert!(reason(&check).starts_with("the controllers changed from"));
    assert!(reason(&check).ends_with(&ack_hint(
        1,
        hash(0x77),
        &format!("{},{}", user(0x98), user(0x99))
    )));
    assert!(!source.called("list_deployed_snses"));
    assert!(!source.called("list_upgrade_steps"));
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

    set_ledger(&source, 1, None, vec![user(0x99)]);
    assert_eq!(
        reason(&check_of(&outcome(&source), 1)),
        format!(
            "the controllers changed from [{}] to [{}]; the ledger has no code",
            approved_controller(1),
            user(0x99)
        )
    );
}

#[test]
fn a_ledger_that_does_not_exist_is_not_explained() {
    let source = FakeSource::session();
    source.canisters.borrow_mut().insert(ledger(1), None);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    let check = check_of(&outcome, 1);
    assert_eq!(check.current, None);
    assert_eq!(
        check.line(),
        format!(
            "TOK1 ({}): changed and NOT explained: the canister does not exist (approved module hash {}, controllers [{}]; now the canister does not exist)",
            ledger(1),
            hash(1),
            approved_controller(1)
        )
    );
    let value = serde_json::to_value(&outcome).unwrap();
    assert_eq!(value["ledgers"][0]["current"], serde_json::Value::Null);
    assert_eq!(value["ledgers"][0]["reason"], "the canister does not exist");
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
fn a_review_covers_only_the_exact_pair_it_names() {
    let mut reviewed = Reviewed::default();
    reviewed.ledgers.insert(
        ledger(1),
        LedgerValues::new(Some(hash(0x77)), vec![user(0x99)]),
    );
    // The reviewed controllers with new code, even code on the SNS's path.
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x78)), vec![user(0x99)]);
    sns(&source, &[1]);
    main_path(&source, &[0x01, 0x78]);
    let check = check_of(&outcome_with(&source, &mut reviewed, None), 1);
    assert!(reason(&check).starts_with(&format!(
        "the controllers changed from [{}] to [{}]; the code changed to {}",
        approved_controller(1),
        user(0x99),
        hash(0x78)
    )));
    // The reviewed code with other controllers.
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x77)), vec![user(0x98)]);
    let check = check_of(&outcome_with(&source, &mut reviewed, None), 1);
    assert!(reason(&check).starts_with("the controllers changed from"));
    // The reviewed code with the approved controllers: SNS-W must bless it.
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(0x77)), vec![approved_controller(1)]);
    let check = check_of(&outcome_with(&source, &mut reviewed, None), 1);
    assert!(reason(&check).starts_with(&format!(
        "the code changed to {} and this is not an SNS ledger",
        hash(0x77)
    )));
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

fn ack(n: u8, hash: Hash256, controllers: Vec<Principal>) -> Ack {
    Ack {
        ledger: ledger(n),
        hash,
        controllers,
    }
}

#[test]
fn ack_records_the_named_pair_and_explains_it() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x77)), vec![user(0x99), user(0x98)]);
    let mut reviewed = Reviewed::default();
    let named = ack(2, hash(0x77), vec![user(0x98), user(0x99), user(0x98)]);
    let outcome = outcome_with(&source, &mut reviewed, Some(named));
    let values = LedgerValues::new(Some(hash(0x77)), vec![user(0x98), user(0x99)]);
    assert_eq!(outcome.acked, Some((ledger(2), values.clone())));
    assert_eq!(reviewed.ledgers.get(&ledger(2)), Some(&values));
    assert!(outcome.passed());
    assert_eq!(check_of(&outcome, 2).verdict, Verdict::ChangedReviewed);
    // After the event log, module hash, controllers and history lines.
    assert_eq!(
        outcome.lines()[4],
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
fn ack_of_another_pair_than_the_ledger_has_records_nothing() {
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(0x77)), vec![user(0x99)]);
    let mut reviewed = Reviewed::default();
    let running = LedgerValues::new(Some(hash(0x77)), vec![user(0x99)]);

    // Another code.
    let error = run(ledgers(
        &source,
        &mut reviewed,
        Some(ack(2, hash(0x78), vec![user(0x99)])),
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert_eq!(
        error,
        CommandError::AckMismatch {
            ledger: ledger(2),
            named: Box::new(LedgerValues::new(Some(hash(0x78)), vec![user(0x99)])),
            running: Some(Box::new(running.clone())),
        }
    );
    assert_eq!(error.exit_code(), 2);

    // The right code with other controllers: a review pins both.
    let error = run(ledgers(
        &source,
        &mut reviewed,
        Some(ack(2, hash(0x77), vec![approved_controller(2)])),
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert_eq!(
        error,
        CommandError::AckMismatch {
            ledger: ledger(2),
            named: Box::new(LedgerValues::new(
                Some(hash(0x77)),
                vec![approved_controller(2)]
            )),
            running: Some(Box::new(running)),
        }
    );
    assert!(reviewed.ledgers.is_empty());

    // A ledger without code, and one that does not exist.
    set_ledger(&source, 2, None, vec![user(0x99)]);
    let named = ack(2, hash(0x77), vec![user(0x99)]);
    let error = run(ledgers(
        &source,
        &mut reviewed,
        Some(named.clone()),
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    let CommandError::AckMismatch {
        running: Some(running),
        ..
    } = error
    else {
        panic!("not a refused ack: {error:?}");
    };
    assert_eq!(running.module_hash, None);
    source.canisters.borrow_mut().insert(ledger(2), None);
    let error = run(ledgers(
        &source,
        &mut reviewed,
        Some(named),
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert!(matches!(
        error,
        CommandError::AckMismatch { running: None, .. }
    ));
    assert!(reviewed.ledgers.is_empty());
}

#[test]
fn ack_of_a_ledger_that_is_not_approved_is_refused() {
    let source = FakeSource::session();
    let mut reviewed = Reviewed::default();
    assert_eq!(
        run(ledgers(
            &source,
            &mut reviewed,
            Some(ack(9, hash(9), Vec::new())),
            DEFAULT_MAX_EVENTS,
            &pins(),
        )),
        Err(CommandError::NotApproved { ledger: ledger(9) })
    );
    assert!(!source.called("read_state"));
}

#[test]
fn ack_stops_on_a_failed_state_tree_read() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    assert!(matches!(
        run(ledgers(
            &source,
            &mut Reviewed::default(),
            Some(ack(1, hash(1), vec![approved_controller(1)])),
            DEFAULT_MAX_EVENTS,
            &pins(),
        )),
        Err(CommandError::Source(SourceError::Call { .. }))
    ));
}

#[test]
fn a_failed_state_tree_read_stops_the_command() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert!(matches!(error, CommandError::Source(_)));
    assert_eq!(error.exit_code(), 2);

    // A state tree answer that does not verify fails the check.
    let source = FakeSource::session();
    source.untrusted.set(Some("read_state"));
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert!(matches!(
        error,
        CommandError::Source(SourceError::Untrusted { .. })
    ));
    assert_eq!(error.exit_code(), 1);

    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(Vec::new());
    assert!(matches!(
        run(ledgers(
            &source,
            &mut Reviewed::default(),
            None,
            DEFAULT_MAX_EVENTS,
            &pins(),
        )),
        Err(CommandError::Log(_))
    ));
}

#[test]
fn the_controllers_argument_is_comma_separated_or_none() {
    assert_eq!(controllers_arg(&[]), "none");
    assert_eq!(
        controllers_arg(&[user(1), user(2)]),
        format!("{},{}", user(1), user(2))
    );
}

#[test]
fn the_outcome_serializes_for_json() {
    let source = FakeSource::session();
    upgrade(&source, 2);
    let outcome = outcome(&source);
    let value = serde_json::to_value(&outcome).unwrap();
    assert_eq!(
        value["root_key"],
        "certified by the IC (mainnet root key, built in)"
    );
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

#[test]
fn a_ledger_that_fails_stands_when_a_later_read_stops_ledgers() {
    // Ledger 1 has new controllers; ledger 2's state tree answer does not verify.
    let source = FakeSource::session();
    set_ledger(&source, 1, Some(hash(1)), vec![user(0x99)]);
    source.on_call(|source, method| {
        if method == "read_state" && source.count("read_state") == 2 {
            source.untrusted.set(Some("read_state"));
        }
    });
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0].starts_with(&format!("TOK1 ({}): changed and NOT explained", ledger(1))),
        "{failed:?}"
    );
    assert!(matches!(
        **then,
        CommandError::Source(SourceError::Untrusted { .. })
    ));

    // A ledger whose state tree does not answer is not checked, and the others keep their
    // verdicts.
    let source = FakeSource::session();
    set_ledger(&source, 2, Some(hash(2)), vec![user(0x99)]);
    source.on_call(|source, method| {
        if method == "read_state" {
            let first = source.count("read_state") == 1;
            source.failing.set(first.then_some("read_state"));
        }
    });
    let outcome = outcome(&source);
    assert_eq!(outcome.exit_code(), 1);
    assert!(matches!(
        check_of(&outcome, 1).verdict,
        Verdict::NotChecked { .. }
    ));
    assert!(matches!(
        check_of(&outcome, 2).verdict,
        Verdict::ChangedNotExplained { .. }
    ));
    assert_eq!(outcome.failures(), vec![check_of(&outcome, 2).line()]);
    assert_eq!(
        check_of(&outcome, 1).line(),
        format!(
            "TOK1 ({}): NOT CHECKED: the call read_state to {} failed: the fake network refused (approved module hash {}, controllers [{}])",
            ledger(1),
            ledger(1),
            hash(1),
            approved_controller(1)
        )
    );

    // A rewritten history stands when the approvals fail after it.
    let mut dex = FakeDex::installed();
    dex.approve(1, LedgerKind::Dfinity);
    dex.commit(testkit::governance(), |ov, _| {
        let mut token = ov.token(TokenId(0)).unwrap();
        token.ledger_module_hash = None;
        ov.set_token(TokenId(0), token);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let pins = crate::pins::Pins {
        tip: Some(crate::pins::TipPin {
            events: 1,
            tip: hash(0x99),
        }),
        ..pins()
    };
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins,
    ))
    .unwrap_err();
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert!(failed[0].starts_with("history: the first 1 events chain to "));
    assert!(matches!(**then, CommandError::Approvals(_)));
}

#[test]
fn review_an_sns_w_answer_that_does_not_verify_stops_ledgers() {
    // Ledger 1 has new controllers; ledger 2 has new code, and SNS-W's answer about it does
    // not verify, for its SNSes or for the upgrade path. The run stops (exit 1) with ledger
    // 1's failure standing, never as a ledger not checked (exit 2).
    for method in ["list_deployed_snses", "list_upgrade_steps"] {
        let source = FakeSource::session();
        set_ledger(&source, 1, Some(hash(1)), vec![user(0x99)]);
        upgrade(&source, 2);
        sns(&source, &[2]);
        main_path(&source, &[0x02, 0x77]);
        source.untrusted.set(Some(method));
        let error = run(ledgers(
            &source,
            &mut Reviewed::default(),
            None,
            DEFAULT_MAX_EVENTS,
            &pins(),
        ))
        .unwrap_err();
        assert_eq!(error.exit_code(), 1, "{method}");
        let CommandError::FailedThenStopped { failed, then } = &error else {
            panic!("{method}: {error:?}");
        };
        assert_eq!(failed.len(), 1, "{method}");
        assert!(
            failed[0].starts_with(&format!("TOK1 ({}): changed and NOT explained", ledger(1))),
            "{method}: {failed:?}"
        );
        assert!(
            matches!(**then, CommandError::Source(SourceError::Untrusted { ref answer, .. }) if answer.contains(method)),
            "{method}: {then:?}"
        );
    }

    // Alone, it stops the run with exit 1 too.
    let source = FakeSource::session();
    upgrade(&source, 1);
    source.untrusted.set(Some("list_deployed_snses"));
    let error = run(ledgers(
        &source,
        &mut Reviewed::default(),
        None,
        DEFAULT_MAX_EVENTS,
        &pins(),
    ))
    .unwrap_err();
    assert!(matches!(
        error,
        CommandError::Source(SourceError::Untrusted { .. })
    ));
    assert_eq!(error.exit_code(), 1);
}
