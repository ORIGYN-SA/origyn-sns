use candid::Nat;

use super::*;
use crate::log::DEFAULT_MAX_EVENTS;
use crate::pins::{CodeCheck, Pins};
use crate::source::SourceError;
use crate::testkit::{account, dex_hash, hash, ledger, pins, FakeDex, FakeSource};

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
fn a_balance_past_128_bits_fails() {
    let source = FakeSource::session();
    let balance = Nat::from(u128::MAX) + Nat::from(1_u8);
    source
        .ledger_balances
        .borrow_mut()
        .insert(ledger(1), balance.clone());
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert_eq!(
        error,
        CommandError::BalanceTooLarge {
            ledger: ledger(1),
            balance: balance.0.to_str_radix(10)
        }
    );
    assert_eq!(error.exit_code(), 1);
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
        token(
            TokenId(3),
            ledger(1),
            "X".to_owned(),
            0,
            5,
            more_out_than_booked
        ),
        Err(overflow.clone())
    );
    let more_in_than_fits = Open {
        withdrawals: 0,
        deposits: 1,
    };
    assert_eq!(
        token(
            TokenId(3),
            ledger(1),
            "X".to_owned(),
            0,
            u128::MAX,
            more_in_than_fits
        ),
        Err(overflow)
    );
}

#[test]
fn a_log_that_grows_once_is_read_again() {
    let source = FakeSource::session();
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    source.grow.set(1);
    let outcome = outcome(&source);
    assert_eq!(outcome.log.events, events + 1);
    assert!(outcome.passed());
}

#[test]
fn a_log_that_keeps_growing_gives_up() {
    let source = FakeSource::session();
    source.grow.set(3);
    assert_eq!(
        run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())),
        Err(CommandError::KeptChanging { attempts: 3 })
    );
}

#[test]
fn a_failed_ledger_read_stops_the_command() {
    let source = FakeSource::session();
    source.failing.set(Some("icrc1_balance_of"));
    let error = run(solvency(&source, DEFAULT_MAX_EVENTS, &pins())).unwrap_err();
    assert!(matches!(
        &error,
        CommandError::Source(SourceError::Call { canister, .. }) if *canister == ledger(1)
    ));
    assert_eq!(error.exit_code(), 2);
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
            found: Some(dex_hash()),
            expected: Some(hash(0x55)),
        },
        tip: None,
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
