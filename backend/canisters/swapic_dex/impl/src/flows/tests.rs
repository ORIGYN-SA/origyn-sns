use std::num::NonZeroU128;

use candid::Nat;
use swapic_dex_api_canister::SwapFailure;
use swapic_dex_core::events::DepositReceipt;
use swapic_dex_core::types::TransferId;

use swapic_dex_core::types::Limits;

use super::testkit::*;
use super::*;
use crate::custody::{DepositOutcome, TakenDeposit};
use crate::state::CommitError;
use crate::testing::{ledger, user};

fn block(byte: u8, index: u128) -> DepositBlock {
    DepositBlock {
        token: ledger(byte),
        block_index: Nat::from(index),
    }
}

#[test]
fn a_zero_amount_needs_no_deposit() {
    let requests = deposit_requests(
        alice(),
        Purpose::AddLiquidity,
        [(TokenId(1), 5), (TokenId(2), 0), (TokenId(3), 7)],
    );
    let request = |token, amount| DepositRequest {
        token: TokenId(token),
        from: alice(),
        amount: NonZeroU128::new(amount).unwrap(),
        purpose: Purpose::AddLiquidity,
    };
    assert_eq!(requests, [request(1, 5), request(3, 7)]);
}

#[test]
fn only_a_call_that_reaches_a_ledger_is_admitted() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    set_limits(&env, |limits: &mut Limits| {
        limits.max_in_flight_per_caller = 1
    });
    assert!(admit(&custody, user(1), &[]).unwrap().is_none());
    let guard = admit(&custody, user(1), &[(token, ledger(1))]).unwrap();
    assert!(guard.is_some());
    assert_eq!(
        admit(&custody, user(1), &[(token, ledger(1))]).map(|_| ()),
        Err(CommonError::TooManyInFlight)
    );
    assert!(
        admit(&custody, user(1), &[]).unwrap().is_none(),
        "never waits"
    );
}

#[test]
fn a_landed_deposit_is_named_by_its_ledger_and_block() {
    let (custody, env, icrc) = setup();
    let token = approve(&env, 1);
    icrc.reply_transfer_from(executed_at(5));
    let requests = deposit_requests(alice(), Purpose::Swap, [(token, 1_000)]);
    let Some(DepositOutcome::Landed(landed)) = run(custody.deposit_all(requests)).pop() else {
        panic!("the deposit lands");
    };
    let landed = [landed];
    assert_eq!(
        deposit_blocks(&landed, &[(TokenId(9), ledger(9)), (token, ledger(1))]),
        [block(1, 5)]
    );
    let unknown = DepositBlock {
        token: Principal::anonymous(),
        block_index: Nat::from(5u8),
    };
    assert_eq!(deposit_blocks(&landed, &[]), [unknown]);
}

#[test]
fn a_failed_operation_is_the_refund_reason() {
    assert_eq!(
        operation_failed(&SwapFailure::EmptyPath),
        RefundReason::OperationFailed {
            error: ErrorText::new("EmptyPath"),
        }
    );
}

#[test]
fn a_deposit_the_timer_took_is_not_logged_as_a_bug() {
    let taken: SwapFailure = unsaved_failure(&SaveError::NotWaiting(4));
    assert_eq!(
        taken,
        SwapFailure::InternalError {
            message: "NotWaiting(4)".to_string(),
        }
    );
    let full: SwapFailure = unsaved_failure(&SaveError::Commit(CommitError::LogFull));
    assert_eq!(
        full,
        SwapFailure::InternalError {
            message: "Commit(LogFull)".to_string(),
        }
    );
}

#[test]
fn what_became_of_the_deposits_is_told_as_the_reply_tells_it() {
    let refund = WireDelivery::DexBalance(swapic_dex_api_canister::Credit {
        account: crate::wire::account_to_wire(&alice()),
        token: ledger(1),
        amount: Nat::from(5u8),
        balance_after: Nat::from(5u8),
    });
    let refunds = |taken| Refunds {
        deliveries: vec![refund.clone()],
        taken,
    };
    let blocks = [block(1, 5), block(2, 6)];
    assert_eq!(
        given_back(Ok(refunds(Vec::new())), &blocks),
        GivenBack::Refunded(vec![refund.clone()])
    );
    let receipt = DepositReceipt {
        token: TokenId(2),
        from: alice(),
        amount: 7,
        memo: [0; 16],
        block_index: 6,
    };
    let taken = vec![
        TakenDeposit {
            deposit: receipt,
            transfer: Some(TransferId(3)),
        },
        TakenDeposit {
            deposit: receipt,
            transfer: None,
        },
    ];
    assert_eq!(
        given_back(Ok(refunds(taken)), &blocks),
        GivenBack::Pending {
            transfer_ids: vec![3],
            refunds: vec![refund],
        }
    );
    let GivenBack::NotSaved(message) = given_back(Err(SaveError::NotWaiting(2)), &blocks) else {
        panic!("a refund that could not be saved");
    };
    assert!(message.contains(&format!("{blocks:?}")), "{message}");
    assert!(message.contains("NotWaiting(2)"), "{message}");
    assert!(message.contains("settle timer"), "{message}");
}
