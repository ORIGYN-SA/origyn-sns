use candid::Nat;
use swapic_dex_core::replay::ReplayError;
use swapic_dex_core::store::Store;

use super::*;
use crate::log::DEFAULT_MAX_EVENTS;
use crate::pins::{CodeCheck, Pins};
use crate::source::SourceError;
use crate::testkit::{
    self, account, code_check, dex_hash, governance, hash, ledger, pins, FakeDex, FakeSource,
};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn outcome(source: &FakeSource) -> SolvencyOutcome {
    run(solvency(source, DEFAULT_MAX_EVENTS, &pins())).unwrap()
}

/// The result of token `n` (ledger `n`).
fn token_of(outcome: &SolvencyOutcome, n: u8) -> TokenSolvency {
    outcome
        .tokens
        .iter()
        .find(|token| token.ledger == ledger(n))
        .cloned()
        .unwrap()
}

/// Ledger `n` holds `balance` for the DEX.
fn set_ledger(source: &FakeSource, n: u8, balance: u128) {
    source
        .ledger_balances
        .borrow_mut()
        .insert(ledger(n), Nat::from(balance));
}

#[test]
fn a_ledger_that_holds_the_books_is_exact() {
    let source = FakeSource::session();
    let outcome = outcome(&source);
    assert!(outcome.passed());
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    assert_eq!(outcome.log.events, events);
    let books = source.dex.borrow().books(TokenId(0));
    let books2 = source.dex.borrow().books(TokenId(1));
    let token = token_of(&outcome, 1);
    assert_eq!(
        token,
        TokenSolvency {
            ledger: ledger(1),
            symbol: "TOK1".to_owned(),
            ledger_balance: books,
            books,
            open_withdrawals: 0,
            open_deposits: 0,
            lower_bound: books,
            upper_bound: books,
            standing: Standing::Exact,
        }
    );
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
                governance()
            ),
            format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {events}:{}",
                outcome.log.tip
            ),
            format!(
                "TOK1 ({}): ledger {books}, books {books}, no open transfer: exact",
                ledger(1)
            ),
            format!(
                "TOK2 ({}): ledger {books2}, books {books2}, no open transfer: exact",
                ledger(2)
            ),
            "result: ok".to_owned(),
        ]
    );
}

#[test]
fn a_ledger_short_by_one_unit_is_a_shortfall() {
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(0));
    set_ledger(&source, 1, books - 1);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    let token = token_of(&outcome, 1);
    assert_eq!(token.standing, Standing::Shortfall { missing: 1 });
    assert_eq!(
        token.line(),
        format!(
            "TOK1 ({}): ledger {}, books {books}, open withdrawals 0, open deposits 0, allowed {books} to {books}: SHORTFALL of 1",
            ledger(1),
            books - 1
        )
    );
    assert_eq!(
        outcome.lines().last().unwrap(),
        "result: FAILED, 1 tokens short"
    );
}

#[test]
fn a_surplus_is_information_only() {
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(1));
    set_ledger(&source, 2, books + 5);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    let token = token_of(&outcome, 2);
    assert_eq!(token.standing, Standing::Surplus { extra: 5 });
    assert!(token
        .line()
        .ends_with(": surplus of 5, for information only"));
    assert_eq!(outcome.lines().last().unwrap(), "result: ok");
}

/// The session with an open withdrawal of 1_000 plus a fee of 10 in token 0.
fn open_withdrawal() -> (FakeSource, u128) {
    let mut dex = FakeDex::session();
    dex.withdraw(TokenId(0), account(1, None), 1_000, 10);
    let books = dex.books(TokenId(0));
    (FakeSource::new(dex), books)
}

/// The session with an open deposit of 500 in token 0 whose answer was lost.
fn open_deposit() -> (FakeSource, u128) {
    let mut dex = FakeDex::session();
    dex.deposit_lost(TokenId(0), account(3, None), 500);
    let books = dex.books(TokenId(0));
    (FakeSource::new(dex), books)
}

#[test]
fn hardening_74_open_withdrawal_not_executed_yet_passes() {
    let (source, books) = open_withdrawal();
    set_ledger(&source, 1, books);
    let token = token_of(&outcome(&source), 1);
    assert_eq!(token.open_withdrawals, 1_010);
    assert_eq!(token.lower_bound, books - 1_010);
    assert_eq!(token.upper_bound, books);
    assert_eq!(token.standing, Standing::WithinBounds);
    assert_eq!(
        token.line(),
        format!(
            "TOK1 ({}): ledger {books}, books {books}, open withdrawals 1010, open deposits 0, allowed {} to {books}: within the bounds",
            ledger(1),
            books - 1_010
        )
    );
}

#[test]
fn hardening_74_open_withdrawal_executed_at_the_lower_bound_passes() {
    let (source, books) = open_withdrawal();
    set_ledger(&source, 1, books - 1_010);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(token_of(&outcome, 1).standing, Standing::WithinBounds);
}

#[test]
fn hardening_74_open_withdrawal_one_unit_below_the_lower_bound_is_a_shortfall() {
    let (source, books) = open_withdrawal();
    set_ledger(&source, 1, books - 1_011);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        token_of(&outcome, 1).standing,
        Standing::Shortfall { missing: 1 }
    );
}

#[test]
fn hardening_74_open_withdrawal_one_unit_above_the_upper_bound_is_a_surplus() {
    let (source, books) = open_withdrawal();
    set_ledger(&source, 1, books + 1);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(
        token_of(&outcome, 1).standing,
        Standing::Surplus { extra: 1 }
    );
}

#[test]
fn hardening_74_open_deposit_not_landed_yet_passes() {
    let (source, books) = open_deposit();
    set_ledger(&source, 1, books);
    let token = token_of(&outcome(&source), 1);
    assert_eq!(token.open_deposits, 500);
    assert_eq!(token.lower_bound, books);
    assert_eq!(token.upper_bound, books + 500);
    assert_eq!(token.standing, Standing::WithinBounds);
}

#[test]
fn hardening_74_open_deposit_landed_at_the_upper_bound_passes() {
    let (source, books) = open_deposit();
    set_ledger(&source, 1, books + 500);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(token_of(&outcome, 1).standing, Standing::WithinBounds);
}

#[test]
fn hardening_74_open_deposit_one_unit_above_the_upper_bound_is_a_surplus() {
    let (source, books) = open_deposit();
    set_ledger(&source, 1, books + 501);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(
        token_of(&outcome, 1).standing,
        Standing::Surplus { extra: 1 }
    );
}

#[test]
fn hardening_74_open_deposit_one_unit_below_the_lower_bound_is_a_shortfall() {
    let (source, books) = open_deposit();
    set_ledger(&source, 1, books - 1);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        token_of(&outcome, 1).standing,
        Standing::Shortfall { missing: 1 }
    );
}

#[test]
fn hardening_74_open_withdrawals_and_deposits_widen_both_bounds() {
    let mut dex = FakeDex::session();
    dex.withdraw(TokenId(0), account(1, None), 1_000, 10);
    dex.withdraw(TokenId(0), account(1, None), 2_000, 10);
    dex.deposit_lost(TokenId(0), account(3, None), 500);
    dex.deposit_lost(TokenId(0), account(4, None), 700);
    let books = dex.books(TokenId(0));
    let source = FakeSource::new(dex);
    for (balance, standing) in [
        (books - 3_020, Standing::WithinBounds),
        (books + 1_200, Standing::WithinBounds),
        (books - 3_021, Standing::Shortfall { missing: 1 }),
        (books + 1_201, Standing::Surplus { extra: 1 }),
    ] {
        set_ledger(&source, 1, balance);
        let token = token_of(&outcome(&source), 1);
        assert_eq!(token.open_withdrawals, 3_020);
        assert_eq!(token.open_deposits, 1_200);
        assert_eq!(token.standing, standing, "ledger {balance}");
    }
}

#[test]
fn hardening_74_a_stuck_withdrawal_counts_as_open() {
    let mut dex = FakeDex::session();
    let transfer = dex.withdraw(TokenId(0), account(1, None), 1_000, 10);
    dex.stick(transfer);
    let books = dex.books(TokenId(0));
    let source = FakeSource::new(dex);
    set_ledger(&source, 1, books - 1_010);
    assert_eq!(
        token_of(&outcome(&source), 1).standing,
        Standing::WithinBounds
    );
    set_ledger(&source, 1, books - 1_011);
    assert_eq!(
        token_of(&outcome(&source), 1).standing,
        Standing::Shortfall { missing: 1 }
    );
}

#[test]
fn hardening_74_a_stuck_deposit_counts_as_open() {
    let mut dex = FakeDex::session();
    let transfer = dex.deposit_lost(TokenId(0), account(3, None), 500);
    dex.stick(transfer);
    let books = dex.books(TokenId(0));
    let source = FakeSource::new(dex);
    set_ledger(&source, 1, books + 500);
    assert_eq!(
        token_of(&outcome(&source), 1).standing,
        Standing::WithinBounds
    );
    set_ledger(&source, 1, books + 501);
    assert_eq!(
        token_of(&outcome(&source), 1).standing,
        Standing::Surplus { extra: 1 }
    );
}

#[test]
fn hardening_74_open_transfers_of_one_token_leave_the_other_exact() {
    let (source, _) = open_withdrawal();
    let outcome = outcome(&source);
    assert_eq!(token_of(&outcome, 2).standing, Standing::Exact);
}

#[test]
fn a_balance_past_128_bits_is_not_read() {
    let source = FakeSource::session();
    let balance = Nat::from(u128::MAX) + Nat::from(1_u8);
    source
        .ledger_balances
        .borrow_mut()
        .insert(ledger(1), balance.clone());
    let outcome = outcome(&source);
    assert_eq!(outcome.exit_code(), 2);
    assert_eq!(
        outcome.unread,
        vec![UnreadLedger {
            ledger: ledger(1),
            symbol: "TOK1".to_owned(),
            reason: format!(
                "the ledger answered a balance of {}, which does not fit 128 bits",
                balance.0.to_str_radix(10)
            ),
        }]
    );
    assert_eq!(token_of(&outcome, 2).standing, Standing::Exact);
}

#[test]
fn books_past_128_bits_fail() {
    let mut dex = FakeDex::session();
    dex.deposit(TokenId(0), account(6, None), u128::MAX);
    let error = run(solvency(&FakeSource::new(dex), DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert_eq!(
        error,
        CommandError::Holdings(Violation::HoldingsOverflow { token: TokenId(0) })
    );
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn books_and_open_deposits_past_128_bits_fail() {
    // The books fit, but the upper bound, with the open deposit on top, does not.
    let mut dex = FakeDex::session();
    let books = dex.books(TokenId(0));
    dex.deposit(TokenId(0), account(6, None), u128::MAX - books);
    dex.deposit_lost(TokenId(0), account(7, None), 100);
    let error = run(solvency(&FakeSource::new(dex), DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert_eq!(
        error,
        CommandError::Holdings(Violation::HoldingsOverflow { token: TokenId(0) })
    );
}

#[test]
fn open_amounts_past_128_bits_fail() {
    assert_eq!(add(1, Some(2), TokenId(0)), Ok(3));
    let overflow = CommandError::Holdings(Violation::HoldingsOverflow { token: TokenId(3) });
    assert_eq!(add(u128::MAX, Some(1), TokenId(3)), Err(overflow.clone()));
    assert_eq!(add(0, None, TokenId(3)), Err(overflow.clone()));
    let more_out_than_booked = Open {
        withdrawals: 6,
        deposits: 0,
    };
    assert_eq!(
        state_bounds(5, more_out_than_booked, TokenId(3)),
        Err(overflow.clone())
    );
    let more_in_than_fits = Open {
        withdrawals: 0,
        deposits: 1,
    };
    assert_eq!(
        state_bounds(u128::MAX, more_in_than_fits, TokenId(3)),
        Err(overflow)
    );
    let open = Open {
        withdrawals: 2,
        deposits: 3,
    };
    assert_eq!(state_bounds(5, open, TokenId(3)), Ok((3, 8)));
}

#[test]
fn an_event_after_the_reads_is_not_in_their_bounds() {
    let source = FakeSource::session();
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    let books = source.dex.borrow().books(TokenId(0));
    // The last page brings one more deposit of 1 unit, written after the ledgers answered:
    // the ledger had not seen it, so it is no part of the bounds.
    source.grow.set(1);
    let outcome = outcome(&source);
    assert!(outcome.passed());
    assert_eq!(outcome.log.events, events + 1);
    assert_eq!(outcome.states, 2);
    let token = token_of(&outcome, 1);
    assert_eq!((token.lower_bound, token.upper_bound), (books, books));
    assert_eq!(token.books, books);
    assert_eq!(token.standing, Standing::Exact);
    assert_eq!(token_of(&outcome, 2).standing, Standing::Exact);
    assert!(outcome.lines().contains(
        &"window: the DEX wrote 1 events while the tool read the ledgers, so each balance is judged against the state of the first page and the states written up to its own read".to_owned()
    ));
}

#[test]
fn fix_solvency_judges_reads_under_traffic() {
    // Tiny swaps: the DEX writes an event before every ledger answers, and one more just
    // before the last page. Each balance is read in a state the first page did not see.
    let source = FakeSource::session();
    let events = source.dex.borrow().blocks.len();
    let mut last_written = false;
    source.on_call(move |source, method| {
        let reads = source.count("icrc1_balance_of");
        let mut dex = source.dex.borrow_mut();
        if method == "icrc1_balance_of" {
            dex.deposit(TokenId(0), account(5, None), 3);
            dex.deposit(TokenId(1), account(5, None), 4);
        } else if method == "get_event_bytes" && reads == 2 && !last_written {
            last_written = true;
            dex.deposit(TokenId(0), account(5, None), 1);
        }
    });
    let traffic = outcome(&source);
    assert!(traffic.passed(), "{:?}", traffic.lines());
    assert_eq!(traffic.states, 6);
    assert_eq!(traffic.log.events, u64::try_from(events + 5).unwrap());
    for n in [1, 2] {
        assert_eq!(token_of(&traffic, n).standing, Standing::WithinBounds);
    }
    assert_eq!(traffic.exit_code(), 0);

    // The same traffic does not hide a shortfall: a ledger below every state's books.
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(1));
    set_ledger(&source, 2, books - 1);
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" {
            source
                .dex
                .borrow_mut()
                .deposit(TokenId(1), account(5, None), 4);
        }
    });
    let short = outcome(&source);
    assert_eq!(short.exit_code(), 1);
    assert_eq!(
        token_of(&short, 2).standing,
        Standing::Shortfall { missing: 1 }
    );
    assert_eq!(token_of(&short, 1).standing, Standing::Exact);
    assert_eq!(
        short.lines().last().unwrap(),
        "result: FAILED, 1 tokens short"
    );
}

#[test]
fn fix_lagging_replica_never_gives_a_false_shortfall() {
    // The log is downloaded with token 0's books at B and nothing open. A withdrawal of
    // 300_000 plus a fee of 10 starts while the tool reads, and the ledger executes it: the
    // ledger holds B - 300_010. The first node asked for the last page is still before the
    // withdrawal, with an older certificate.
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(0));
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" && source.count("icrc1_balance_of") == 1 {
            let mut dex = source.dex.borrow_mut();
            dex.withdraw(TokenId(0), account(1, None), 300_000, 10);
            let books = dex.books(TokenId(0));
            drop(dex);
            set_ledger(source, 1, books - 300_010);
            source.behind.set(1);
        }
    });
    let lagging = outcome(&source);
    assert!(lagging.passed(), "{:?}", lagging.lines());
    let token = token_of(&lagging, 1);
    assert_eq!(token.ledger_balance, books - 300_010);
    assert_eq!(token.standing, Standing::WithinBounds);
    assert_eq!(token.open_withdrawals, 300_010);
    assert_eq!(source.count("pause"), 1);

    // A node that answers a log shorter than the one the run holds is asked again too: it
    // never reads as events that are gone.
    let source = FakeSource::session();
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" && source.count("icrc1_balance_of") == 1 {
            source.behind.set(2);
        }
    });
    let behind = outcome(&source);
    assert!(behind.passed(), "{:?}", behind.lines());
    assert_eq!(source.count("pause"), 2);
}

#[test]
fn fix_unreadable_ledger_keeps_other_verdicts() {
    // The first ledger's balance call fails; the second ledger holds one unit less than
    // the books.
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(1));
    set_ledger(&source, 2, books - 1);
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" {
            let first = source.count("icrc1_balance_of") == 1;
            source.failing.set(first.then_some("icrc1_balance_of"));
        }
    });
    let failed = outcome(&source);
    assert_eq!(failed.exit_code(), 1);
    assert_eq!(failed.unread.len(), 1);
    assert_eq!(failed.unread[0].ledger, ledger(1));
    assert_eq!(
        token_of(&failed, 2).standing,
        Standing::Shortfall { missing: 1 }
    );
    let lines = failed.lines();
    assert!(lines.contains(&format!(
        "TOK1 ({}): NOT CHECKED, the balance could not be read: the call icrc1_balance_of to {} failed: the fake network refused",
        ledger(1),
        ledger(1)
    )));
    assert_eq!(
        lines.last().unwrap(),
        "result: FAILED, 1 tokens short, 1 ledger not read"
    );

    // With the second ledger right, nothing failed but one ledger was not checked: exit 2.
    set_ledger(&source, 2, books);
    source.calls.borrow_mut().clear();
    let incomplete = outcome(&source);
    assert_eq!(incomplete.exit_code(), 2);
    assert!(!incomplete.passed());
    assert_eq!(token_of(&incomplete, 2).standing, Standing::Exact);
    assert_eq!(
        incomplete.lines().last().unwrap(),
        "result: NOT COMPLETE, 1 ledger not read"
    );
    let value = serde_json::to_value(&incomplete).unwrap();
    assert_eq!(value["unread"][0]["ledger"], ledger(1).to_text().as_str());

    // No ledger answers: each is named, and the run is not complete.
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" {
            source.failing.set(Some("icrc1_balance_of"));
        }
    });
    let unread = outcome(&source);
    assert_eq!(unread.exit_code(), 2);
    assert_eq!(unread.unread.len(), 2);
    assert_eq!(
        unread.lines().last().unwrap(),
        "result: NOT COMPLETE, 2 ledgers not read"
    );
}

#[test]
fn a_ledger_reply_that_does_not_verify_fails_the_check() {
    let source = FakeSource::session();
    source.untrusted.set(Some("icrc1_balance_of"));
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert!(matches!(
        &error,
        CommandError::Source(SourceError::Untrusted { answer, .. })
            if *answer == format!("the reply of icrc1_balance_of from {}", ledger(1))
    ));
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn a_failed_log_read_stops_the_command() {
    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(Vec::new());
    assert!(matches!(
        run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())),
        Err(CommandError::Log(_))
    ));
}

#[test]
fn a_failed_pin_fails_solvency_without_a_shortfall() {
    let source = FakeSource::session();
    let pins = Pins {
        code: CodeCheck {
            expected: Some(hash(0x55)),
            ..code_check()
        },
        ..pins()
    };
    let outcome = run(solvency(&source, DEFAULT_MAX_EVENTS, &pins)).unwrap();
    assert!(!outcome.passed());
    let lines = outcome.lines();
    assert!(lines[1].ends_with(": FAILED"), "{}", lines[1]);
    assert_eq!(lines.last().unwrap(), "result: FAILED");
}

#[test]
fn the_outcome_serializes_for_json() {
    let (source, _) = open_withdrawal();
    let value = serde_json::to_value(outcome(&source)).unwrap();
    assert_eq!(
        value["root_key"],
        "certified by the IC (mainnet root key, built in)"
    );
    assert_eq!(value["module_hash"]["found"], dex_hash().to_string());
    assert_eq!(value["history"]["status"], "not_pinned");
    assert_eq!(value["states"], 1);
    assert_eq!(value["unread"], serde_json::json!([]));
    let token = &value["tokens"][0];
    assert_eq!(token["ledger"], ledger(1).to_text().as_str());
    assert_eq!(token["standing"]["status"], "within_bounds");
    assert_eq!(value["tokens"][1]["standing"]["status"], "exact");
    let shortfall = serde_json::to_value(Standing::Shortfall { missing: 4 }).unwrap();
    assert_eq!(
        shortfall,
        serde_json::json!({ "status": "shortfall", "missing": 4 })
    );
}

#[test]
fn a_failed_pin_stands_when_a_later_read_stops_solvency() {
    let rewritten = || Pins {
        tip: Some(crate::pins::TipPin {
            events: 3,
            tip: hash(0x99),
        }),
        ..pins()
    };
    // The last page fails after the balances were read.
    let source = FakeSource::session();
    source.on_call(|source, method| {
        if method == "get_event_bytes" && source.count("icrc1_balance_of") == 2 {
            source.failing.set(Some("get_event_bytes"));
        }
    });
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &rewritten())).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(failed.len(), 1);
    assert!(failed[0].starts_with("history: the first 3 events chain to "));
    assert!(matches!(
        **then,
        CommandError::Source(SourceError::Call { .. })
    ));

    // A balance answer that does not verify fails at once, behind the pin.
    let source = FakeSource::session();
    source.untrusted.set(Some("icrc1_balance_of"));
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &rewritten())).unwrap_err();
    let CommandError::FailedThenStopped { then, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(matches!(
        **then,
        CommandError::Source(SourceError::Untrusted { .. })
    ));

    // Code read again after the last page that does not answer.
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &rewritten())).unwrap_err();
    let CommandError::FailedThenStopped { then, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(matches!(
        **then,
        CommandError::Source(SourceError::Call { .. })
    ));

    // An event written while the balances were read that does not apply: stored without
    // applying, since the live DEX could not have applied it either.
    let source = FakeSource::session();
    let events = source.dex.borrow().blocks.len();
    source.on_call(|source, method| {
        if method == "icrc1_balance_of" && source.count("icrc1_balance_of") == 1 {
            let mut dex = source.dex.borrow_mut();
            let mut token = dex.live.token(TokenId(0)).unwrap();
            token.ledger = ledger(9);
            let event = swapic_dex_core::events::Event {
                time: testkit::START,
                caller: testkit::governance(),
                kind: swapic_dex_core::events::EventKind::GuardiansChanged {
                    guardians: Vec::new(),
                },
                changes: swapic_dex_core::store::Changes {
                    tokens: vec![(TokenId(0), token)],
                    ..swapic_dex_core::store::Changes::default()
                },
                parent_hash: dex.tip,
            };
            let bytes = swapic_dex_core::events::encode(&event).unwrap();
            dex.tip = swapic_dex_core::events::hash(&bytes);
            dex.blocks.push(bytes);
        }
    });
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &rewritten())).unwrap_err();
    let CommandError::FailedThenStopped { then, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        **then,
        CommandError::Replay(ReplayError::Apply {
            event: EventId(u64::try_from(events).unwrap()),
            error: swapic_dex_core::store::ApplyError::TokenLedgerChanged(TokenId(0)),
        })
    );
}

#[test]
fn review_a_balance_is_judged_only_against_states_before_its_read() {
    // Token 0's books are B and nothing is open, but its ledger holds B - 600: short by
    // 600 when read. After both reads, before the last page, a withdrawal of 590 plus a fee
    // of 10 starts: its state allows B - 600, but the ledger had not seen it when read.
    let source = FakeSource::session();
    let books = source.dex.borrow().books(TokenId(0));
    set_ledger(&source, 1, books - 600);
    let mut written = false;
    source.on_call(move |source, method| {
        if method == "get_event_bytes" && source.count("icrc1_balance_of") == 2 && !written {
            written = true;
            source
                .dex
                .borrow_mut()
                .withdraw(TokenId(0), account(1, None), 590, 10);
        }
    });
    let short = outcome(&source);
    assert_eq!(short.states, 2);
    let token = token_of(&short, 1);
    assert_eq!(token.standing, Standing::Shortfall { missing: 600 });
    assert_eq!((token.lower_bound, token.upper_bound), (books, books));
    assert_eq!((token.books, token.open_withdrawals), (books, 0));
    assert_eq!(token_of(&short, 2).standing, Standing::Exact);
    assert_eq!(short.exit_code(), 1);
    assert_eq!(
        short.lines().last().unwrap(),
        "result: FAILED, 1 tokens short"
    );

    // The same withdrawal started before the read, and executed by the ledger: within the
    // bounds of the state the read saw.
    let source = FakeSource::session();
    set_ledger(&source, 1, books - 600);
    source.on_call(move |source, method| {
        if method == "icrc1_balance_of" && source.count("icrc1_balance_of") == 1 {
            source
                .dex
                .borrow_mut()
                .withdraw(TokenId(0), account(1, None), 590, 10);
        }
    });
    let held = outcome(&source);
    assert!(held.passed(), "{:?}", held.lines());
    let token = token_of(&held, 1);
    assert_eq!(token.standing, Standing::WithinBounds);
    assert_eq!((token.lower_bound, token.upper_bound), (books - 600, books));
}

#[test]
fn review_a_shortfall_stands_when_the_code_read_after_the_last_page_fails() {
    // Ledger 2 holds one unit less than the books; then the code cannot be read after the
    // last page.
    let short = |source: &FakeSource| {
        let books = source.dex.borrow().books(TokenId(1));
        set_ledger(source, 2, books - 1);
    };
    let clean = FakeSource::session();
    short(&clean);
    let line = token_of(&outcome(&clean), 2).line();
    assert!(line.ends_with("SHORTFALL of 1"), "{line}");

    let source = FakeSource::session();
    short(&source);
    source.failing.set(Some("read_state"));
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(*failed, vec![line]);
    assert!(matches!(
        **then,
        CommandError::Source(SourceError::Call { .. })
    ));
}
