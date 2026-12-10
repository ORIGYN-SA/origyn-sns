use swapic_dex_core::types::{LedgerKind, TokenId};

use super::*;
use crate::log::{self, DEFAULT_MAX_EVENTS};
use crate::source::CanisterInfo;
use crate::testkit::{account, dex_hash, dex_id, hash, user, FakeDex, FakeSource};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn checked(dex: FakeDex) -> CheckedLog {
    run(log::download(
        &FakeSource::new(dex),
        Vec::new(),
        DEFAULT_MAX_EVENTS,
    ))
    .unwrap()
}

/// The pin an earlier run of `dex` prints: its events and its tip.
fn pin_of(dex: &FakeDex) -> TipPin {
    TipPin {
        events: u64::try_from(dex.blocks.len()).unwrap(),
        tip: Hash256(dex.tip),
    }
}

fn report(log: &CheckedLog, tip: Option<TipPin>) -> LogReport {
    let pins = Pins {
        code: CodeCheck {
            found: Some(dex_hash()),
            expected: None,
        },
        tip,
    };
    LogReport::new(RootKey::Mainnet, log, &pins)
}

#[test]
fn a_pin_reads_as_events_and_tip() {
    let tip = hash(7);
    assert_eq!(format!("12:{tip}").parse(), Ok(TipPin { events: 12, tip }));
    assert_eq!(format!("0:0x{tip}").parse(), Ok(TipPin { events: 0, tip }));
    for (text, error, message) in [
        (
            "12".to_owned(),
            TipPinError::NoColon {
                text: "12".to_owned(),
            },
            "\"12\" is not N:HASH, the events and the tip of an earlier run's \"event log\" line",
        ),
        (
            format!("many:{tip}"),
            TipPinError::Events {
                text: "many".to_owned(),
            },
            "\"many\" is not a number of events",
        ),
        (
            "-1:00".to_owned(),
            TipPinError::Events {
                text: "-1".to_owned(),
            },
            "\"-1\" is not a number of events",
        ),
        (
            "12:ab".to_owned(),
            TipPinError::Hash(HashError::Length { len: 1 }),
            "a hash has 32 bytes, not 1",
        ),
    ] {
        assert_eq!(text.parse::<TipPin>(), Err(error.clone()), "{text}");
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn a_log_that_only_grew_passes_its_pin() {
    let mut dex = FakeDex::session();
    let pin = pin_of(&dex);
    dex.deposit(TokenId(0), account(4, None), 77);
    dex.deposit(TokenId(1), account(4, None), 88);
    let log = checked(dex);
    assert_eq!(history(&log, Some(pin)), HistoryCheck::Grew { pin });
    // The pin of the log as it is now passes too.
    let now = TipPin {
        events: log.event_count(),
        tip: log.tip,
    };
    assert_eq!(history(&log, Some(now)), HistoryCheck::Grew { pin: now });

    let report = report(&log, Some(pin));
    assert!(report.passed());
    assert_eq!(
        report.lines()[2],
        format!(
            "history: the first {} events chain to {}, as in the earlier run: the log only grew since",
            pin.events, pin.tip
        )
    );
}

#[test]
fn a_rewritten_history_fails_its_pin() {
    let earlier = FakeDex::session();
    let pin = pin_of(&earlier);
    // Another history from the same install: the same approvals in the other order, then
    // as many events again.
    let mut rewritten = FakeDex::installed();
    rewritten.approve(2, LedgerKind::Other);
    rewritten.approve(1, LedgerKind::Dfinity);
    while rewritten.blocks.len() < earlier.blocks.len() + 2 {
        rewritten.deposit(TokenId(0), account(1, None), 10);
    }
    let log = checked(rewritten);
    let HistoryCheck::Rewritten { found, .. } = history(&log, Some(pin)) else {
        panic!("a rewritten history passed its pin");
    };
    assert_ne!(found, pin.tip);

    let report = report(&log, Some(pin));
    assert!(!report.passed());
    assert_eq!(
        report.lines()[2],
        format!(
            "history: the first {} events chain to {found}, the earlier run saw {}: the history was rewritten: FAILED",
            pin.events, pin.tip
        )
    );
}

#[test]
fn a_log_shorter_than_its_pin_fails() {
    let dex = FakeDex::session();
    let pin = TipPin {
        events: u64::try_from(dex.blocks.len()).unwrap() + 1,
        tip: Hash256(dex.tip),
    };
    let log = checked(dex);
    assert_eq!(history(&log, Some(pin)), HistoryCheck::Shorter { pin });
    let report = report(&log, Some(pin));
    assert!(!report.passed());
    assert_eq!(
        report.lines()[2],
        format!(
            "history: the earlier run saw {} events and the log has {}: the history was rewritten: FAILED",
            pin.events,
            log.event_count()
        )
    );
    // A count past what memory can hold is shorter too.
    let far = TipPin {
        events: u64::MAX,
        tip: pin.tip,
    };
    assert_eq!(history(&log, Some(far)), HistoryCheck::Shorter { pin: far });
}

#[test]
fn a_pin_of_no_events_is_the_zero_parent() {
    let log = checked(FakeDex::session());
    let zero = TipPin {
        events: 0,
        tip: Hash256(GENESIS_PARENT),
    };
    assert_eq!(history(&log, Some(zero)), HistoryCheck::Grew { pin: zero });
    let other = TipPin {
        events: 0,
        tip: hash(1),
    };
    assert_eq!(
        history(&log, Some(other)),
        HistoryCheck::Rewritten {
            pin: other,
            found: Hash256(GENESIS_PARENT)
        }
    );
}

#[test]
fn without_a_pin_the_line_says_so_and_gives_the_pin_of_this_run() {
    let log = checked(FakeDex::session());
    let report = report(&log, None);
    assert_eq!(report.history, HistoryCheck::NotPinned);
    assert!(report.passed());
    assert_eq!(
        report.lines(),
        vec![
            format!(
                "event log: {} events, tip {}, certified by the IC (mainnet root key, built in) and chained from the first event",
                log.event_count(),
                log.tip
            ),
            format!(
                "module hash: {}; the code was not checked against an expected hash (--expect-module-hash)",
                dex_hash()
            ),
            format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {}:{}",
                log.event_count(),
                log.tip
            ),
        ]
    );
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["history"]["status"], "not_pinned");
    assert_eq!(value["module_hash"]["found"], dex_hash().to_string());
    assert_eq!(value["module_hash"]["expected"], serde_json::Value::Null);
}

#[test]
fn the_code_is_read_with_one_state_tree_read_and_checked_when_expected() {
    let source = FakeSource::session();
    let code = run(read_code(&source, None)).unwrap();
    assert_eq!(
        code,
        CodeCheck {
            found: Some(dex_hash()),
            expected: None
        }
    );
    assert!(code.passed());
    assert_eq!(*source.calls.borrow(), vec!["read_state"]);

    let expected = run(read_code(&source, Some(dex_hash()))).unwrap();
    assert!(expected.passed());
    assert_eq!(
        expected.line(),
        format!("module hash: {}, as expected", dex_hash())
    );

    let other = run(read_code(&source, Some(hash(0x55)))).unwrap();
    assert!(!other.passed());
    assert_eq!(
        other.line(),
        format!(
            "module hash: expected {}, the certified state tree has {}: FAILED",
            hash(0x55),
            dex_hash()
        )
    );

    source.canisters.borrow_mut().insert(
        dex_id(),
        Some(CanisterInfo {
            module_hash: None,
            controllers: vec![user(1)],
        }),
    );
    let none = run(read_code(&source, Some(dex_hash()))).unwrap();
    assert_eq!(none.found, None);
    assert_eq!(
        none.line(),
        format!(
            "module hash: expected {}, the certified state tree has no code: FAILED",
            dex_hash()
        )
    );
    assert_eq!(
        run(read_code(&source, None)).unwrap().line(),
        "module hash: no code; the code was not checked against an expected hash (--expect-module-hash)"
    );
}

#[test]
fn a_failed_code_read_is_the_read_error() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    assert!(matches!(
        run(read_code(&source, None)),
        Err(SourceError::Call { .. })
    ));
    let source = FakeSource::session();
    source.untrusted.set(Some("read_state"));
    assert!(matches!(
        run(read_code(&source, None)),
        Err(SourceError::Untrusted { .. })
    ));
}

#[test]
fn an_unexpected_module_hash_fails_the_report() {
    let log = checked(FakeDex::session());
    let pins = Pins {
        code: CodeCheck {
            found: Some(dex_hash()),
            expected: Some(hash(0x55)),
        },
        tip: None,
    };
    let report = LogReport::new(RootKey::Mainnet, &log, &pins);
    assert!(!report.passed());
    assert!(report.lines()[1].ends_with(": FAILED"));
}
