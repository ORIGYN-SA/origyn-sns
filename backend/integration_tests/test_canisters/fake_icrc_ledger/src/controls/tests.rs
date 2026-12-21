use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};

use super::*;

fn account() -> Account {
    Account {
        owner: Principal::from_slice(&[1]),
        subaccount: None,
    }
}

fn transfer() -> Received {
    Received {
        caller: Principal::from_slice(&[9]),
        time: 5,
        arg: ReceivedArg::Transfer(TransferArg {
            from_subaccount: None,
            to: account(),
            fee: None,
            created_at_time: None,
            memo: None,
            amount: Nat::from(1u8),
        }),
    }
}

fn transfer_from() -> Received {
    Received {
        caller: Principal::from_slice(&[9]),
        time: 6,
        arg: ReceivedArg::TransferFrom(TransferFromArgs {
            spender_subaccount: None,
            from: account(),
            to: account(),
            amount: Nat::from(1u8),
            fee: None,
            memo: None,
            created_at_time: None,
        }),
    }
}

#[test]
fn plans_are_taken_per_method_in_order_and_every_call_is_recorded() {
    let mut controls = Controls::default();
    let refusal = Plan::Fail(TransferFromError::TemporarilyUnavailable);
    controls.plan(Method::Transfer, refusal.clone(), 2);
    controls.plan(Method::Transfer, Plan::Misbehave(Misbehaviour::Trap), 1);

    assert_eq!(controls.take(transfer_from()), None);
    assert_eq!(controls.take(transfer()), Some(refusal.clone()));
    assert_eq!(controls.take(transfer()), Some(refusal));
    assert_eq!(
        controls.take(transfer()),
        Some(Plan::Misbehave(Misbehaviour::Trap))
    );
    assert_eq!(controls.take(transfer()), None);
    assert_eq!(controls.received().len(), 5);
    assert_eq!(controls.received()[0], transfer_from());
}

#[test]
fn a_hold_lasts_until_the_next_release_and_release_drops_unused_holds() {
    let mut controls = Controls::default();
    assert_eq!(controls.start_hold(), None);
    controls.hold_next(2);

    let epoch = controls.start_hold().unwrap();
    assert!(controls.held(epoch));
    controls.release();
    assert!(!controls.held(epoch));
    assert_eq!(controls.start_hold(), None);
}

#[test]
fn a_replaced_answer_stays_until_it_is_cleared() {
    let mut controls = Controls::default();
    controls.set_answer(Query::Fee, Some(Nat::from(0u8)));

    assert_eq!(controls.answer(Query::Fee), Some(Nat::from(0u8)));
    assert_eq!(controls.answer(Query::BalanceOf), None);
    controls.set_answer(Query::Fee, None);
    assert_eq!(controls.answer(Query::Fee), None);
}

#[test]
fn reentry_answers_are_kept_in_order() {
    let mut controls = Controls::default();
    controls.record_reentry(Ok(vec![1]));
    controls.record_reentry(Err("refused".to_string()));

    assert_eq!(
        controls.reentries(),
        &[Ok(vec![1]), Err("refused".to_string())]
    );
}
