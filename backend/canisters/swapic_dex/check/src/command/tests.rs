use swapic_dex_core::replay::RerunFailure;
use swapic_dex_core::store::ApplyError;
use swapic_dex_core::types::{EventId, PoolId, TokenId};

use super::*;
use crate::hash::Hash256;
use crate::ledgers::ApprovalFailure;

fn ledger() -> Principal {
    Principal::from_slice(&[0x1E, 1])
}

fn source_error() -> SourceError {
    SourceError::Untrusted {
        answer: "the reply".to_owned(),
        reason: "bad".to_owned(),
    }
}

fn values(hash: u8, controller: u8) -> LedgerValues {
    LedgerValues::new(
        Some(Hash256([hash; 32])),
        vec![Principal::from_slice(&[0xC0, controller])],
    )
}

fn every_error() -> Vec<CommandError> {
    vec![
        CommandError::Source(source_error()),
        CommandError::Source(SourceError::Call {
            canister: ledger(),
            method: "icrc1_balance_of".to_owned(),
            message: "refused".to_owned(),
        }),
        CommandError::Source(SourceError::StateTree {
            canister: ledger(),
            message: "refused".to_owned(),
        }),
        CommandError::Log(LogFailure::NoCertificate),
        CommandError::Replay(ReplayError::Apply {
            event: EventId(4),
            error: ApplyError::TokenLedgerChanged(TokenId(9)),
        }),
        CommandError::Holdings(Violation::HoldingsOverflow { token: TokenId(1) }),
        CommandError::Approvals(ApprovalFailure::Twice {
            ledger: ledger(),
            first: 1,
            second: 9,
        }),
        CommandError::KeptChanging { attempts: 3 },
        CommandError::TooLong {
            log_length: 12,
            max_events: 10,
        },
        CommandError::Stale { tries: 11 },
        CommandError::FailedThenStopped {
            failed: vec!["history: rewritten: FAILED".to_owned()],
            then: Box::new(CommandError::KeptChanging { attempts: 3 }),
        },
        CommandError::NotApproved { ledger: ledger() },
        CommandError::AckMismatch {
            ledger: ledger(),
            named: Box::new(values(1, 1)),
            running: Some(Box::new(values(2, 2))),
        },
        CommandError::AckMismatch {
            ledger: ledger(),
            named: Box::new(values(1, 1)),
            running: None,
        },
    ]
}

#[test]
fn a_failed_check_exits_1_and_a_read_or_usage_error_exits_2() {
    let codes: Vec<u8> = every_error().iter().map(CommandError::exit_code).collect();
    assert_eq!(codes, vec![1, 2, 2, 1, 1, 1, 1, 2, 2, 2, 1, 2, 2, 2]);
}

#[test]
fn every_error_reads_as_one_plain_sentence() {
    let texts: Vec<String> = every_error().iter().map(ToString::to_string).collect();
    assert_eq!(
        texts,
        vec![
            "the reply fails its check: bad".to_owned(),
            format!("the call icrc1_balance_of to {} failed: refused", ledger()),
            format!("the state tree read of {} failed: refused", ledger()),
            "the event log fails its check: the DEX sent no certificate with the tip hash"
                .to_owned(),
            "the events do not rebuild a state: the changes of event 4 do not apply: TokenLedgerChanged(TokenId(9))".to_owned(),
            "the books do not add up within 128 bits: HoldingsOverflow { token: TokenId(1) }"
                .to_owned(),
            format!(
                "the approvals in the event log fail their check: the ledger {} is approved twice, by events 1 and 9",
                ledger()
            ),
            "the DEX wrote new events while the tool read it, 3 times in a row; run the command again".to_owned(),
            "the DEX states a log of 12 events, more than --max-events 10, so the tool stopped reading; run it again with a larger --max-events".to_owned(),
            "the nodes answered 11 times in a row with a state older than one the tool had already read; run the command again".to_owned(),
            "history: rewritten: FAILED; then the command stopped: the DEX wrote new events while the tool read it, 3 times in a row; run the command again".to_owned(),
            format!("{} is not an approved token's ledger", ledger()),
            format!(
                "the ledger {} has {}, not {}; nothing was recorded",
                ledger(),
                values(2, 2).describe(),
                values(1, 1).describe()
            ),
            format!(
                "the ledger {} does not exist; nothing was recorded",
                ledger()
            ),
        ]
    );
}

/// A swap whose run is refused stops the rebuild: a failed check, named in one sentence.
#[test]
fn fix_events_a_refused_swap_fails_the_check_in_one_sentence() {
    let error = CommandError::from(ReplayError::SwapRefused {
        event: EventId(7),
        failure: Box::new(RerunFailure::MissingPool(PoolId(3))),
    });
    assert_eq!(error.exit_code(), 1);
    assert_eq!(
        error.to_string(),
        "the events do not rebuild a state: the swap of event 7 does not run again, so its crossed tick rows are unknown: MissingPool(PoolId(3))"
    );
}

#[test]
fn log_errors_keep_their_kind() {
    assert_eq!(
        CommandError::from(LogError::Source(source_error())),
        CommandError::Source(source_error())
    );
    assert_eq!(
        CommandError::from(LogError::Failed(LogFailure::NoCertificate)),
        CommandError::Log(LogFailure::NoCertificate)
    );
}

#[test]
fn the_dex_account_is_its_default_subaccount() {
    assert_eq!(
        dex_account(ledger()),
        Account {
            owner: ledger(),
            subaccount: None
        }
    );
    assert_eq!(token_name("TOK", ledger()), format!("TOK ({})", ledger()));
}

#[test]
fn fix_failed_check_stands_after_a_later_read_error() {
    let read = CommandError::Source(SourceError::Call {
        canister: ledger(),
        method: "get_config".to_owned(),
        message: "refused".to_owned(),
    });
    // Nothing failed before: the read error is what it is, exit 2.
    assert_eq!(stand(&[], read.clone()), read);
    assert_eq!(read.exit_code(), 2);
    // A failure before it stands: exit 1, and the failure is named first.
    let failed = vec!["divergence: event 5: refused".to_owned()];
    let stood = stand(&failed, read.clone());
    assert_eq!(
        stood,
        CommandError::FailedThenStopped {
            failed: failed.clone(),
            then: Box::new(read.clone()),
        }
    );
    assert_eq!(stood.exit_code(), 1);
    assert_eq!(
        stood.to_string(),
        format!(
            "divergence: event 5: refused; then the command stopped: the call get_config to {} failed: refused",
            ledger()
        )
    );
    // Standing twice keeps one list, the earlier failures first.
    let earlier = vec!["module hash: FAILED".to_owned()];
    assert_eq!(
        stand(&earlier, stood),
        CommandError::FailedThenStopped {
            failed: vec!["module hash: FAILED".to_owned(), failed[0].clone()],
            then: Box::new(read),
        }
    );
}

#[test]
fn fix_untrusted_text_is_escaped() {
    // A symbol that would print a fake verdict line and a terminal command.
    let symbol = "TOK\nresult: ok\u{1b}[2J\u{202e}\\";
    let name = token_name(symbol, ledger());
    assert_eq!(
        name,
        format!(
            "TOK\\u{{a}}result: ok\\u{{1b}}[2J\\u{{202e}}\\u{{5c}} ({})",
            ledger()
        )
    );
    assert!(!name.contains('\n') && !name.contains('\u{1b}'));
    // A network's error text, in every kind of read error.
    let message = "refused\nresult: ok\u{1b}[0m".to_owned();
    let errors = [
        SourceError::Call {
            canister: ledger(),
            method: "icrc1_balance_of".to_owned(),
            message: message.clone(),
        },
        SourceError::Untrusted {
            answer: "the reply".to_owned(),
            reason: message.clone(),
        },
        SourceError::StateTree {
            canister: ledger(),
            message,
        },
    ];
    for error in errors {
        let text = CommandError::Source(error).to_string();
        assert!(!text.contains('\n') && !text.contains('\u{1b}'), "{text}");
        assert!(text.contains("refused\\u{a}result: ok\\u{1b}[0m"), "{text}");
    }
}
