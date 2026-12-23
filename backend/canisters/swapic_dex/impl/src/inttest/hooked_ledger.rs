//! The ledger client of integration builds: the IC's, with two test hooks on the transfer
//! calls. Each hook is taken before the call, so a trap after the call cannot undo it.

use std::cell::Cell;

use candid::{Nat, Principal};
use ic_cdk::call::RejectCode;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_core::journal::ErrorText;

use crate::ledger::{
    CallTimeout, CanisterInfoResult, IcLedger, LedgerClient, LedgerOutcome, StandardRecord,
};

thread_local! {
    static LOSE: Cell<u32> = const { Cell::new(0) };
    static TRAP: Cell<bool> = const { Cell::new(false) };
}

/// The DEX treats the replies of its next `count` transfer calls as lost.
pub fn lose_replies(count: u32) {
    LOSE.with(|lose| lose.set(count));
}

/// The callback of the next transfer call traps once the reply arrives.
pub fn trap_after_next() {
    TRAP.with(|trap| trap.set(true));
}

/// What the hooks do to one transfer call.
#[derive(Clone, Copy)]
struct Hooks {
    lose: bool,
    trap: bool,
}

fn take_hooks() -> Hooks {
    let lose = LOSE.with(|lose| {
        let count = lose.get();
        lose.set(count.saturating_sub(1));
        count > 0
    });
    let trap = TRAP.with(|trap| trap.replace(false));
    Hooks { lose, trap }
}

fn after_call<T, E>(hooks: Hooks, outcome: LedgerOutcome<T, E>) -> LedgerOutcome<T, E> {
    if hooks.trap {
        ic_cdk::trap("inttest: trap after the ledger call");
    }
    if hooks.lose {
        return LedgerOutcome::Unknown {
            reject_code: RejectCode::SysUnknown as u32,
            message: ErrorText::new("inttest: the reply was lost"),
        };
    }
    outcome
}

/// `IcLedger` with the hooks.
#[derive(Clone, Copy, Debug, Default)]
pub struct HookedLedger;

impl LedgerClient for HookedLedger {
    async fn icrc1_transfer(
        &self,
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferError> {
        let hooks = take_hooks();
        after_call(hooks, IcLedger.icrc1_transfer(ledger, arg, timeout).await)
    }

    async fn icrc2_transfer_from(
        &self,
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferFromError> {
        let hooks = take_hooks();
        after_call(
            hooks,
            IcLedger.icrc2_transfer_from(ledger, arg, timeout).await,
        )
    }

    async fn icrc1_fee(&self, ledger: Principal, timeout: CallTimeout) -> LedgerOutcome<Nat> {
        IcLedger.icrc1_fee(ledger, timeout).await
    }

    async fn icrc2_allowance(
        &self,
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Allowance> {
        IcLedger.icrc2_allowance(ledger, args, timeout).await
    }

    async fn icrc1_balance_of(
        &self,
        ledger: Principal,
        account: Account,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat> {
        IcLedger.icrc1_balance_of(ledger, account, timeout).await
    }

    async fn icrc1_metadata(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<(String, MetadataValue)>> {
        IcLedger.icrc1_metadata(ledger, timeout).await
    }

    async fn icrc1_supported_standards(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<StandardRecord>> {
        IcLedger.icrc1_supported_standards(ledger, timeout).await
    }

    async fn icrc1_minting_account(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Option<Account>> {
        IcLedger.icrc1_minting_account(ledger, timeout).await
    }

    async fn canister_info(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<CanisterInfoResult> {
        IcLedger.canister_info(ledger, timeout).await
    }
}
