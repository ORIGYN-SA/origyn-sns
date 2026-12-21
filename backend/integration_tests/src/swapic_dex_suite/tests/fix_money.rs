//! The money items of the fix round, on PocketIC: a withdrawal whose calls wait on a ledger
//! while an SNS proposal lowers the ledger call timeout under them (FR01, with FR02 and FR03),
//! and a landed deposit whose resend names its first fee after the fee changed (FR04): it
//! waits while the fee differs, and on DFINITY's ICRC ledger goes Stuck after the window.

use candid::{encode_one, CandidType, Nat};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::deposit::DepositError;
use swapic_dex_api_canister::withdraw::WithdrawError;
use swapic_dex_api_canister::{CommonError, LimitsUpdate, SettingsAction};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::{LedgerError, LedgerReply};
use swapic_dex_core::types::TransferId;

use crate::swapic_dex_suite::setup::custody::{
    alice, user, with_custody, CustodyEnv, Open, Token, FAKE_FEE, REAL_FEE, TIMEOUT_SECONDS,
};
use crate::swapic_dex_suite::setup::fake_ledger::{
    Method, Misbehaviour, OutgoingCall, Received, ReceivedArg,
};
use crate::swapic_dex_suite::setup::governance::assert_executed;
use crate::wasms::IC_ICRC2_LEDGER;

const AMOUNT: u128 = 1_000;

/// What alice holds in the DEX before she withdraws.
const HELD: u128 = 100_000;

/// The ledger call timeout the SNS sets while the withdrawal's first call waits.
const LOWERED_SECONDS: u64 = 10;

/// The audit's v02 scenario with today's longest wait. A withdrawal's own call A waits on a
/// ledger that refuses it and holds the refusal, and an SNS proposal lowers the ledger call
/// timeout from 50 s to 10 s meanwhile. Nothing is sent again while A waits. A's wait ends with
/// its answer lost, so the settle timer sends the identical call B, which first waits on a
/// held call to another ledger: B's own 10 s wait ends with its answer lost too. A's refusal
/// comes after that and reaches nothing, and B executes on the ledger. The next identical call
/// gets Duplicate of B. The recipient is paid once, alice is debited once, and the DEX holds
/// exactly what its books say, so the closing checks run in full, solvency included.
#[test]
fn fix_withdrawal_takeover_with_lowered_timeout_pays_once() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        let delay = c.fake_ledger(c.fake_other);
        c.deposit_ok(token, alice(), HELD);
        let dex_wallet_start = c.dex_wallet(token);
        let alice_wallet_start = c.wallet(token, alice());
        let before = c.solvency(token);
        assert_eq!(before.held, before.books, "{before:?}");

        // A, the withdrawal's own call: refused with TemporarilyUnavailable, reply held.
        fake.fail_next(
            Method::Transfer,
            TransferFromError::TemporarilyUnavailable,
            1,
        );
        fake.hold_next(1);
        // B, the next transfer: first waits for a call to the other fake ledger, whose reply
        // is held, then executes as usual.
        let wait = OutgoingCall::new(
            c.fake_other.ledger,
            "icrc1_transfer",
            TransferArg {
                from_subaccount: None,
                to: Account {
                    owner: user(9),
                    subaccount: None,
                },
                fee: None,
                created_at_time: None,
                memo: None,
                amount: Nat::from(1u8),
            },
        );
        fake.misbehave_next(Method::Transfer, Misbehaviour::Reenter(wait), 1);
        delay.hold_next(1);

        let start = c.event_count();
        let call = c.submit_withdraw(alice(), token, AMOUNT, None);
        c.rounds(5);
        assert!(!c.finished(&call));

        // The SNS lowers the timeout while A waits inside its own 50 s wait.
        let lowered = LimitsUpdate {
            ledger_call_timeout_seconds: Some(LOWERED_SECONDS as u32),
            ..LimitsUpdate::default()
        };
        assert_executed(
            &c.dex
                .propose_settings(vec![SettingsAction::SetLimits(lowered)]),
        );
        let limits = c.dex.config().limits;
        assert_eq!(
            u64::from(limits.ledger_call_timeout_seconds),
            LOWERED_SECONDS
        );

        // Nothing is sent again while A waits, whatever the settle timer does meanwhile.
        c.advance(TIMEOUT_SECONDS - 15);
        assert!(!c.finished(&call));
        assert_eq!(fake.received_through(Method::Transfer).len(), 1);

        // A's wait ends with its answer lost: the withdrawal waits for the settle timer. The
        // lost answer closed the token, so the first run only reads the fee and reopens it.
        c.advance(20);
        let id = CustodyEnv::pending_withdrawal(c.outcome(call));
        let mut runs = 0;
        while fake.received_through(Method::Transfer).len() < 2 {
            assert!(runs < 3, "the settle timer never sent the call again");
            c.run_settle_timer();
            runs += 1;
        }
        let sent = fake.received_through(Method::Transfer);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].arg, sent[1].arg, "B is A's call");

        // B waits on the other ledger past its own 10 s wait: its answer is lost too.
        c.advance(LOWERED_SECONDS + 1);
        assert_eq!(c.status_of(id), Open::Pending);
        // A's refusal comes now and reaches nothing; then B executes on the ledger.
        fake.release();
        delay.release();
        c.rounds(10);
        assert_eq!(c.wallet(token, alice()) - alice_wallet_start, AMOUNT);
        assert_eq!(
            c.status_of(id),
            Open::Pending,
            "the DEX never saw B execute"
        );

        // B's lost answer closed the token: the first settle run only reads the fee and
        // reopens it, and sends nothing.
        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        assert_eq!(
            c.withdraw(alice(), token, AMOUNT, None),
            Err(WithdrawError::Rejected(down))
        );
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        assert_eq!(fake.received_through(Method::Transfer).len(), 2);
        // The next identical call gets Duplicate of B, and the record closes as paid.
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(fake.received_through(Method::Transfer).len(), 3);
        let paid = c.wallet(token, alice()) - alice_wallet_start;
        let spent = dex_wallet_start - c.dex_wallet(token);
        assert_eq!(paid, AMOUNT, "the recipient was paid once");
        assert_eq!(spent, AMOUNT + FAKE_FEE, "the DEX's account paid once");
        assert_eq!(c.balance(alice(), token), HELD - AMOUNT - FAKE_FEE);
        let after = c.solvency(token);
        assert!(!after.open, "{after:?}");
        assert_eq!(after.held, after.books, "no shortfall: {after:?}");

        // The record's own events: started, two lost answers, then settled by Duplicate.
        let record: Vec<EventKind> = c
            .kinds_since(start)
            .into_iter()
            .filter(|kind| !matches!(kind, EventKind::LimitsSet { .. }))
            .collect();
        let numbers: Vec<u8> = record.iter().map(EventKind::number).collect();
        // WithdrawStarted, TransferPending twice, TransferSettled.
        assert_eq!(numbers, [10, 18, 18, 16], "{record:?}");
        let transfers: Vec<Option<TransferId>> = record.iter().map(transfer_of).collect();
        assert_eq!(transfers, [Some(TransferId(id)); 4]);
        let duplicate = matches!(
            record.last(),
            Some(EventKind::TransferSettled {
                duplicate: true,
                ..
            })
        );
        assert!(duplicate, "{record:?}");
    });
}

/// The transfer an event of a withdrawal names; `None` for every other kind.
fn transfer_of(kind: &EventKind) -> Option<TransferId> {
    match kind {
        EventKind::WithdrawStarted { transfer, .. }
        | EventKind::TransferPending { transfer, .. }
        | EventKind::TransferSettled { transfer, .. } => Some(*transfer),
        _ => None,
    }
}

/// The fee the fake ledger charges after it changes.
const NEW_FEE: u128 = 25;

/// A deposit lands and the DEX loses the ledger's answer. The ledger's fee then changes, and
/// an SNS RefreshTokenFee stores the new fee. The settle timer's resend still names the first
/// call's fee, so it is the identical call. The ledger checks the fee before duplicates, as
/// DFINITY's ledgers do, and refuses it with BadFee though the first call landed. After a lost
/// answer that proves nothing: the record waits, and the landed tokens stay counted as an open
/// deposit. Once the fee is back, the next resend gets Duplicate and alice is credited once.
#[test]
fn fix_landed_deposit_resend_refused_for_its_fee_waits_and_credits_once() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.ready_to_deposit(token, alice(), AMOUNT);
        let wallet = c.wallet(token, alice());
        let dex_wallet = c.dex_wallet(token);
        let id = c.lost_deposit(alice(), token, AMOUNT);
        assert_eq!(wallet - c.wallet(token, alice()), AMOUNT + FAKE_FEE);
        assert_eq!(
            c.dex_wallet(token) - dex_wallet,
            AMOUNT,
            "the first call landed"
        );

        fake.set_fee(NEW_FEE);
        let refresh = SettingsAction::RefreshTokenFee {
            ledger: token.ledger,
        };
        assert_executed(&c.dex.propose_settings(vec![refresh]));
        assert_eq!(c.fee_of(token), NEW_FEE);

        // The lost answer closed the token: the first settle run only reads the fee and
        // reopens it, and sends nothing.
        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        assert_eq!(
            c.deposit(alice(), token, AMOUNT),
            Err(DepositError::Rejected(down))
        );
        let calls = fake.received().len();
        c.run_settle_timer();
        assert_eq!(fake.received().len(), calls);
        assert_eq!(c.status_of(id), Open::Pending);
        // The resend names the first fee and gets BadFee: the record waits.
        c.run_settle_timer();
        let resent = fake.received()[calls..].to_vec();
        let [Received {
            arg: ReceivedArg::TransferFrom(arg),
            ..
        }] = &resent[..]
        else {
            panic!("one resend of the deposit: {resent:?}");
        };
        assert_eq!(arg.fee, Some(Nat::from(FAKE_FEE)));
        assert_eq!(c.status_of(id), Open::Pending);
        assert_eq!(c.balance(alice(), token), 0);
        let waiting = c.solvency(token);
        assert!(waiting.open, "{waiting:?}");
        assert_eq!(waiting.held, waiting.books + AMOUNT, "{waiting:?}");
        assert_eq!(waiting.depositing, AMOUNT, "{waiting:?}");

        // The fee goes back: the next resend gets Duplicate, and alice is credited once.
        fake.set_fee(FAKE_FEE);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.balance(alice(), token), AMOUNT);
        assert_eq!(
            wallet - c.wallet(token, alice()),
            AMOUNT + FAKE_FEE,
            "charged once"
        );
        let closed = c.solvency(token);
        assert!(!closed.open, "{closed:?}");
        assert_eq!(closed.held, closed.books, "{closed:?}");
    });
}

/// The upgrade argument of DFINITY's ICRC ledger, cut down to its fee.
#[derive(CandidType)]
enum IcrcLedgerArgument {
    Upgrade(Option<IcrcUpgradeArgs>),
}

#[derive(CandidType)]
struct IcrcUpgradeArgs {
    transfer_fee: Option<Nat>,
}

/// Sets the fee of the ICRC ledger of `token` to `fee`, by an upgrade, as its controller.
fn set_icrc_fee(c: &CustodyEnv, token: Token, fee: u128) {
    let arg = Some(IcrcLedgerArgument::Upgrade(Some(IcrcUpgradeArgs {
        transfer_fee: Some(Nat::from(fee)),
    })));
    c.pic()
        .upgrade_canister(
            token.ledger,
            IC_ICRC2_LEDGER.clone(),
            encode_one(arg).unwrap(),
            Some(c.minter),
        )
        .expect("the ICRC ledger did not upgrade");
}

/// How long DFINITY's ledgers keep a transaction for their duplicate check, and the drift they
/// allow, in seconds.
const WINDOW_SECONDS: u64 = 24 * 60 * 60 + 2 * 60;

/// The owner's rule on DFINITY's ICRC ledger code. A deposit names the token's fee and every
/// resend names it again. The deposit lands and the DEX loses the ledger's answer. The
/// ledger's fee then changes, by an upgrade, and the SNS stores the new fee. The settle
/// timer's resend is refused with BadFee, which the ledger checks before duplicates, so alice
/// is never charged twice: the record waits, and the landed tokens stay counted as an open
/// deposit. The fee never comes back: after the ledger's 24 hour window the record is Stuck,
/// for the SNS to decide, and the DEX still holds every token its books and open records
/// count.
#[test]
fn fix_landed_deposit_resend_refused_for_its_fee_is_stuck_after_the_window() {
    with_custody(|c| {
        let token = c.icrc;
        let new_fee = 2 * REAL_FEE;
        c.ready_to_deposit(token, alice(), AMOUNT);
        let dex_wallet = c.dex_wallet(token);
        let id = c.lost_deposit(alice(), token, AMOUNT);
        assert_eq!(c.wallet(token, alice()), 0);
        assert_eq!(
            c.dex_wallet(token) - dex_wallet,
            AMOUNT,
            "the first call landed"
        );
        let named = c.transfer(id).and_then(|view| view.fee);
        assert_eq!(named, Some(Nat::from(REAL_FEE)), "the call named the fee");

        let start = c.event_count();
        set_icrc_fee(c, token, new_fee);
        let refresh = SettingsAction::RefreshTokenFee {
            ledger: token.ledger,
        };
        assert_executed(&c.dex.propose_settings(vec![refresh]));
        assert_eq!(c.fee_of(token), new_fee);
        // Alice could pay the deposit a second time at the new fee: a resend the ledger took
        // for a new transfer would land.
        c.mint(token, alice(), AMOUNT + 2 * new_fee);
        c.approve_dex(token, alice(), AMOUNT + new_fee);
        let spare = c.wallet(token, alice());

        // The lost answer closed the token: the first settle run only reads the fee and
        // reopens it, and sends nothing.
        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        assert_eq!(
            c.deposit(alice(), token, AMOUNT),
            Err(DepositError::Rejected(down))
        );
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        assert_eq!(c.wallet(token, alice()), spare);
        // The resend names the first fee and gets BadFee: the record waits.
        c.run_settle_timer();
        let refused = |kind: &EventKind| {
            matches!(
                kind,
                EventKind::TransferPending {
                    transfer,
                    reply: LedgerReply::Refused(LedgerError::BadFee { expected_fee }),
                    ..
                } if *transfer == TransferId(id) && *expected_fee == new_fee
            )
        };
        let kinds = c.kinds_since(start);
        assert!(kinds.iter().any(refused), "{kinds:?}");
        assert_eq!(c.status_of(id), Open::Pending);
        let waiting = c.solvency(token);
        assert!(waiting.open, "{waiting:?}");
        assert_eq!(waiting.held, waiting.books + AMOUNT, "{waiting:?}");
        assert_eq!(waiting.depositing, AMOUNT, "{waiting:?}");

        // After the window the record is Stuck, uncredited, and every token is accounted for.
        c.advance(WINDOW_SECONDS);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Stuck);
        let stuck = EventKind::TransferStuck {
            transfer: TransferId(id),
        };
        assert!(c.kinds_since(start).contains(&stuck));
        assert_eq!(c.balance(alice(), token), 0);
        assert_eq!(c.wallet(token, alice()), spare, "charged once");
        let numbers = c.solvency(token);
        assert!(numbers.open, "{numbers:?}");
        assert_eq!(numbers.held, numbers.books + AMOUNT, "{numbers:?}");
        assert_eq!(numbers.depositing, AMOUNT, "{numbers:?}");
    });
}
