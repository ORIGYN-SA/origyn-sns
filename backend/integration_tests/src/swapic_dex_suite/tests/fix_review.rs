//! The items of the MR review round, on PocketIC: the settings validator calls no ledger; a
//! ledger's huge numbers in a refusal leave it a refusal; a call that deposits is an entry for
//! every token it touches; a stopped ledger, or one that does not answer, closes its token
//! until it answers a fee read, and Stuck records count against their user, never the token's
//! room; a wallet swap deposits before any math; and an exact output from a DEX balance needs
//! its maximum there first.

use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use pocket_ic::common::rest::RawMessageId;
use pocket_ic::RejectResponse;
use swapic_dex_api_canister::deposit::DepositError;
use swapic_dex_api_canister::swap::{self, SwapError};
use swapic_dex_api_canister::withdraw::{self, WithdrawArgs, WithdrawError};
use swapic_dex_api_canister::{CommonError, LedgerKind, Limits, SettingsAction, SwapFailure};

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, default_limits, user, with_custody, with_custody_limits, CustodyEnv, Open, Token,
    FAKE_FEE,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;
use crate::swapic_dex_suite::setup::gate::{canister_payer, door_refused, would_fail, WOULD_FAIL};
use crate::swapic_dex_suite::setup::governance::{assert_failed, FakeSpec};
use crate::swapic_dex_suite::setup::trading::{
    exact_input, exact_output, from_dex, from_wallet, nat, raw, swap_args, to_dex, to_wallet,
    FEE_MEDIUM,
};

/// The most Stuck transfers one user may have of one token.
const MAX_STUCK: u32 = 32;

/// The open transfers of `token` that hold its room, as the DEX counts them.
fn open_of(c: &CustodyEnv, token: Token) -> u32 {
    c.custody()
        .open
        .iter()
        .find(|(ledger, _)| *ledger == token.ledger)
        .map_or(0, |(_, count)| *count)
}

/// The default account of user `n`.
fn account(n: u8) -> Account {
    Account {
        owner: user(n),
        subaccount: None,
    }
}

/// An ApproveToken of `ledger` as `symbol`, with 8 decimals, the fake fee, a module hash of
/// 0xAB bytes and `controller` as the only controller.
fn approval(ledger: Principal, symbol: &str, controller: Principal) -> SettingsAction {
    SettingsAction::ApproveToken {
        ledger,
        symbol: symbol.to_string(),
        decimals: 8,
        fee: Nat::from(FAKE_FEE),
        ledger_kind: LedgerKind::Other,
        ledger_module_hash: vec![0xAB; 32],
        ledger_controllers: vec![controller],
    }
}

/// Item 1: anyone can submit a proposal, and an ApproveToken may name any principal. The
/// settings validator calls none: twenty approvals, nineteen of principals that run nothing and
/// one of a real ledger, validate with no call. The executor still reads the ledger and fails
/// the proposal on a pin that does not match.
#[test]
fn fix_review_the_settings_validator_calls_no_ledger() {
    with_custody(|c| {
        let spec = FakeSpec {
            symbol: "PIN",
            decimals: 8,
            fee: FAKE_FEE,
        };
        let ledger = c.dex.install_fake(c.minter, &spec);
        let mut actions: Vec<SettingsAction> = (0..19u8)
            .map(|n| {
                approval(
                    Principal::from_slice(&[0xE0, n]),
                    &format!("T{n}"),
                    c.minter,
                )
            })
            .collect();
        actions.push(approval(ledger.id, "PIN", c.minter));
        let governance = c.dex.sns.governance_id;
        let reply: Result<Result<String, String>, RejectResponse> =
            c.dex
                .call_governance(governance, "validate_settings_actions", &actions);
        let text = reply
            .expect("the validator trapped")
            .expect("the validator refused");
        assert_eq!(text.matches("Approve ").count(), 20, "{text}");
        assert!(ledger.received_all().is_empty());

        assert_failed(
            &c.dex
                .propose_settings(vec![approval(ledger.id, "PIN", c.minter)]),
            "action 1 of 1 (ApproveToken): the ledger's module hash is",
        );
        assert!(c.dex.tokens().iter().all(|view| view.ledger != ledger.id));
    });
}

/// Item 3: a ledger with 256-bit numbers. Deposits above 2^127 - 1 are refused before any call,
/// so amount plus fee always fits. A refusal that reports an allowance of 2^128 is still a
/// refusal on every ledger kind: the reply keeps the ledger's exact error and nothing is saved.
#[test]
fn fix_review_huge_numbers_in_a_refusal_leave_it_a_refusal() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            fake.set_allowance(bob(), c.dex_account(), u128::MAX);
            for amount in [u128::MAX, 1 << 127] {
                assert_eq!(
                    c.moves_nothing(|| c.deposit(bob(), token, amount)),
                    Err(DepositError::Rejected(CommonError::AmountTooLarge))
                );
            }
            c.ready_to_deposit(token, bob(), 1_000);
            let huge = TransferFromError::InsufficientAllowance {
                allowance: Nat::from(u128::MAX) + Nat::from(1u8),
            };
            fake.fail_next(Method::TransferFrom, huge.clone(), 1);
            assert_eq!(
                c.changes_nothing(|| c.deposit(bob(), token, 1_000)),
                Err(DepositError::DepositFailed(huge))
            );
            assert!(c.transfers().is_empty());
            assert_eq!(open_of(c, token), 0);
            assert_eq!(c.balance(bob(), token), 0);
        }
        c.assert_bystander_unharmed();
    });
}

/// Item 4: a call that deposits is an entry for every token it touches, the output of a wallet
/// swap included. With a room of 8 a token, of which a quarter is kept for exits, eight
/// principals send wallet swaps from two tokens into the ICRC token, and both ledgers hold
/// the deposits: six start, two are refused, and the exits of the ICRC token keep their share.
/// Bob's withdrawal of it and his swap into it from his DEX balance go through; then the held
/// swaps finish.
#[test]
fn fix_review_held_wallet_swaps_leave_the_exit_share_of_their_output() {
    const AMOUNT: u128 = 100_000;
    let limits = Limits {
        max_open_transfers_per_token: 8,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        c.bystander_deposits();
        let out = c.icrc;
        for token in [c.fake, c.fake_other] {
            c.liquid_pool(token, out, FEE_MEDIUM);
        }
        c.deposit_ok(out, bob(), AMOUNT);
        c.deposit_ok(c.fake, bob(), AMOUNT);
        let swap_of = |token: Token, from: Account, to: Account, wallet: bool| {
            let route = exact_input(token, &[(out, FEE_MEDIUM)], AMOUNT, 0);
            let from = if wallet {
                from_wallet(from)
            } else {
                from_dex(from)
            };
            swap_args(route, from, to_wallet(to))
        };
        let attackers: Vec<(Token, Account)> = (0..8u8)
            .map(|n| {
                let token = if n % 2 == 0 { c.fake } else { c.fake_other };
                (token, account(10 + n))
            })
            .collect();
        for (token, attacker) in &attackers {
            c.ready_to_deposit(*token, *attacker, AMOUNT);
        }
        for token in [c.fake, c.fake_other] {
            c.fake_ledger(token).hold_next(4);
        }
        let calls: Vec<RawMessageId> = attackers
            .iter()
            .map(|(token, attacker)| {
                let args = swap_of(*token, *attacker, *attacker, true);
                c.submit(attacker.owner, "swap", &args)
            })
            .collect();
        c.rounds(5);
        let (refused, held): (Vec<RawMessageId>, Vec<RawMessageId>) =
            calls.into_iter().partition(|call| c.finished(call));
        assert_eq!((refused.len(), held.len()), (2, 6));
        let busy = SwapFailure::TokenBusy { token: out.ledger };
        for call in refused {
            let reply: swap::Response = c.outcome(call);
            assert_eq!(reply, Err(SwapError::Rejected(busy.clone())));
        }

        CustodyEnv::completed_block(&c.withdraw(bob(), out, AMOUNT / 2, None));
        let reply = c.swap(bob().owner, &swap_of(c.fake, bob(), bob(), false));
        assert!(reply.is_ok(), "{reply:?}");

        for token in [c.fake, c.fake_other] {
            c.fake_ledger(token).release();
        }
        c.rounds(20);
        for call in held {
            let reply: swap::Response = c.outcome(call);
            assert!(reply.is_ok(), "{reply:?}");
        }
        assert_eq!(open_of(c, out), 0);
        c.assert_bystander_unharmed();
    });
}

/// Items 2 and 5, a stopped ledger of another kind: alice sends 1,000 withdrawals of 1 token.
/// The first gets the ledger's CanisterError, a lost answer: Stuck at once, and the token
/// closes. The other 999 are refused at once and write nothing, and bob's deposit too. The
/// Stuck record holds no room. The token opens when the ledger answers the settle timer's fee
/// read, and the record stays Stuck.
#[test]
fn fix_review_a_stopped_ledger_closes_its_token_until_it_answers() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake_other;
        c.deposit_ok(token, alice(), 100_000);
        c.ready_to_deposit(token, bob(), 1_000);
        c.stop_ledger(token);
        let first = CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1, None));
        assert_eq!(c.status_of(first), Open::Stuck);

        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        let args: Vec<WithdrawArgs> = (0..999)
            .map(|_| CustodyEnv::withdraw_args(token, 1, alice(), None))
            .collect();
        let replies: Vec<withdraw::Response> =
            c.changes_nothing(|| c.submit_all(alice().owner, "withdraw", &args));
        let refused = Err(WithdrawError::Rejected(down.clone()));
        assert!(replies.iter().all(|reply| *reply == refused));
        assert_eq!(
            c.changes_nothing(|| c.deposit(bob(), token, 1_000)),
            Err(DepositError::Rejected(down.clone()))
        );
        assert_eq!(open_of(c, token), 0);
        assert_eq!(c.transfers().len(), 1);

        // The fee read fails while the ledger is stopped: still closed.
        c.run_settle_timer();
        assert_eq!(c.withdraw(alice(), token, 1, None), refused);
        c.start_ledger(token);
        c.run_settle_timer();
        assert_eq!(c.status_of(first), Open::Stuck);
        let landed = c.deposit(bob(), token, 1_000);
        assert!(landed.is_ok(), "{landed:?}");
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
        c.assert_bystander_unharmed();
    });
}

/// Pass 3, a ledger that does not answer is down too. Alice's withdrawal from the fake ledger
/// waits past the call timeout: the DEX's call ends with SysUnknown, the withdrawal is pending
/// and the token closes. Alice's next withdrawal and bob's deposit are refused with
/// LedgerDown, writing nothing, while another token goes on. The settle timer's fee read
/// answers and opens the token, and the run after sends the identical call, which the ledger
/// answers as a duplicate: alice is paid once.
#[test]
fn fix_review_a_ledger_that_does_not_answer_closes_its_token_until_a_fee_read_answers() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        c.ready_to_deposit(token, bob(), 1_000);
        let wallet = c.wallet(token, alice());
        fake.hold_next(1);
        let call = c.submit_withdraw(alice(), token, 1_000, None);
        c.rounds(5);
        assert!(!c.finished(&call));
        c.pass_call_timeout();
        let id = CustodyEnv::pending_withdrawal(c.outcome(call));
        assert_eq!(c.status_of(id), Open::Pending);
        fake.release();
        c.rounds(5);
        assert_eq!(
            c.wallet(token, alice()) - wallet,
            1_000,
            "the call executed"
        );

        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        assert_eq!(
            c.changes_nothing(|| c.withdraw(alice(), token, 1_000, None)),
            Err(WithdrawError::Rejected(down.clone()))
        );
        assert_eq!(
            c.changes_nothing(|| c.deposit(bob(), token, 1_000)),
            Err(DepositError::Rejected(down))
        );
        c.deposit_ok(c.fake_other, alice(), 10_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), c.fake_other, 1_000, None));

        // The fee read answers: the token opens, and the run after sends the call again.
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        let sent = fake.received_through(Method::Transfer);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].arg, sent[1].arg, "the identical call");
        assert_eq!(c.wallet(token, alice()) - wallet, 1_000, "paid once");
        assert_eq!(c.balance(alice(), token), 100_000 - (1_000 + FAKE_FEE));
        let landed = c.deposit(bob(), token, 1_000);
        assert!(landed.is_ok(), "{landed:?}");
        c.assert_bystander_unharmed();
    });
}

/// Item 5: a user has at most 32 Stuck transfers of a token. Alice's 32 lost withdrawals on a
/// ledger of another kind are Stuck at once and hold no room; her 33rd withdrawal and her
/// deposit of the token are refused, moving nothing, while bob and alice's other tokens go on.
/// Each lost answer closes the token until the settle timer's fee read answers.
#[test]
fn fix_review_a_user_has_at_most_32_stuck_transfers_of_a_token() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake_other;
        c.deposit_ok(token, alice(), 100_000);
        c.deposit_ok(token, bob(), 100_000);
        c.ready_to_deposit(token, alice(), 1_000);
        let down = Err(WithdrawError::Rejected(CommonError::LedgerDown {
            token: token.ledger,
        }));
        let stuck: Vec<u64> = (0..MAX_STUCK)
            .map(|_| {
                let id = c.lost_withdrawal(alice(), token, 1_000);
                assert_eq!(c.withdraw(bob(), token, 1_000, None), down);
                c.run_settle_timer();
                id
            })
            .collect();
        for id in &stuck {
            assert_eq!(c.status_of(*id), Open::Stuck, "transfer {id}");
        }
        assert_eq!(open_of(c, token), 0);

        let full = CommonError::TooManyStuckTransfers {
            token: token.ledger,
            max: MAX_STUCK,
        };
        assert_eq!(
            c.moves_nothing(|| c.withdraw(alice(), token, 1_000, None)),
            Err(WithdrawError::Rejected(full.clone()))
        );
        assert_eq!(
            c.moves_nothing(|| c.deposit(alice(), token, 1_000)),
            Err(DepositError::Rejected(full))
        );
        CustodyEnv::completed_block(&c.withdraw(bob(), token, 1_000, None));
        c.deposit_ok(c.fake, alice(), 1_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), c.fake, 500, None));
        c.assert_bystander_unharmed();
    });
}

/// Item 6: a wallet swap deposits before any math. Sent by ingress, a swap whose minimum out
/// cannot be met is refused by the door before any deposit, for free. Called by a canister,
/// which never meets the door: without an approval it fails at the ledger; with one, it
/// deposits, runs once and sends the deposit back: the payer pays the deposit and refund
/// fees, and the pool does not move.
#[test]
fn fix_review_a_wallet_swap_deposits_before_any_math() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let pool = c.liquid_pool(token, c.icrc, FEE_MEDIUM);
        let before = c.pool_view(&pool);
        let payer = canister_payer(&c.dex);
        let bob = payer.account;
        let route = exact_input(token, &[(c.icrc, FEE_MEDIUM)], 1_000, 1_000_000);
        let args = swap_args(route, from_wallet(bob), to_dex(bob));
        c.mint(token, bob, 10_000);
        let door = c.moves_nothing(|| door_refused(&c.dex, bob.owner, &args));
        let too_little = format!("{WOULD_FAIL}TooLittleReceived {{");
        assert!(door.reason.starts_with(&too_little), "{}", door.reason);
        let unapproved = TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        };
        assert_eq!(
            payer.swap(&c.dex, &args),
            Err(SwapError::DepositFailed(unapproved))
        );

        c.approve_dex(token, bob, 1_000 + FAKE_FEE);
        let wallet = c.wallet(token, bob);
        let reply = payer.swap(&c.dex, &args);
        assert!(
            matches!(
                reply,
                Err(SwapError::Refunded {
                    error: SwapFailure::TooLittleReceived { .. },
                    ..
                })
            ),
            "{reply:?}"
        );
        assert_eq!(c.wallet(token, bob), wallet - 2 * FAKE_FEE);
        assert_eq!(c.balance(bob, token), 0);
        assert_eq!(c.pool_view(&pool), before);
        c.assert_bystander_unharmed();
    });
}

/// Item 7: an exact output from a DEX balance needs its maximum input in the balance before
/// any math: InsufficientDexBalance, nothing moved. Sent by ingress the door refuses it for
/// free; called by a canister, which never meets the door, the method refuses it. With the
/// maximum there it runs, and only what it used leaves the balance.
#[test]
fn fix_review_an_exact_output_needs_its_maximum_in_the_dex_balance() {
    with_custody(|c| {
        c.liquid_pool(c.fake, c.icrc, FEE_MEDIUM);
        let payer = canister_payer(&c.dex);
        let bob = payer.account;
        c.deposit_ok(c.fake, bob, 1_000);
        let swap = |maximum: u128| {
            let route = exact_output(c.icrc, &[(c.fake, FEE_MEDIUM)], 10, maximum);
            swap_args(route, from_dex(bob), to_dex(bob))
        };
        let short = SwapFailure::InsufficientDexBalance {
            token: c.fake.ledger,
            balance: nat(1_000),
            required: nat(1_001),
        };
        let door = c.moves_nothing(|| door_refused(&c.dex, bob.owner, &swap(1_001)));
        assert_eq!(door.reason, would_fail(&short));
        assert_eq!(
            c.moves_nothing(|| payer.swap(&c.dex, &swap(1_001))),
            Err(SwapError::Rejected(short))
        );
        let ok = payer.swap(&c.dex, &swap(1_000)).expect("the swap failed");
        assert_eq!(raw(&ok.amount_out), 10);
        assert_eq!(c.balance(bob, c.fake), 1_000 - raw(&ok.amount_in));
    });
}
