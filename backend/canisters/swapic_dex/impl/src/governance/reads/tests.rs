use std::future::Future;

use candid::Nat;
use futures::executor::block_on;
use ic_cdk::call::RejectCode;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use swapic_dex_core::journal::ErrorText;

use super::*;
use crate::governance::testkit::{canister_info, honest, honest_facts, lost, metadata};
use crate::testing::{ledger, LedgerCall, TestLedger, DEX};

const TIMEOUT: CallTimeout = CallTimeout { seconds: 120 };

fn reader(ledger: &TestLedger) -> Reader<'_, TestLedger> {
    Reader {
        ledger,
        timeout: TIMEOUT,
        dex: DEX,
    }
}

fn honest_ck_usdc(test: &TestLedger) {
    honest(test, "ckUSDC", 6, 10_000);
}

fn ck_usdc_facts() -> LedgerFacts {
    honest_facts("ckUSDC", 6, 10_000)
}

/// The facts of a ledger whose answers are `honest` except what `change` queues instead.
fn facts_with(change: impl FnOnce(&TestLedger)) -> Result<LedgerFacts, ReadError> {
    let test = TestLedger::new();
    change(&test);
    honest_ck_usdc(&test);
    block_on(reader(&test).facts(ledger(1)))
}

#[test]
fn an_approval_reads_everything_it_checks_with_the_bounded_wait() {
    let test = TestLedger::new();
    honest_ck_usdc(&test);
    assert_eq!(
        block_on(reader(&test).facts(ledger(1))),
        Ok(ck_usdc_facts())
    );
    let timeout = TIMEOUT;
    let ledger = ledger(1);
    let probe = reader(&test).probe();
    assert_eq!(
        test.calls(),
        vec![
            LedgerCall::Metadata { ledger, timeout },
            LedgerCall::Fee { ledger, timeout },
            LedgerCall::MintingAccount { ledger, timeout },
            LedgerCall::SupportedStandards { ledger, timeout },
            LedgerCall::CanisterInfo { ledger, timeout },
            LedgerCall::TransferFrom {
                ledger,
                arg: probe,
                timeout
            },
        ]
    );
}

/// The ICRC-2 check asks 1 token from a DEX account that approved no spender, to the DEX
/// itself, with no fee, memo or time, so a ledger that enforces allowances refuses it.
#[test]
fn the_icrc_2_check_asks_1_token_from_an_account_that_approved_no_spender() {
    let test = TestLedger::new();
    let probe = reader(&test).probe();
    assert_eq!(probe.amount, Nat::from(1u8));
    assert_eq!(probe.from.owner, DEX);
    assert_eq!(probe.from.subaccount, Some(PROBE_SUBACCOUNT));
    assert_eq!(probe.to.owner, DEX);
    assert_eq!(probe.to.subaccount, None);
    assert_eq!(probe.spender_subaccount, None);
    assert_eq!(
        (probe.fee, probe.memo, probe.created_at_time),
        (None, None, None)
    );
}

/// A ledger error of any kind answers the ICRC-2 check: the ledger has a working
/// `icrc2_transfer_from`. A block index means the ledger executed the check, moving 1 unit
/// from the check subaccount, which no allowance permits: it does not enforce allowances, and
/// the approval is refused.
#[test]
fn a_ledger_that_executes_the_icrc_2_check_is_refused() {
    let facts = facts_with(|test| test.reply_transfer_from(LedgerOutcome::Ok(Nat::from(5u8))));
    // The honest answers come after the Ok, so the check takes the Ok first.
    assert_eq!(facts, Err(ReadError::CheckExecuted));
    let busy = LedgerOutcome::LedgerError(TransferFromError::TemporarilyUnavailable);
    let facts = facts_with(|test| test.reply_transfer_from(busy));
    assert_eq!(facts, Ok(ck_usdc_facts()));
}

#[test]
fn a_ledger_without_icrc2_transfer_from_is_refused() {
    let callee_failed = LedgerOutcome::CalleeFailed {
        reject_code: RejectCode::CanisterError as u32,
        message: ErrorText::new("Canister has no update method 'icrc2_transfer_from'"),
    };
    assert_eq!(
        facts_with(|test| test.reply_transfer_from(callee_failed)),
        Err(ReadError::NoAnswer {
            method: "icrc2_transfer_from",
            why: NoReply::CalleeFailed { reject_code: 5 },
            message: ErrorText::new("Canister has no update method 'icrc2_transfer_from'"),
        })
    );
}

#[test]
fn every_call_without_a_reply_of_its_type_refuses_with_its_reason() {
    fn rejected<T>(reject_code: Option<u32>) -> LedgerOutcome<T> {
        LedgerOutcome::Rejected {
            reject_code,
            message: ErrorText::new("Canister is stopped"),
        }
    }
    let decode = LedgerOutcome::DecodeFailed {
        message: ErrorText::new("wrong type"),
    };
    let no_answer = |method, why, message: &str| {
        Err(ReadError::NoAnswer {
            method,
            why,
            message: ErrorText::new(message),
        })
    };
    let wait_ended = NoReply::WaitEnded { reject_code: 6 };
    assert_eq!(
        facts_with(|test| test.reply_metadata(lost())),
        no_answer("icrc1_metadata", wait_ended, "Call deadline has expired.")
    );
    assert_eq!(
        facts_with(|test| test.reply_fee(rejected(None))),
        no_answer(
            "icrc1_fee",
            NoReply::NotReached { reject_code: None },
            "Canister is stopped"
        )
    );
    assert_eq!(
        facts_with(|test| test.reply_minting_account(rejected(Some(2)))),
        no_answer(
            "icrc1_minting_account",
            NoReply::NotReached {
                reject_code: Some(2)
            },
            "Canister is stopped"
        )
    );
    assert_eq!(
        facts_with(|test| test.reply_supported_standards(decode)),
        no_answer(
            "icrc1_supported_standards",
            NoReply::Undecodable,
            "wrong type"
        )
    );
    assert_eq!(
        facts_with(|test| test.reply_canister_info(lost())),
        no_answer("canister_info", wait_ended, "Call deadline has expired.")
    );
}

/// The reads run at once: a ledger that never answers one of them ends that read when the
/// bounded wait ends, and nothing else waits for it.
#[test]
fn a_ledger_that_never_answers_ends_with_the_bounded_wait() {
    let test = TestLedger::new();
    let release = test.hold_canister_info();
    honest_ck_usdc(&test);
    let reader = reader(&test);
    let mut reads = Box::pin(reader.facts(ledger(1)));
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(reads.as_mut().poll(&mut context).is_pending());
    assert_eq!(test.calls().len(), 6);
    drop(release);
    let std::task::Poll::Ready(read) = reads.as_mut().poll(&mut context) else {
        panic!("the reads still wait");
    };
    assert_eq!(
        read,
        Err(ReadError::NoAnswer {
            method: "canister_info",
            why: NoReply::WaitEnded { reject_code: 6 },
            message: ErrorText::new("the test dropped the held reply"),
        })
    );
}

#[test]
fn metadata_must_hold_a_text_symbol_and_small_nat_decimals() {
    let metadata_reply = |entries: Vec<(String, MetadataValue)>| {
        facts_with(move |test| test.reply_metadata(LedgerOutcome::Ok(entries)))
    };
    let without = |key: &str| {
        let mut entries = metadata("ckUSDC", 6);
        entries.retain(|(name, _)| name != key);
        entries
    };
    let with = |key: &str, value: MetadataValue| {
        let mut entries = without(key);
        entries.push((key.to_owned(), value));
        entries
    };
    assert_eq!(
        metadata_reply(without(SYMBOL_KEY)),
        Err(ReadError::MissingMetadata { key: SYMBOL_KEY })
    );
    assert_eq!(
        metadata_reply(without(DECIMALS_KEY)),
        Err(ReadError::MissingMetadata { key: DECIMALS_KEY })
    );
    assert_eq!(
        metadata_reply(with(SYMBOL_KEY, MetadataValue::from(6u64))),
        Err(ReadError::BadMetadata { key: SYMBOL_KEY })
    );
    assert_eq!(
        metadata_reply(with(DECIMALS_KEY, MetadataValue::from("6"))),
        Err(ReadError::BadMetadata { key: DECIMALS_KEY })
    );
    assert_eq!(
        metadata_reply(with(DECIMALS_KEY, MetadataValue::from(256u64))),
        Err(ReadError::BadMetadata { key: DECIMALS_KEY })
    );
    let huge = Nat::from(u128::MAX) + Nat::from(1u8);
    assert_eq!(
        metadata_reply(with(DECIMALS_KEY, MetadataValue::Nat(huge))),
        Err(ReadError::BadMetadata { key: DECIMALS_KEY })
    );
    let mut first_wins = metadata("ckUSDC", 6);
    first_wins.push((SYMBOL_KEY.to_owned(), MetadataValue::from("other")));
    first_wins.push((DECIMALS_KEY.to_owned(), MetadataValue::from(18u64)));
    assert_eq!(metadata_reply(first_wins), Ok(ck_usdc_facts()));
    assert_eq!(
        metadata_reply(with(DECIMALS_KEY, MetadataValue::from(255u64))).map(|facts| facts.decimals),
        Ok(255)
    );
}

#[test]
fn a_fee_over_128_bits_is_refused() {
    let huge = Nat::from(u128::MAX) + Nat::from(1u8);
    let reply = huge.clone();
    assert_eq!(
        facts_with(move |test| test.reply_fee(LedgerOutcome::Ok(reply))),
        Err(ReadError::FeeTooLarge)
    );
    let test = TestLedger::new();
    test.reply_fee(LedgerOutcome::Ok(huge));
    assert_eq!(
        block_on(reader(&test).fee(ledger(1))),
        Err(ReadError::FeeTooLarge)
    );
}

#[test]
fn a_module_hash_must_have_32_bytes_and_an_empty_canister_has_none() {
    assert_eq!(
        facts_with(
            |test| test.reply_canister_info(LedgerOutcome::Ok(canister_info(Some(vec![1; 31]))))
        ),
        Err(ReadError::BadModuleHash { len: 31 })
    );
    assert_eq!(
        facts_with(|test| test.reply_canister_info(LedgerOutcome::Ok(canister_info(None))))
            .map(|facts| facts.module_hash),
        Ok(None)
    );
}

#[test]
fn a_ledger_without_minting_account_or_standards_still_answers() {
    let facts = facts_with(|test| {
        test.reply_minting_account(LedgerOutcome::Ok(None));
        test.reply_supported_standards(LedgerOutcome::Ok(Vec::new()));
    });
    assert_eq!(
        facts,
        Ok(LedgerFacts {
            minting_account: None,
            standards: Vec::new(),
            ..ck_usdc_facts()
        })
    );
}

#[test]
fn a_fee_read_asks_icrc1_fee_with_the_bounded_wait() {
    let test = TestLedger::new();
    test.reply_fee(LedgerOutcome::Ok(Nat::from(20u8)));
    test.reply_fee(lost());
    assert_eq!(block_on(reader(&test).fee(ledger(2))), Ok(20));
    assert_eq!(
        block_on(reader(&test).fee(ledger(2))),
        Err(ReadError::NoAnswer {
            method: "icrc1_fee",
            why: NoReply::WaitEnded { reject_code: 6 },
            message: ErrorText::new("Call deadline has expired."),
        })
    );
    assert_eq!(
        test.calls(),
        vec![
            LedgerCall::Fee {
                ledger: ledger(2),
                timeout: TIMEOUT
            };
            2
        ]
    );
}

#[test]
fn every_read_error_reads_as_text() {
    let no_answer = |why| ReadError::NoAnswer {
        method: "icrc1_fee",
        why,
        message: ErrorText::new("boom"),
    };
    let cases = [
        (
            no_answer(NoReply::WaitEnded { reject_code: 6 }),
            "icrc1_fee: no reply before the wait ended (reject code 6): boom",
        ),
        (
            no_answer(NoReply::CalleeFailed { reject_code: 5 }),
            "icrc1_fee: the canister failed the call (reject code 5): boom",
        ),
        (
            no_answer(NoReply::NotReached { reject_code: None }),
            "icrc1_fee: the call did not reach the canister (reject code none): boom",
        ),
        (
            no_answer(NoReply::NotReached {
                reject_code: Some(2),
            }),
            "icrc1_fee: the call did not reach the canister (reject code 2): boom",
        ),
        (
            no_answer(NoReply::Undecodable),
            "icrc1_fee: the reply does not decode: boom",
        ),
        (
            ReadError::MissingMetadata { key: SYMBOL_KEY },
            "icrc1_metadata has no icrc1:symbol",
        ),
        (
            ReadError::BadMetadata { key: DECIMALS_KEY },
            "icrc1_metadata holds icrc1:decimals with a value no ICRC-1 ledger has",
        ),
        (ReadError::FeeTooLarge, "icrc1_fee is larger than 128 bits"),
        (
            ReadError::BadModuleHash { len: 0 },
            "canister_info gave a module hash of 0 bytes, not 32",
        ),
        (
            ReadError::CheckExecuted,
            "icrc2_transfer_from: the ledger executed the ICRC-2 check, which no allowance \
             permits, so it does not enforce allowances",
        ),
    ];
    for (error, text) in cases {
        assert_eq!(error.text(), text);
    }
}

/// A reason a ledger supplies is cut to the length of every stored error text.
#[test]
fn a_long_reason_is_cut_short() {
    let long = "x".repeat(10_000);
    let facts = facts_with(|test| {
        test.reply_metadata(LedgerOutcome::CalleeFailed {
            reject_code: RejectCode::CanisterReject as u32,
            message: ErrorText::new(&long),
        })
    });
    let Err(ReadError::NoAnswer { message, .. }) = facts else {
        panic!("refused expected: {facts:?}");
    };
    assert!(message.as_str().len() <= 256, "{}", message.as_str().len());
}

/// A reject message of 256 control characters grows when it is escaped. It is escaped first
/// and cut after, so the refusal shows at most 256 bytes of it, and none cut inside an escape:
/// each control character takes five bytes, `\u{1}`.
#[test]
fn a_ledger_message_of_control_characters_stays_within_its_cap_after_escaping() {
    let error = ReadError::NoAnswer {
        method: "icrc1_fee",
        why: NoReply::Undecodable,
        message: ErrorText::new(&"\u{1}".repeat(256)),
    };
    let text = error.text();
    let shown = text
        .strip_prefix("icrc1_fee: the reply does not decode: ")
        .unwrap();
    assert!(shown.len() <= ErrorText::MAX_BYTES, "{}", shown.len());
    assert_eq!(shown, r"\u{1}".repeat(51));
}

/// A ledger's reject message shows in the refusal as plain text, as the proposer and the SNS
/// read it: its hidden characters escaped, so it can add no line and turn nothing around, and
/// no markdown escape, which plain text would show as stray backslashes.
#[test]
fn a_ledger_message_shows_plain_in_the_refusal() {
    let error = ReadError::NoAnswer {
        method: "icrc1_fee",
        why: NoReply::CalleeFailed { reject_code: 5 },
        message: ErrorText::new("boom\n2. Pause swaps\u{202E} **x** [y](z) # h"),
    };
    assert_eq!(
        error.text(),
        concat!(
            "icrc1_fee: the canister failed the call (reject code 5): ",
            r"boom\u{a}2. Pause swaps\u{202e} **x** [y](z) # h"
        )
    );
}

/// CR12: DFINITY's ledger checks the allowance against the amount plus the fee before it
/// reads a balance. With a fee of 0, a check of 0 tokens passed that test and trapped once
/// anyone had sent the probe account a unit, which blocked the approval. The check asks 1
/// token, so the allowance test refuses it whatever the fee, and a zero-fee token is approved.
#[test]
fn fix_zero_fee_token_approval_cannot_be_blocked() {
    let test = TestLedger::new();
    honest(&test, "ZERO", 8, 0);
    assert_eq!(
        block_on(reader(&test).facts(ledger(1))),
        Ok(honest_facts("ZERO", 8, 0))
    );
    let probes: Vec<TransferFromArgs> = test
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::TransferFrom { arg, .. } => Some(arg),
            _ => None,
        })
        .collect();
    let [probe] = probes.as_slice() else {
        panic!("one ICRC-2 check expected: {probes:?}");
    };
    assert_eq!(probe.amount, Nat::from(1u8));
    assert_eq!(
        probe.from,
        IcrcAccount {
            owner: DEX,
            subaccount: Some(PROBE_SUBACCOUNT)
        }
    );
}
