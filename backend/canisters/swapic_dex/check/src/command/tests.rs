use swapic_dex_core::store::ApplyError;
use swapic_dex_core::types::{EventId, TokenId};

use super::*;

fn ledger() -> Principal {
    Principal::from_slice(&[0x1E, 1])
}

fn source_error() -> SourceError {
    SourceError::Certificate {
        message: "bad".to_owned(),
    }
}

fn every_error() -> Vec<CommandError> {
    vec![
        CommandError::Source(source_error()),
        CommandError::Log(LogFailure::NoCertificate),
        CommandError::Replay(ReplayError::Apply {
            event: EventId(4),
            error: ApplyError::TokenLedgerChanged(TokenId(9)),
        }),
        CommandError::Holdings(Violation::HoldingsOverflow { token: TokenId(1) }),
        CommandError::KeptChanging { attempts: 3 },
        CommandError::BalanceTooLarge {
            ledger: ledger(),
            balance: "1".repeat(40),
        },
        CommandError::NotApproved { ledger: ledger() },
        CommandError::AckMismatch {
            ledger: ledger(),
            given: Hash256([1; 32]),
            running: Some(Hash256([2; 32])),
        },
        CommandError::AckMismatch {
            ledger: ledger(),
            given: Hash256([1; 32]),
            running: None,
        },
    ]
}

#[test]
fn a_failed_check_exits_1_and_a_read_or_usage_error_exits_2() {
    let codes: Vec<u8> = every_error().iter().map(CommandError::exit_code).collect();
    assert_eq!(codes, vec![2, 1, 1, 1, 2, 1, 2, 2, 2]);
}

#[test]
fn every_error_reads_as_one_plain_sentence() {
    let texts: Vec<String> = every_error().iter().map(ToString::to_string).collect();
    let ones = "11".repeat(32);
    let twos = "02".repeat(32);
    let given = "01".repeat(32);
    assert_eq!(
        texts,
        vec![
            "the certificate failed: bad".to_owned(),
            "the event log fails its check: the DEX sent no certificate with the tip hash"
                .to_owned(),
            "the events do not rebuild a state: the changes of event 4 do not apply: TokenLedgerChanged(TokenId(9))".to_owned(),
            "the books do not add up within 128 bits: HoldingsOverflow { token: TokenId(1) }"
                .to_owned(),
            "the DEX wrote new events while the tool read it, 3 times in a row; run the command again".to_owned(),
            format!(
                "the ledger {} answered a balance of {}, which does not fit 128 bits",
                ledger(),
                &ones[..40]
            ),
            format!("{} is not an approved token's ledger", ledger()),
            format!(
                "the ledger {} runs the code {twos}, not {given}; nothing was recorded",
                ledger()
            ),
            format!(
                "the ledger {} has no code, not {given}; nothing was recorded",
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
