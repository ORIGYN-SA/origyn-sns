use super::*;
use crate::journal::JournalError;
use crate::store::testing::{account, ledger, token_info, NOW};
use crate::store::{apply, Changes, MemStore, OverlayError, StoreMut};
use crate::types::{Config, EventId, IdCounters, IdKind, PauseState, TransferId};

/// What account 0 holds of token 0 in `store()`.
const BALANCE: u128 = 1_000;

/// The DEX canister of these tests.
fn dex() -> Principal {
    Principal::from_slice(&[0xDE; 10])
}

/// Token 0 (fee 10) with account 0 holding `BALANCE` of it, after `change` edits the
/// config and the token row.
fn store_with(change: impl FnOnce(&mut Config, &mut TokenInfo)) -> MemStore {
    let mut store = MemStore::default();
    let mut ov = Overlay::new(&store);
    let mut config = Config::default();
    let mut info = token_info(ledger(1));
    change(&mut config, &mut info);
    ov.set_config(config);
    let token = ov.alloc_token_id().unwrap();
    ov.set_token(token, info);
    ov.add_balance(&account(0), token, BALANCE).unwrap();
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    store
}

fn store() -> MemStore {
    store_with(|_, _| {})
}

fn commit() -> Commit {
    Commit {
        now: NOW,
        event: EventId(7),
    }
}

/// Account 0 withdraws `amount` of token 0 to account 2.
fn start(amount: u128) -> WithdrawStart {
    WithdrawStart {
        token: TokenId(0),
        from: account(0),
        to: account(2),
        amount,
    }
}

/// Runs `start` on `store` and returns the failure, checking that nothing was written.
fn refused(store: &MemStore, start: &WithdrawStart) -> WithdrawStartFailure {
    let mut ov = Overlay::new(store);
    let failure = start_withdrawal(&mut ov, start, &dex(), commit()).unwrap_err();
    assert_eq!(ov.into_changes(), Changes::default());
    failure
}

#[test]
fn a_withdrawal_takes_amount_and_fee_and_writes_the_record_that_sends_it() {
    let store = store();
    let mut ov = Overlay::new(&store);
    let started = start_withdrawal(&mut ov, &start(500), &dex(), commit()).unwrap();
    let amounts = WithdrawalAmounts {
        amount: 500,
        fee: 10,
    };
    let record_start = RecordStart {
        purpose: Purpose::Withdraw,
        event: EventId(7),
        now: NOW,
    };
    let owner = Owner::Account(account(0));
    let record = TransferRecord::withdrawal(
        TransferId(0),
        TokenId(0),
        account(2),
        owner,
        amounts,
        record_start,
    )
    .unwrap();
    let expected = WithdrawalStarted {
        start: start(500),
        fee: 10,
        record: record.clone(),
        token: token_info(ledger(1)),
    };
    assert_eq!(started, expected);
    let kind = EventKind::WithdrawStarted {
        transfer: TransferId(0),
        token: TokenId(0),
        from: account(0),
        to: account(2),
        amount: 500,
        fee: 10,
    };
    assert_eq!(started.kind(), kind);
    assert_eq!(ov.balance(&account(0), TokenId(0)), BALANCE - 510);
    assert_eq!(ov.transfer(TransferId(0)), Some(record));
}

/// A balance of exactly `amount + fee` withdraws all of it; one unit less is refused.
#[test]
fn a_withdrawal_may_take_the_whole_balance_and_not_one_unit_more() {
    let store = store();
    let mut ov = Overlay::new(&store);
    start_withdrawal(&mut ov, &start(BALANCE - 10), &dex(), commit()).unwrap();
    assert_eq!(ov.balance(&account(0), TokenId(0)), 0);
    assert_eq!(
        refused(&store, &start(BALANCE - 9)),
        WithdrawStartFailure::InsufficientDexBalance {
            balance: BALANCE,
            required: BALANCE + 1,
        }
    );
}

/// Every check fails at once; fixing them one by one shows the order of `withdraw`: the
/// switch, the token, the amount, the recipient, then the balance.
#[test]
fn the_checks_run_in_the_order_of_withdraw() {
    let to_dex = WithdrawStart {
        to: Account::new(dex(), None),
        ..start(0)
    };
    let all_wrong = |config: &mut Config, info: &mut TokenInfo| {
        config.paused = PauseState {
            withdrawals: true,
            ..PauseState::default()
        };
        info.paused = true;
    };
    let token_paused = |_: &mut Config, info: &mut TokenInfo| info.paused = true;
    let cases = [
        (
            store_with(all_wrong),
            to_dex,
            WithdrawStartFailure::Paused(PauseSwitch::Withdrawals),
        ),
        (
            store_with(token_paused),
            to_dex,
            WithdrawStartFailure::TokenPaused(TokenId(0)),
        ),
        (store(), to_dex, WithdrawStartFailure::AmountZero),
        (
            store(),
            WithdrawStart {
                amount: BALANCE,
                ..to_dex
            },
            WithdrawStartFailure::RecipientNotAllowed(RecipientError::Dex),
        ),
        (
            store(),
            start(BALANCE),
            WithdrawStartFailure::InsufficientDexBalance {
                balance: BALANCE,
                required: BALANCE + 10,
            },
        ),
    ];
    for (store, start, failure) in cases {
        assert_eq!(refused(&store, &start), failure, "{start:?}");
    }
}

#[test]
fn a_missing_token_is_unexpected() {
    let start = WithdrawStart {
        token: TokenId(5),
        ..start(1)
    };
    assert_eq!(
        refused(&store(), &start),
        WithdrawStartFailure::from(Unexpected::TokenMissing(TokenId(5)))
    );
}

/// The anonymous principal, any account of the DEX and the token's minting account are no
/// recipients.
#[test]
fn recipients_withdraw_refuses() {
    let minting = |_: &mut Config, info: &mut TokenInfo| info.minting_account = Some(account(2));
    let cases = [
        (store(), account(3), RecipientError::Anonymous),
        (
            store(),
            Account::new(dex(), Some([1; 32])),
            RecipientError::Dex,
        ),
        (
            store_with(minting),
            account(2),
            RecipientError::MintingAccount,
        ),
    ];
    for (store, to, error) in cases {
        let start = WithdrawStart { to, ..start(1) };
        assert_eq!(
            refused(&store, &start),
            WithdrawStartFailure::RecipientNotAllowed(error)
        );
    }
}

#[test]
fn an_amount_whose_total_does_not_fit_is_too_large() {
    assert_eq!(
        refused(&store(), &start(u128::MAX)),
        WithdrawStartFailure::AmountTooLarge
    );
}

/// A record that cannot be numbered is unexpected, and so is one the journal refuses.
#[test]
fn a_record_that_cannot_be_written_is_unexpected() {
    let mut exhausted = store();
    exhausted.write_counters(IdCounters {
        next_transfer_id: TransferId(u64::MAX),
        ..IdCounters::default()
    });
    let mut ov = Overlay::new(&exhausted);
    assert_eq!(
        start_withdrawal(&mut ov, &start(1), &dex(), commit()),
        Err(WithdrawStartFailure::from(Unexpected::Overlay(
            OverlayError::IdsExhausted(IdKind::Transfer)
        )))
    );
    let store = store();
    let mut ov = Overlay::new(&store);
    let zero = WithdrawalAmounts { amount: 0, fee: 10 };
    let to = (TokenId(0), account(2), Owner::Protocol);
    assert_eq!(
        add_withdrawal_record(&mut ov, to, zero, Purpose::ProtocolFees, commit()),
        Err(Unexpected::Journal(JournalError::ZeroAmount))
    );
}

/// A record of the protocol's fees: the next transfer id, the given purpose, and the
/// protocol as the owner that gets `amount + fee` back.
#[test]
fn a_withdrawal_record_takes_the_next_transfer_id() {
    let store = store();
    let mut ov = Overlay::new(&store);
    let first = ov.alloc_transfer_id().unwrap();
    let amounts = WithdrawalAmounts {
        amount: 40,
        fee: 10,
    };
    let to = (TokenId(0), account(2), Owner::Protocol);
    let record =
        add_withdrawal_record(&mut ov, to, amounts, Purpose::ProtocolFees, commit()).unwrap();
    let record_start = RecordStart {
        purpose: Purpose::ProtocolFees,
        event: EventId(7),
        now: NOW,
    };
    let expected = TransferRecord::withdrawal(
        TransferId(1),
        TokenId(0),
        account(2),
        Owner::Protocol,
        amounts,
        record_start,
    )
    .unwrap();
    assert_eq!(first, TransferId(0));
    assert_eq!(record, expected);
    assert_eq!(ov.transfer(TransferId(1)), Some(expected));
}
