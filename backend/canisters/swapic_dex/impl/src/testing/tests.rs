use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use candid::{Nat, Principal};
use futures::executor::block_on;
use futures::FutureExt;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{PoolId, TokenId};

use super::*;

const TIMEOUT: CallTimeout = CallTimeout { seconds: 30 };

fn transfer_arg(amount: u64) -> TransferArg {
    TransferArg {
        from_subaccount: None,
        to: Account {
            owner: user(2),
            subaccount: None,
        },
        fee: None,
        created_at_time: None,
        memo: None,
        amount: Nat::from(amount),
    }
}

fn transfer_from_args(amount: u64) -> TransferFromArgs {
    TransferFromArgs {
        spender_subaccount: None,
        from: Account {
            owner: user(3),
            subaccount: None,
        },
        to: Account {
            owner: DEX,
            subaccount: None,
        },
        amount: Nat::from(amount),
        fee: None,
        memo: None,
        created_at_time: None,
    }
}

#[test]
fn a_new_env_starts_at_start_with_user_one_calling_the_dex() {
    let env = TestEnv::default();
    assert_eq!(env.now(), START);
    assert_eq!(env.caller(), user(1));
    assert_eq!(env.canister_id(), DEX);
    assert_eq!(env.certified_data(), None);
    assert_eq!(env.data_certificate(), None);
    assert!(env.timer_times().is_empty());
    assert_eq!(env.waiting_tasks(), 0);
}

#[test]
fn the_env_clock_caller_and_certificate_are_set_by_the_test() {
    let env = TestEnv::new();
    env.set_now(5);
    env.advance(Duration::from_nanos(7));
    assert_eq!(env.now(), 12);
    env.advance(Duration::MAX);
    assert_eq!(env.now(), u64::MAX);
    env.set_caller(user(4));
    assert_eq!(env.caller(), user(4));
    env.set_certified_data(&[3; 32]);
    assert_eq!(env.certified_data(), Some([3; 32]));
    env.set_certificate(Some(vec![1, 2]));
    assert_eq!(env.data_certificate(), Some(vec![1, 2]));
}

#[test]
fn clones_of_an_env_share_its_state() {
    let env = TestEnv::new();
    let clone = env.clone();
    clone.set_caller(user(8));
    assert_eq!(env.caller(), user(8));
}

#[test]
fn test_principals_are_distinct_and_of_the_stated_lengths() {
    assert_eq!(user(1).as_slice().len(), 29);
    assert_eq!(ledger(1).as_slice().len(), 10);
    assert_ne!(user(1), user(2));
    assert_ne!(ledger(1), ledger(2));
    assert_ne!(DEX, GOVERNANCE);
}

/// A task that appends `label` to `ran`.
fn recording(ran: &Rc<RefCell<Vec<&'static str>>>, label: &'static str) -> Task {
    let ran = Rc::clone(ran);
    Box::pin(async move { ran.borrow_mut().push(label) })
}

#[test]
fn due_timers_run_earliest_first_and_later_ones_wait() {
    let env = TestEnv::new();
    let ran = Rc::new(RefCell::new(Vec::new()));
    env.schedule(Duration::from_secs(20), recording(&ran, "twenty"));
    env.schedule(Duration::from_secs(10), recording(&ran, "ten"));
    env.schedule(Duration::from_secs(60), recording(&ran, "sixty"));
    assert_eq!(
        env.timer_times(),
        [
            START + 10_000_000_000,
            START + 20_000_000_000,
            START + 60_000_000_000
        ]
    );
    assert_eq!(env.run_due_timers(), 0);
    env.advance(Duration::from_secs(30));
    assert_eq!(env.run_due_timers(), 2);
    assert_eq!(*ran.borrow(), ["ten", "twenty"]);
    assert_eq!(env.timer_times(), [START + 60_000_000_000]);
    env.advance(Duration::from_secs(30));
    assert_eq!(env.run_due_timers(), 1);
    assert_eq!(*ran.borrow(), ["ten", "twenty", "sixty"]);
}

#[test]
fn a_timer_scheduled_by_a_timer_runs_in_the_same_pass_when_due() {
    let env = TestEnv::new();
    let ran = Rc::new(RefCell::new(Vec::new()));
    let inner_env = env.clone();
    let inner_ran = Rc::clone(&ran);
    env.schedule(
        Duration::ZERO,
        Box::pin(async move {
            inner_ran.borrow_mut().push("outer");
            inner_env.schedule(Duration::ZERO, recording(&inner_ran, "inner"));
            inner_env.schedule(Duration::from_secs(1), recording(&inner_ran, "later"));
        }),
    );
    assert_eq!(env.run_due_timers(), 2);
    assert_eq!(*ran.borrow(), ["outer", "inner"]);
    assert_eq!(env.timer_times().len(), 1);
}

#[test]
fn a_far_timer_saturates_at_the_end_of_time() {
    let env = TestEnv::new();
    env.schedule(Duration::MAX, Box::pin(async {}));
    assert_eq!(env.timer_times(), [u64::MAX]);
}

#[test]
fn a_timer_waiting_for_a_held_reply_goes_on_once_it_is_released() {
    let env = TestEnv::new();
    let ledger_double = TestLedger::new();
    let release = ledger_double.hold_transfer();
    let result = Rc::new(RefCell::new(None));
    let task_result = Rc::clone(&result);
    let task_ledger = ledger_double.clone();
    env.schedule(
        Duration::ZERO,
        Box::pin(async move {
            let outcome = task_ledger
                .icrc1_transfer(ledger(1), transfer_arg(5), TIMEOUT)
                .await;
            *task_result.borrow_mut() = Some(outcome);
        }),
    );
    assert_eq!(env.run_due_timers(), 1);
    assert_eq!(env.waiting_tasks(), 1);
    assert_eq!(*result.borrow(), None);
    release.send(LedgerOutcome::Ok(Nat::from(77u8))).unwrap();
    env.run_started();
    assert_eq!(env.waiting_tasks(), 0);
    assert_eq!(*result.borrow(), Some(LedgerOutcome::Ok(Nat::from(77u8))));
}

#[test]
fn a_ledger_answers_each_method_with_its_queued_replies_in_order() {
    let ledger_double = TestLedger::new();
    let account = Account {
        owner: user(5),
        subaccount: None,
    };
    let metadata = vec![(
        "icrc1:symbol".to_string(),
        MetadataValue::Text("T".to_string()),
    )];
    let standards = vec![StandardRecord {
        name: "ICRC-2".to_string(),
        url: "u".to_string(),
    }];
    ledger_double.reply_transfer(LedgerOutcome::Ok(Nat::from(1u8)));
    ledger_double.reply_transfer(LedgerOutcome::LedgerError(TransferError::TooOld));
    ledger_double.reply_transfer_from(LedgerOutcome::LedgerError(
        TransferFromError::TemporarilyUnavailable,
    ));
    ledger_double.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    ledger_double.reply_balance_of(LedgerOutcome::Ok(Nat::from(500u16)));
    ledger_double.reply_metadata(LedgerOutcome::Ok(metadata.clone()));
    ledger_double.reply_supported_standards(LedgerOutcome::Ok(standards.clone()));
    ledger_double.reply_minting_account(LedgerOutcome::Ok(Some(account)));

    block_on(async {
        let l = ledger(1);
        assert_eq!(
            ledger_double
                .icrc1_transfer(l, transfer_arg(1), TIMEOUT)
                .await,
            LedgerOutcome::Ok(Nat::from(1u8))
        );
        assert_eq!(
            ledger_double
                .icrc1_transfer(l, transfer_arg(2), TIMEOUT)
                .await,
            LedgerOutcome::LedgerError(TransferError::TooOld)
        );
        assert_eq!(
            ledger_double
                .icrc2_transfer_from(l, transfer_from_args(3), TIMEOUT)
                .await,
            LedgerOutcome::LedgerError(TransferFromError::TemporarilyUnavailable)
        );
        assert_eq!(
            ledger_double.icrc1_fee(l, TIMEOUT).await,
            LedgerOutcome::Ok(Nat::from(10u8))
        );
        assert_eq!(
            ledger_double.icrc1_balance_of(l, account, TIMEOUT).await,
            LedgerOutcome::Ok(Nat::from(500u16))
        );
        assert_eq!(
            ledger_double.icrc1_metadata(l, TIMEOUT).await,
            LedgerOutcome::Ok(metadata)
        );
        assert_eq!(
            ledger_double.icrc1_supported_standards(l, TIMEOUT).await,
            LedgerOutcome::Ok(standards)
        );
        assert_eq!(
            ledger_double.icrc1_minting_account(l, TIMEOUT).await,
            LedgerOutcome::Ok(Some(account))
        );
    });

    let l = ledger(1);
    assert_eq!(
        ledger_double.calls(),
        [
            LedgerCall::Transfer {
                ledger: l,
                arg: transfer_arg(1),
                timeout: TIMEOUT
            },
            LedgerCall::Transfer {
                ledger: l,
                arg: transfer_arg(2),
                timeout: TIMEOUT
            },
            LedgerCall::TransferFrom {
                ledger: l,
                arg: transfer_from_args(3),
                timeout: TIMEOUT
            },
            LedgerCall::Fee {
                ledger: l,
                timeout: TIMEOUT
            },
            LedgerCall::BalanceOf {
                ledger: l,
                account,
                timeout: TIMEOUT
            },
            LedgerCall::Metadata {
                ledger: l,
                timeout: TIMEOUT
            },
            LedgerCall::SupportedStandards {
                ledger: l,
                timeout: TIMEOUT
            },
            LedgerCall::MintingAccount {
                ledger: l,
                timeout: TIMEOUT
            },
        ]
    );
}

#[test]
fn a_held_reply_waits_until_the_test_releases_it() {
    let ledger_double = TestLedger::new();
    let release = ledger_double.hold_transfer_from();
    let mut call =
        Box::pin(ledger_double.icrc2_transfer_from(ledger(1), transfer_from_args(9), TIMEOUT));
    assert_eq!(call.as_mut().now_or_never(), None);
    assert_eq!(ledger_double.calls().len(), 1);
    release.send(LedgerOutcome::Ok(Nat::from(3u8))).unwrap();
    assert_eq!(block_on(call), LedgerOutcome::Ok(Nat::from(3u8)));
}

#[test]
fn a_held_reply_dropped_unanswered_ends_the_call_as_unknown() {
    let ledger_double = TestLedger::new();
    let release = ledger_double.hold_transfer();
    drop(release);
    let outcome = block_on(ledger_double.icrc1_transfer(ledger(1), transfer_arg(1), TIMEOUT));
    assert!(matches!(
        outcome,
        LedgerOutcome::Unknown { reject_code: 6, .. }
    ));
}

#[test]
#[should_panic(expected = "TestLedger: no reply queued for icrc1_fee")]
fn a_call_with_no_reply_queued_fails_the_test() {
    block_on(TestLedger::new().icrc1_fee(ledger(1), TIMEOUT));
}

#[test]
fn clones_of_a_ledger_share_its_script_and_record() {
    let ledger_double = TestLedger::new();
    let clone = ledger_double.clone();
    clone.reply_fee(LedgerOutcome::Ok(Nat::from(1u8)));
    block_on(ledger_double.icrc1_fee(ledger(2), TIMEOUT));
    assert_eq!(clone.calls().len(), 1);
}

#[test]
fn a_fresh_state_is_empty_and_an_installed_one_holds_the_install_event() {
    let state = fresh_state();
    assert!(state.log.is_empty());
    let env = TestEnv::new();
    let state = installed_state(&env);
    assert_eq!(state.log.len(), 1);
    let config = state.store.config();
    assert_eq!(config.sns_governance, GOVERNANCE);
    assert_eq!(config.guardians, GUARDIANS);
    assert_eq!(config.fee_tiers.len(), 3);
}

#[test]
fn a_reopened_memory_holds_what_the_state_wrote() {
    let memory = VectorMemory::default();
    let env = TestEnv::new();
    let mut state = state_on(&memory);
    add_token(&mut state, &env, ledger(1));
    let reopened = state_on(&memory);
    assert_eq!(reopened.log.len(), 1);
    assert_eq!(reopened.store.token_by_ledger(&ledger(1)), Some(TokenId(0)));
}

#[test]
fn added_tokens_and_pools_get_the_next_ids_and_their_events() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let token0 = add_token(&mut state, &env, ledger(1));
    let token1 = add_token(&mut state, &env, ledger(2));
    assert_eq!((token0, token1), (TokenId(0), TokenId(1)));
    assert_eq!(state.store.token(token1).unwrap().approved_event.0, 2);
    let pool = add_pool(&mut state, &env, (token0, token1), 3_000, 60);
    assert_eq!(pool, PoolId(0));
    let row = state.store.pool(pool).unwrap();
    assert_eq!(row.created_event.0, 3);
    assert_eq!(row.tick_spacing.get(), 60);
    assert_eq!(state.log.len(), 4);
}

#[test]
fn a_capped_memory_grows_until_frozen() {
    let memory = CappedMemory::default();
    assert_eq!(memory.grow(2), 0);
    assert_eq!(memory.size(), 2);
    memory.write(10, &[1, 2, 3]);
    let mut read = [0; 3];
    memory.read(10, &mut read);
    assert_eq!(read, [1, 2, 3]);
    memory.freeze();
    assert_eq!(memory.grow(1), -1);
    assert_eq!(memory.size(), 2);
    assert_eq!(memory.grow(0), 2);
}

#[test]
fn a_counting_memory_counts_only_reads_and_shares_its_bytes() {
    let shared = VectorMemory::default();
    let memory = CountingMemory::over(&shared);
    assert_eq!(memory.grow(1), 0);
    memory.write(10, &[1, 2, 3]);
    assert_eq!((memory.size(), memory.reads()), (1, 0));
    let mut read = [0; 3];
    memory.clone().read(10, &mut read);
    shared.read(10, &mut read);
    assert_eq!((read, memory.reads()), ([1, 2, 3], 1));
}

#[test]
fn the_token_fixture_is_a_plain_dfinity_token() {
    let token = token_info(Principal::anonymous());
    assert_eq!(token.symbol, "TKN");
    assert_eq!(token.decimals, 8);
    assert_eq!(token.fee, 10);
    assert!(!token.paused);
}
