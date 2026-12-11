use candid::{CandidType, Nat, Principal};
use ic_cdk::call::Call;
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};

use ic_cdk_management_canister::CanisterInfoArgs;

use super::{
    failed_outcome, result_outcome, value_outcome, CallTimeout, CanisterInfoResult, LedgerClient,
    LedgerOutcome, StandardRecord,
};

/// The real ledgers, called with bounded waits.
#[derive(Clone, Copy, Debug, Default)]
pub struct IcLedger;

/// Sends one call with a bounded wait and returns the raw reply bytes, or the outcome of a call
/// that got no reply.
async fn send<T, E>(
    call: Call<'_, '_>,
    timeout: CallTimeout,
) -> Result<Vec<u8>, LedgerOutcome<T, E>> {
    call.change_timeout(timeout.seconds)
        .await
        .map(|response| response.into_bytes())
        .map_err(|failure| failed_outcome(&failure))
}

fn with_arg<'m>(ledger: Principal, method: &'m str, arg: impl CandidType) -> Call<'m, 'static> {
    Call::bounded_wait(ledger, method).with_arg(arg)
}

impl LedgerClient for IcLedger {
    async fn icrc1_transfer(
        &self,
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferError> {
        match send(with_arg(ledger, "icrc1_transfer", arg), timeout).await {
            Ok(reply) => result_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc2_transfer_from(
        &self,
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferFromError> {
        match send(with_arg(ledger, "icrc2_transfer_from", arg), timeout).await {
            Ok(reply) => result_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc1_fee(&self, ledger: Principal, timeout: CallTimeout) -> LedgerOutcome<Nat> {
        match send(Call::bounded_wait(ledger, "icrc1_fee"), timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc2_allowance(
        &self,
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Allowance> {
        match send(with_arg(ledger, "icrc2_allowance", args), timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc1_balance_of(
        &self,
        ledger: Principal,
        account: Account,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat> {
        match send(with_arg(ledger, "icrc1_balance_of", account), timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc1_metadata(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<(String, MetadataValue)>> {
        match send(Call::bounded_wait(ledger, "icrc1_metadata"), timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc1_supported_standards(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<StandardRecord>> {
        match send(
            Call::bounded_wait(ledger, "icrc1_supported_standards"),
            timeout,
        )
        .await
        {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn icrc1_minting_account(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Option<Account>> {
        match send(Call::bounded_wait(ledger, "icrc1_minting_account"), timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }

    async fn canister_info(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<CanisterInfoResult> {
        let arg = CanisterInfoArgs {
            canister_id: ledger,
            num_requested_changes: None,
        };
        let call = with_arg(Principal::management_canister(), "canister_info", arg);
        match send(call, timeout).await {
            Ok(reply) => value_outcome(&reply),
            Err(outcome) => outcome,
        }
    }
}
