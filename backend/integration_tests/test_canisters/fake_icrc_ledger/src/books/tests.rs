use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::approve::ApproveError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;

use super::*;

const FEE: u128 = 10;
const NOW: u64 = 1_000 * WINDOW_NANOS;

fn account(byte: u8) -> Account {
    Account {
        owner: Principal::from_slice(&[byte]),
        subaccount: None,
    }
}

fn minter() -> Account {
    account(0)
}

fn alice() -> Account {
    account(1)
}

fn bob() -> Account {
    account(2)
}

fn dex() -> Account {
    account(3)
}

fn books() -> Books {
    let mut books = Books::new(minter(), FEE);
    books.mint(alice(), 1_000);
    books
}

fn send(from: Account, to: Account, amount: u128) -> Transfer {
    Transfer {
        from,
        to,
        spender: None,
        amount: Nat::from(amount),
        fee: None,
        created_at_time: Some(NOW),
        key: vec![1],
    }
}

#[test]
fn a_transfer_moves_the_amount_and_burns_the_fee() {
    let mut books = books();

    assert_eq!(books.transfer(send(alice(), bob(), 300), NOW), Ok(1));

    assert_eq!(books.balance(&alice()), 690);
    assert_eq!(books.balance(&bob()), 300);
}

#[test]
fn the_checks_run_in_the_reference_order() {
    // Every check fails at once: the fee check answers first.
    let mut transfer = send(alice(), bob(), 5_000);
    transfer.fee = Some(Nat::from(FEE + 1));
    transfer.created_at_time = Some(NOW - WINDOW_NANOS - 1);
    let mut books = books();
    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::BadFee {
            expected_fee: Nat::from(FEE)
        })
    );
    // Then the time window.
    transfer.fee = None;
    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::TooOld)
    );
    // Then duplicates.
    let mut first = send(alice(), bob(), 1);
    first.key = transfer.key.clone();
    books.transfer(first, NOW).unwrap();
    transfer.created_at_time = Some(NOW);
    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::Duplicate {
            duplicate_of: Nat::from(1u8)
        })
    );
    // Then the balance.
    transfer.key = vec![2];
    assert_eq!(
        books.transfer(transfer, NOW),
        Err(TransferFromError::InsufficientFunds {
            balance: Nat::from(989u32)
        })
    );
}

#[test]
fn a_time_too_far_ahead_is_refused_with_the_ledger_time() {
    let mut books = books();
    let mut transfer = send(alice(), bob(), 1);
    transfer.created_at_time = Some(NOW + DRIFT_NANOS + 1);

    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::CreatedInFuture { ledger_time: NOW })
    );
    transfer.created_at_time = Some(NOW + DRIFT_NANOS);
    assert!(books.transfer(transfer, NOW).is_ok());
}

#[test]
fn a_transaction_is_a_duplicate_only_inside_the_window() {
    let mut books = books();
    assert_eq!(books.transfer(send(alice(), bob(), 1), NOW), Ok(1));

    assert_eq!(
        books.transfer(send(alice(), bob(), 1), NOW + WINDOW_NANOS),
        Err(TransferFromError::Duplicate {
            duplicate_of: Nat::from(1u8)
        })
    );
    assert_eq!(
        books.transfer(send(alice(), bob(), 1), NOW + WINDOW_NANOS + 1),
        Err(TransferFromError::TooOld)
    );
}

#[test]
fn a_transfer_without_a_time_is_never_a_duplicate() {
    let mut books = books();
    let mut transfer = send(alice(), bob(), 1);
    transfer.created_at_time = None;

    assert_eq!(books.transfer(transfer.clone(), NOW), Ok(1));
    assert_eq!(books.transfer(transfer, NOW), Ok(2));
    assert_eq!(books.balance(&bob()), 2);
}

#[test]
fn a_transfer_from_spends_the_allowance_before_the_balance() {
    let mut books = books();
    let mut transfer = send(alice(), dex(), 500);
    transfer.spender = Some(dex());
    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8)
        })
    );

    assert_eq!(books.approve(alice(), dex(), 600, None), Ok(1));
    assert_eq!(books.transfer(transfer.clone(), NOW), Ok(2));
    assert_eq!(books.allowance(&alice(), &dex()), 90);
    assert_eq!(books.balance(&alice()), 480);
    assert_eq!(books.balance(&dex()), 500);

    // A spender that is the owner needs no allowance.
    transfer.from = dex();
    transfer.to = bob();
    transfer.amount = Nat::from(100u8);
    transfer.key = vec![2];
    assert_eq!(books.transfer(transfer, NOW), Ok(3));
    assert_eq!(books.balance(&dex()), 390);
}

#[test]
fn an_allowance_that_covers_the_amount_but_not_the_fee_is_refused() {
    let mut books = books();
    books.set_allowance(alice(), dex(), 500);
    let mut transfer = send(alice(), dex(), 500);
    transfer.spender = Some(dex());

    assert_eq!(
        books.transfer(transfer, NOW),
        Err(TransferFromError::InsufficientAllowance {
            allowance: Nat::from(500u32)
        })
    );
}

#[test]
fn the_minting_account_mints_and_burns_without_a_fee() {
    let mut books = books();
    let mut mint = send(minter(), bob(), 50);
    mint.fee = Some(Nat::from(FEE));
    assert_eq!(
        books.transfer(mint.clone(), NOW),
        Err(TransferFromError::BadFee {
            expected_fee: Nat::from(0u8)
        })
    );
    mint.fee = None;
    assert_eq!(books.transfer(mint, NOW), Ok(1));
    assert_eq!(books.balance(&bob()), 50);

    let mut burn = send(bob(), minter(), FEE - 1);
    burn.key = vec![2];
    assert_eq!(
        books.transfer(burn.clone(), NOW),
        Err(TransferFromError::BadBurn {
            min_burn_amount: Nat::from(FEE)
        })
    );
    burn.amount = Nat::from(FEE);
    assert_eq!(books.transfer(burn, NOW), Ok(2));
    assert_eq!(books.balance(&bob()), 50 - FEE);
    assert_eq!(books.balance(&minter()), 0);
}

#[test]
fn an_amount_beyond_128_bits_is_a_generic_error() {
    let mut books = books();
    let mut transfer = send(alice(), bob(), 1);
    transfer.amount = Nat::from(u128::MAX) + Nat::from(1u8);

    assert_eq!(
        books.transfer(transfer, NOW),
        Err(TransferFromError::GenericError {
            error_code: Nat::from(AMOUNT_TOO_LARGE),
            message: "the amount does not fit 128 bits".to_string()
        })
    );
    assert_eq!(
        books.transfer(send(alice(), bob(), u128::MAX), NOW),
        Err(TransferFromError::GenericError {
            error_code: Nat::from(AMOUNT_TOO_LARGE),
            message: "the amount does not fit 128 bits".to_string()
        })
    );
}

#[test]
fn an_approval_checks_the_fee_and_the_balance_for_it() {
    let mut books = books();
    assert_eq!(
        books.approve(alice(), dex(), 1, Some(FEE + 1)),
        Err(ApproveError::BadFee {
            expected_fee: Nat::from(FEE)
        })
    );
    assert_eq!(
        books.approve(bob(), dex(), 1, None),
        Err(ApproveError::InsufficientFunds {
            balance: Nat::from(0u8)
        })
    );
    assert_eq!(books.approve(alice(), dex(), 7, Some(FEE)), Ok(1));
    assert_eq!(books.allowance(&alice(), &dex()), 7);
    assert_eq!(books.balance(&alice()), 990);
}

#[test]
fn a_new_fee_applies_to_the_next_transfer() {
    let mut books = books();
    books.set_fee(25);
    let mut transfer = send(alice(), bob(), 100);
    transfer.fee = Some(Nat::from(FEE));

    assert_eq!(
        books.transfer(transfer.clone(), NOW),
        Err(TransferFromError::BadFee {
            expected_fee: Nat::from(25u8)
        })
    );
    transfer.fee = Some(Nat::from(25u8));
    assert_eq!(books.transfer(transfer, NOW), Ok(1));
    assert_eq!(books.balance(&alice()), 875);
    assert_eq!(books.fee(), 25);
    assert_eq!(books.minting_account(), Some(minter()));
}
