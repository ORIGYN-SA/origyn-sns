use std::convert::Infallible;

use candid::{CandidType, Nat, Principal};
use ic_cdk::call::{
    CallErrorExt, CallFailed, CallPerformFailed, CallRejected, InsufficientLiquidCycleBalance,
    RejectCode,
};
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;

use super::*;

fn encode<T: CandidType>(value: &T) -> Vec<u8> {
    candid::encode_one(value).unwrap()
}

fn leb128(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Candid type codes, as one signed LEB128 byte each.
const NULL: u8 = 0x7F;
const OPT: u8 = 0x6E;
const VEC: u8 = 0x6D;

fn rejected(code: u32, message: &str) -> CallFailed {
    CallFailed::CallRejected(CallRejected::with_rejection(code, message.to_string()))
}

#[test]
fn a_ledger_ok_reply_decodes_to_ok() {
    let reply = encode(&Ok::<Nat, TransferError>(Nat::from(42u8)));
    assert_eq!(
        result_outcome::<Nat, TransferError>(&reply),
        LedgerOutcome::Ok(Nat::from(42u8))
    );
}

#[test]
fn a_ledger_error_reply_decodes_to_the_ledger_error() {
    let error = TransferFromError::InsufficientAllowance {
        allowance: Nat::from(7u8),
    };
    let reply = encode(&Err::<Nat, TransferFromError>(error.clone()));
    assert_eq!(
        result_outcome::<Nat, TransferFromError>(&reply),
        LedgerOutcome::LedgerError(error)
    );
}

#[test]
fn a_reply_of_another_type_is_a_decode_failure() {
    let reply = encode(&"not a result".to_string());
    assert!(matches!(
        result_outcome::<Nat, TransferError>(&reply),
        LedgerOutcome::DecodeFailed { .. }
    ));
    assert!(matches!(
        value_outcome::<Nat>(&reply),
        LedgerOutcome::DecodeFailed { .. }
    ));
}

#[test]
fn bytes_that_are_not_candid_are_a_decode_failure() {
    for reply in [
        Vec::new(),
        b"DIDL".to_vec(),
        vec![0xFF; 64],
        b"DIDL\x00\x00".to_vec(),
    ] {
        assert!(matches!(
            value_outcome::<Nat>(&reply),
            LedgerOutcome::DecodeFailed { .. }
        ));
        assert!(matches!(
            result_outcome::<Nat, TransferError>(&reply),
            LedgerOutcome::DecodeFailed { .. }
        ));
    }
}

#[test]
fn plain_value_replies_decode() {
    assert_eq!(
        value_outcome::<Nat>(&encode(&Nat::from(10_000u32))),
        LedgerOutcome::Ok(Nat::from(10_000u32))
    );
    let account = Account {
        owner: Principal::from_slice(&[1; 29]),
        subaccount: Some([2; 32]),
    };
    assert_eq!(
        value_outcome::<Option<Account>>(&encode(&Some(account))),
        LedgerOutcome::Ok(Some(account))
    );
    let metadata = vec![
        (
            "icrc1:symbol".to_string(),
            MetadataValue::Text("OGY".to_string()),
        ),
        (
            "icrc1:decimals".to_string(),
            MetadataValue::Nat(Nat::from(8u8)),
        ),
    ];
    assert_eq!(
        value_outcome::<Vec<(String, MetadataValue)>>(&encode(&metadata)),
        LedgerOutcome::Ok(metadata)
    );
}

#[test]
fn a_standard_record_reads_back_as_written() {
    let standards = vec![StandardRecord {
        name: "ICRC-2".to_string(),
        url: "https://github.com/dfinity/ICRC-1/tree/main/standards/ICRC-2".to_string(),
    }];
    assert_eq!(
        value_outcome::<Vec<StandardRecord>>(&encode(&standards)),
        LedgerOutcome::Ok(standards.clone())
    );
}

#[test]
fn an_unknown_field_of_a_standard_record_is_skipped() {
    #[derive(CandidType)]
    struct NewerRecord {
        name: String,
        url: String,
        extra: u64,
    }
    let reply = encode(&vec![NewerRecord {
        name: "ICRC-2".to_string(),
        url: "https://example.org".to_string(),
        extra: 5,
    }]);
    assert_eq!(
        value_outcome::<Vec<StandardRecord>>(&reply),
        LedgerOutcome::Ok(vec![StandardRecord {
            name: "ICRC-2".to_string(),
            url: "https://example.org".to_string(),
        }])
    );
}

#[test]
fn a_reply_that_costs_too_much_to_decode_is_refused() {
    // `vec null` with ten million elements: no bytes per element, a lot of work.
    let mut reply = b"DIDL\x01".to_vec();
    reply.extend([VEC, NULL, 0x01, 0x00]);
    reply.extend(leb128(10_000_000));
    let outcome = value_outcome::<Vec<()>>(&reply);
    assert!(
        matches!(outcome, LedgerOutcome::DecodeFailed { .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_reply_that_costs_too_much_to_skip_is_refused() {
    // `opt vec null` read as an optional account: the value does not match, so the decoder
    // would skip ten million elements to return `null`.
    let mut reply = b"DIDL\x02".to_vec();
    reply.extend([OPT, 0x01, VEC, NULL, 0x01, 0x00, 0x01]);
    reply.extend(leb128(10_000_000));
    let outcome = value_outcome::<Option<Account>>(&reply);
    assert!(
        matches!(outcome, LedgerOutcome::DecodeFailed { .. }),
        "{outcome:?}"
    );
}

/// A reply of `null : opt null` with a type table of `entries` entries.
fn reply_with_type_table(entries: usize) -> Vec<u8> {
    let mut reply = b"DIDL".to_vec();
    reply.extend(leb128(entries as u64));
    for _ in 0..entries {
        reply.extend([OPT, NULL]);
    }
    reply.extend([0x01, 0x00, 0x00]);
    reply
}

#[test]
fn a_type_table_longer_than_the_limit_is_refused() {
    assert_eq!(
        value_outcome::<Option<()>>(&reply_with_type_table(MAX_TYPE_LEN)),
        LedgerOutcome::Ok(None)
    );
    assert!(matches!(
        value_outcome::<Option<()>>(&reply_with_type_table(MAX_TYPE_LEN + 1)),
        LedgerOutcome::DecodeFailed { .. }
    ));
}

#[test]
fn an_honest_reply_near_the_reply_size_limit_decodes() {
    let metadata: Vec<(String, MetadataValue)> = (0..1_000)
        .map(|i| {
            (
                format!("key{i}"),
                MetadataValue::Blob(vec![7; 1_900].into()),
            )
        })
        .collect();
    let reply = encode(&metadata);
    assert!(reply.len() > 1_900_000);
    assert_eq!(
        value_outcome::<Vec<(String, MetadataValue)>>(&reply),
        LedgerOutcome::Ok(metadata)
    );
}

#[test]
fn decode_failures_keep_a_bounded_message() {
    let LedgerOutcome::DecodeFailed { message } = value_outcome::<Nat>(&[0xFF; 10]) else {
        panic!("garbage decoded");
    };
    assert!(!message.as_str().is_empty());
    assert!(message.as_str().len() <= ErrorText::MAX_BYTES);
}

#[test]
fn a_lost_reply_or_an_ended_wait_is_unknown() {
    let outcome = failed_outcome::<Nat, TransferError>(&rejected(
        RejectCode::SysUnknown as u32,
        "deadline expired",
    ));
    let LedgerOutcome::Unknown {
        reject_code,
        message,
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(reject_code, 6);
    assert!(message.as_str().contains("deadline expired"));
}

#[test]
fn a_reject_code_this_code_does_not_know_is_unknown() {
    for code in [0, 7, 99, u32::MAX] {
        assert!(
            matches!(
                failed_outcome::<Nat, TransferError>(&rejected(code, "new code")),
                LedgerOutcome::Unknown { reject_code, .. } if reject_code == code
            ),
            "code {code}"
        );
    }
}

#[test]
fn a_reject_before_the_ledger_ran_is_rejected_with_its_code() {
    for code in [
        RejectCode::SysFatal,
        RejectCode::SysTransient,
        RejectCode::DestinationInvalid,
    ] {
        let outcome =
            failed_outcome::<Nat, Infallible>(&rejected(code as u32, "ledger queue is full"));
        let LedgerOutcome::Rejected {
            reject_code,
            message,
        } = outcome
        else {
            panic!("{code:?}: {outcome:?}");
        };
        assert_eq!(reject_code, Some(code as u32));
        assert!(message.as_str().contains("ledger queue is full"));
    }
}

#[test]
fn a_reject_or_trap_of_the_ledger_itself_is_a_callee_failure() {
    // A ledger can commit a transfer, await a call of its own and then trap or reject: these
    // codes do not prove that the transfer did not happen.
    for code in [RejectCode::CanisterReject, RejectCode::CanisterError] {
        let outcome =
            failed_outcome::<Nat, TransferError>(&rejected(code as u32, "ledger trapped"));
        let LedgerOutcome::CalleeFailed {
            reject_code,
            message,
        } = outcome
        else {
            panic!("{code:?}: {outcome:?}");
        };
        assert_eq!(reject_code, code as u32);
        assert!(message.as_str().contains("ledger trapped"));
    }
}

/// Which outcome `failed_outcome` gives a reject with `code`.
fn outcome_name(code: u32) -> &'static str {
    match failed_outcome::<Nat, Infallible>(&rejected(code, "reject")) {
        LedgerOutcome::Rejected { .. } => "rejected",
        LedgerOutcome::CalleeFailed { .. } => "callee failed",
        LedgerOutcome::Unknown { .. } => "unknown",
        other => panic!("code {code}: {other:?}"),
    }
}

#[test]
fn every_reject_code_has_its_outcome() {
    let outcomes: Vec<(u32, &str)> = (0..=7).map(|code| (code, outcome_name(code))).collect();
    assert_eq!(
        outcomes,
        [
            (0, "unknown"),
            (1, "rejected"),
            (2, "rejected"),
            (3, "rejected"),
            (4, "callee failed"),
            (5, "callee failed"),
            (6, "unknown"),
            (7, "unknown"),
        ]
    );
}

#[test]
fn only_the_rejects_ic_cdk_calls_clean_are_rejected() {
    for code in (0..=7).chain([99, u32::MAX]) {
        let failure = rejected(code, "reject");
        assert_eq!(
            outcome_name(code) == "rejected",
            failure.is_clean_reject(),
            "code {code}"
        );
    }
}

#[test]
fn a_call_that_was_never_sent_is_rejected_without_a_code() {
    let not_sent = [
        CallFailed::CallPerformFailed(CallPerformFailed),
        CallFailed::InsufficientLiquidCycleBalance(InsufficientLiquidCycleBalance {
            available: 1,
            required: 2,
        }),
    ];
    for failure in not_sent {
        assert!(
            matches!(
                failed_outcome::<Nat, Infallible>(&failure),
                LedgerOutcome::Rejected {
                    reject_code: None,
                    ..
                }
            ),
            "{failure:?}"
        );
    }
}

#[test]
fn a_long_reject_message_is_cut_to_the_error_text_limit() {
    let long = "x".repeat(10_000);
    for code in [2, 5, 6] {
        let message = match failed_outcome::<Nat, Infallible>(&rejected(code, &long)) {
            LedgerOutcome::Rejected { message, .. }
            | LedgerOutcome::CalleeFailed { message, .. }
            | LedgerOutcome::Unknown { message, .. } => message,
            other => panic!("{other:?}"),
        };
        assert_eq!(message.as_str().len(), ErrorText::MAX_BYTES, "code {code}");
    }
}
