//! Deposits and withdrawals against the fake ledger, the real ICRC ledger and the real ICP
//! ledger: every subaccount and recipient, every ledger answer, lost answers and traps, the
//! settle timer, and the caps.

use swapic_dex_api_canister::deposit::{self, DepositError};
use swapic_dex_api_canister::OpenTransferStatus;

use crate::swapic_dex_suite::setup::custody::{alice, with_custody, TIMEOUT_SECONDS};
use crate::swapic_dex_suite::setup::fake_ledger::Method;

#[test]
fn pocket_ic_ends_a_held_ledger_call_with_sys_unknown_once_the_bounded_wait_ends() {
    with_custody(|c| {
        let fake = c.fake_ledger(c.fake);
        c.ready_to_deposit(c.fake, alice(), 500);
        fake.hold_next(1);

        let call = c.submit_deposit(alice(), c.fake, 500);
        c.rounds(10);
        // The ledger executed the deposit and holds its reply: the DEX still waits.
        assert!(!c.finished(&call));
        assert_eq!(c.wallet(c.fake, alice()), 0);
        assert_eq!(c.dex_wallet(c.fake), 500);
        c.advance(TIMEOUT_SECONDS - 2);
        assert!(!c.finished(&call));

        // Past the timeout the IC ends the wait with SysUnknown, while the ledger still holds
        // its reply.
        c.advance(3);
        let reply: deposit::Response = c.outcome(call);
        let Err(DepositError::DepositPending { transfer_id }) = reply else {
            panic!("{reply:?}");
        };
        let record = c.transfer(transfer_id).unwrap();
        assert!(matches!(record.status, OpenTransferStatus::Pending { .. }));
        println!("the DEX's record after the bounded wait: {record:?}");

        // The late reply goes nowhere; the settle timer sends the call again, the ledger
        // answers Duplicate, and the deposit is credited once.
        fake.release();
        c.rounds(5);
        c.run_settle_timer();
        assert_eq!(c.balance(alice(), c.fake), 500);
        assert!(c.transfers().is_empty());
        assert_eq!(c.dex_wallet(c.fake), 500);
        let sent = fake.received_through(Method::TransferFrom);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].arg, sent[1].arg);
    });
}
