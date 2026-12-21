//! The admission items of the fix round, on PocketIC: deposits on a ledger of another kind
//! whose answers are lost, Stuck at once, hold no place in a token's room, so deposits and
//! withdrawals of the token still start (FR12); and a deposit costs the same with 500 deposit
//! calls waiting as with none, because admission reads counts and never the waiting list.

use candid::Nat;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use pocket_ic::common::rest::RawMessageId;
use swapic_dex_api_canister::deposit::{self, DepositError};
use swapic_dex_api_canister::{CommonError, Limits};

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, default_limits, user, with_custody, with_custody_limits, CustodyEnv, Open, Token,
    FAKE_FEE,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;

const AMOUNT: u128 = 1_000;

/// The deposit calls the cost test keeps waiting on one ledger: 20 payers with 25 each, 500 in
/// all. The IC lets one canister wait on at most 500 calls to another.
const PAYERS: u8 = 20;
const PER_PAYER: u32 = 25;

/// The default account of user `n`.
fn payer(n: u8) -> Account {
    Account {
        owner: user(n),
        subaccount: None,
    }
}

/// Puts in `account`'s wallet, all of it approved for the DEX, exactly what `count` deposits
/// of `AMOUNT` take.
fn ready_for(c: &CustodyEnv, token: Token, account: Account, count: u32) {
    let needed = u128::from(count) * (AMOUNT + token.fee);
    c.mint(token, account, needed + token.fee);
    c.approve_dex(token, account, needed);
}

/// The open transfers of `token`, as the DEX counts them.
fn open_of(c: &CustodyEnv, token: Token) -> u32 {
    c.custody()
        .open
        .iter()
        .find(|(ledger, _)| *ledger == token.ledger)
        .map_or(0, |(_, count)| *count)
}

/// Checks `measured` against the number this file records for `name`: at most 10% above it.
/// The number was measured in CI on 2026-12-20 (pipeline 66273), after the fix rounds of
/// 2026-12-16 and 2026-12-17, with the default limits.
fn recorded(name: &str, measured: u128, recorded: u128) {
    println!("cost: {name}: {measured} instructions (recorded {recorded})");
    assert!(
        measured * 10 <= recorded * 11,
        "{name} costs {measured} instructions, more than 10% above the {recorded} recorded"
    );
}

/// On a ledger of another kind a lost deposit answer is Stuck at once. A Stuck record holds no
/// place in its token's room: it counts only against its payer, at most 32 a payer and token.
/// With a room of 8 and at most 4 open deposits a payer: a payer with no allowance opens
/// nothing; a stopped ledger opens nothing and closes the token until the ledger answers the
/// settle timer's fee read; bob's 6 Stuck deposits leave the room empty, so his next deposit,
/// another payer's and alice's withdrawals all go through.
#[test]
fn fix_stuck_deposits_leave_room_for_withdrawals() {
    let limits = Limits {
        max_open_transfers_per_token: 8,
        max_in_flight_per_caller: 4,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        c.bystander_deposits();
        let token = c.fake_other;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);

        // No allowance: the read refuses the deposit, and no deposit call reaches the ledger.
        let unfunded = payer(4);
        c.mint(token, unfunded, 10_000);
        let sent = fake.received_through(Method::TransferFrom).len();
        let refused = TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        };
        assert_eq!(
            c.deposit(unfunded, token, AMOUNT),
            Err(DepositError::DepositFailed(refused))
        );
        // A stopped ledger refuses the read: nothing opens either, and the token stays closed
        // after the ledger starts again, until the settle timer's fee read gets an answer.
        c.stop_ledger(token);
        let reply = c.deposit(bob(), token, AMOUNT);
        assert!(
            matches!(reply, Err(DepositError::LedgerCallFailed { .. })),
            "{reply:?}"
        );
        c.start_ledger(token);
        let down = CommonError::LedgerDown {
            token: token.ledger,
        };
        assert_eq!(
            c.deposit(bob(), token, AMOUNT),
            Err(DepositError::Rejected(down))
        );
        c.run_settle_timer();
        assert_eq!(fake.received_through(Method::TransferFrom).len(), sent);
        assert_eq!(open_of(c, token), 0);

        // Lost answers: bob's 6 Stuck deposits leave the room empty, and his next deposit and
        // another payer's land. Each lost answer closes the token until the settle timer's fee
        // read answers.
        ready_for(c, token, bob(), 7);
        let down = Err(DepositError::Rejected(CommonError::LedgerDown {
            token: token.ledger,
        }));
        let stuck: Vec<u64> = (0..6)
            .map(|_| {
                let id = c.lost_deposit(bob(), token, AMOUNT);
                assert_eq!(c.deposit(bob(), token, AMOUNT), down);
                c.run_settle_timer();
                id
            })
            .collect();
        for id in &stuck {
            assert_eq!(c.status_of(*id), Open::Stuck, "transfer {id}");
        }
        assert_eq!(open_of(c, token), 0);
        let landed = c.deposit(bob(), token, AMOUNT);
        assert!(landed.is_ok(), "{landed:?}");
        let other = payer(5);
        ready_for(c, token, other, 1);
        let landed = c.deposit(other, token, AMOUNT);
        assert!(landed.is_ok(), "{landed:?}");

        for _ in 0..2 {
            CustodyEnv::completed_block(&c.withdraw(alice(), token, AMOUNT, None));
        }
        assert_eq!(open_of(c, token), 0);
        c.assert_bystander_unharmed();
    });
}

/// What one more deposit of `AMOUNT` by alice into `token` costs the DEX, its `ledger_calls`
/// left out.
fn deposit_cost(c: &CustodyEnv, token: Token, ledger_calls: u128) -> u128 {
    c.ready_to_deposit(token, alice(), AMOUNT);
    let args = CustodyEnv::deposit_args(token, AMOUNT, alice());
    let (reply, cost) =
        c.instructions_of::<_, deposit::Response>(alice().owner, "deposit", &args, ledger_calls);
    assert!(reply.is_ok(), "{reply:?}");
    cost
}

/// Sends `PER_PAYER` deposits of `AMOUNT` from each of `payers` into `token`, and holds them
/// all at the ledger: they wait until `release_deposits`.
fn hold_deposits(c: &CustodyEnv, token: Token, payers: &[Account]) -> Vec<RawMessageId> {
    let count = u32::try_from(payers.len()).unwrap() * PER_PAYER;
    c.fake_ledger(token).hold_next(count);
    let calls: Vec<_> = payers
        .iter()
        .flat_map(|account| (0..PER_PAYER).map(|_| c.submit_deposit(*account, token, AMOUNT)))
        .collect();
    for _ in 0..50 {
        if c.custody().waiting.len() == calls.len() {
            break;
        }
        c.rounds(5);
    }
    assert_eq!(c.custody().waiting.len(), calls.len());
    calls
}

/// Lets the held deposits `calls` into `token` land, and checks that each one did.
fn release_deposits(c: &CustodyEnv, token: Token, calls: Vec<RawMessageId>) {
    c.fake_ledger(token).release();
    c.rounds(20);
    for call in calls {
        let reply: deposit::Response = c.outcome(call);
        assert!(reply.is_ok(), "{reply:?}");
    }
    assert!(c.custody().waiting.is_empty());
}

/// A deposit costs the same, within 10%, with 500 deposit calls waiting as with none:
/// admission reads one count per token and one per payer and token, never the waiting list.
/// The 500 wait on one ledger, the most calls the IC lets one canister have in flight to
/// another, and the measured deposits go to a second one. A deposit costs more once the DEX
/// has seen more deposits (500 of them add about 11% here), so the same 500 deposits go
/// through once before both measurements: then only the waiting calls differ. A deposit on a
/// ledger of another kind, with its allowance read, costs what this file records.
#[test]
fn fix_deposit_cost_does_not_grow_with_waiting_entries() {
    with_custody(|c| {
        let slow = c.fake;
        let measured = c.add_fake(FAKE_FEE);
        let other = c.fake_other;
        // Alice's first deposits make her balance rows; the measured ones update them.
        c.deposit_ok(measured, alice(), AMOUNT);
        c.deposit_ok(other, alice(), AMOUNT);
        let dfinity = deposit_cost(c, measured, 1);
        // On a ledger of another kind the deposit reads the allowance first: two ledger calls.
        let read_first = deposit_cost(c, other, 2);
        println!("cost: a deposit on a Dfinity ledger costs {dfinity} instructions");
        recorded(
            "deposit on another ledger, with its allowance read",
            read_first,
            1_203_266,
        );

        let payers: Vec<Account> = (0..PAYERS).map(|n| payer(10 + n)).collect();
        for account in &payers {
            ready_for(c, slow, *account, 2 * PER_PAYER);
        }
        let calls = hold_deposits(c, slow, &payers);
        release_deposits(c, slow, calls);
        let idle = deposit_cost(c, measured, 1);
        let calls = hold_deposits(c, slow, &payers);
        let waiting = c.custody().waiting.len();
        assert!(waiting >= 500);
        let busy = deposit_cost(c, measured, 1);
        println!("cost: a deposit with 0 waiting: {idle}; with {waiting} waiting: {busy}");
        assert!(
            busy * 10 <= idle * 11 && idle * 10 <= busy * 11,
            "a deposit costs {idle} instructions with no call waiting and {busy} with {waiting}"
        );
        release_deposits(c, slow, calls);
    });
}
