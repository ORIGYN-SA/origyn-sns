use swapic_dex_core::store::ApplyError;
use swapic_dex_core::types::{EventId, TokenId};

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
        CommandError::BalanceTooLarge {
            ledger: ledger(),
            balance: "1".repeat(40),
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
    assert_eq!(codes, vec![1, 2, 2, 1, 1, 1, 1, 2, 1, 2, 2, 2]);
}

#[test]
fn every_error_reads_as_one_plain_sentence() {
    let texts: Vec<String> = every_error().iter().map(ToString::to_string).collect();
    let ones = "11".repeat(32);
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
            format!(
                "the ledger {} answered a balance of {}, which does not fit 128 bits",
                ledger(),
                &ones[..40]
            ),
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
