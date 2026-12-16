//! The ICRC ledger client: every call the DEX makes to a ledger, each with a bounded wait,
//! returning the raw outcome that custody classifies, and the management canister's
//! `canister_info` of a ledger that an approval reads. `testing::TestLedger` is the native
//! double.

mod ic;

use std::convert::Infallible;

use candid::utils::ArgumentDecoder;
use candid::{CandidType, Deserialize, Nat, Principal};
use ic_cdk::call::{CallFailed, RejectCode};
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_core::journal::ErrorText;

pub use ic::IcLedger;
pub use ic_cdk_management_canister::CanisterInfoResult;

/// Work a ledger reply may cost to decode. The replies the DEX reads are small (a number, an
/// account, a few metadata entries or standards), and even a 1.9 MB reply of large values
/// fits; a reply built to cost far more work than its size (a huge `vec null`) does not.
pub const DECODING_QUOTA: usize = 6_000_000;
/// Work spent skipping fields the DEX does not read.
pub const SKIPPING_QUOTA: usize = 10_000;
/// Entries of a reply's type table.
pub const MAX_TYPE_LEN: usize = 1_000;

/// How long the DEX waits for a ledger's reply before the call ends as unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallTimeout {
    pub seconds: u32,
}

/// One entry of `icrc1_supported_standards`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StandardRecord {
    pub name: String,
    pub url: String,
}

/// What one ledger call returned, before custody decides what it means for the journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedgerOutcome<T, E = Infallible> {
    /// The ledger replied with a value.
    Ok(T),
    /// The ledger replied with its own error.
    LedgerError(E),
    /// No definite answer: the bounded wait ended or the reply was lost (`SysUnknown`), or a
    /// reject code this code does not know. The ledger may or may not have executed the call.
    Unknown {
        reject_code: u32,
        message: ErrorText,
    },
    /// The call reached the ledger, which rejected it or failed (`CanisterReject`,
    /// `CanisterError`: an explicit reject, a trap, a stopped ledger). Neither code proves
    /// that nothing ran: a ledger can commit a transfer, await a call of its own and then
    /// trap or reject, so the transfer may have happened. DFINITY's ledgers do so when they
    /// archive old blocks. Custody treats it as an unknown answer on every ledger kind.
    CalleeFailed {
        reject_code: u32,
        message: ErrorText,
    },
    /// The call surely did not run: it was never sent (`reject_code` is `None`), or the IC
    /// rejected it before the ledger ran any code (`SysFatal`, `SysTransient`,
    /// `DestinationInvalid`: the codes ic-cdk's `CallErrorExt::is_clean_reject` lists as
    /// leaving the callee unchanged).
    Rejected {
        reject_code: Option<u32>,
        message: ErrorText,
    },
    /// The ledger replied, but not with the expected type, or with a reply that costs more
    /// than the decode quotas allow.
    DecodeFailed { message: ErrorText },
}

/// The ledger calls the DEX makes. Each one waits at most `timeout` for the reply.
///
/// The futures are not `Send`: a canister runs on one thread.
#[allow(async_fn_in_trait)]
pub trait LedgerClient {
    async fn icrc1_transfer(
        &self,
        ledger: Principal,
        arg: TransferArg,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferError>;

    async fn icrc2_transfer_from(
        &self,
        ledger: Principal,
        arg: TransferFromArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat, TransferFromError>;

    async fn icrc1_fee(&self, ledger: Principal, timeout: CallTimeout) -> LedgerOutcome<Nat>;

    /// The allowance `args.spender` has over `args.account`'s tokens. The DEX reads it before
    /// a deposit on a ledger of another kind.
    async fn icrc2_allowance(
        &self,
        ledger: Principal,
        args: AllowanceArgs,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Allowance>;

    async fn icrc1_balance_of(
        &self,
        ledger: Principal,
        account: Account,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Nat>;

    async fn icrc1_metadata(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<(String, MetadataValue)>>;

    async fn icrc1_supported_standards(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Vec<StandardRecord>>;

    async fn icrc1_minting_account(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<Option<Account>>;

    /// The management canister's `canister_info` of `ledger`: its controllers and module
    /// hash, without its history.
    async fn canister_info(
        &self,
        ledger: Principal,
        timeout: CallTimeout,
    ) -> LedgerOutcome<CanisterInfoResult>;
}

/// The outcome of a call whose reply is a candid `Result`: `Ok` or the ledger's own error.
pub fn result_outcome<T, E>(reply: &[u8]) -> LedgerOutcome<T, E>
where
    T: CandidType + for<'de> Deserialize<'de>,
    E: CandidType + for<'de> Deserialize<'de>,
{
    match decode_reply::<Result<T, E>>(reply) {
        Ok(Ok(value)) => LedgerOutcome::Ok(value),
        Ok(Err(error)) => LedgerOutcome::LedgerError(error),
        Err(message) => LedgerOutcome::DecodeFailed { message },
    }
}

/// The outcome of a call whose reply is a plain value.
pub fn value_outcome<T>(reply: &[u8]) -> LedgerOutcome<T>
where
    T: CandidType + for<'de> Deserialize<'de>,
{
    match decode_reply::<T>(reply) {
        Ok(value) => LedgerOutcome::Ok(value),
        Err(message) => LedgerOutcome::DecodeFailed { message },
    }
}

/// The outcome of a call that got no reply.
pub fn failed_outcome<T, E>(failure: &CallFailed) -> LedgerOutcome<T, E> {
    let message = ErrorText::new(&failure.to_string());
    match failure {
        CallFailed::CallRejected(rejected) => {
            let reject_code = rejected.raw_reject_code();
            match rejected.reject_code() {
                Ok(
                    RejectCode::SysFatal
                    | RejectCode::SysTransient
                    | RejectCode::DestinationInvalid,
                ) => LedgerOutcome::Rejected {
                    reject_code: Some(reject_code),
                    message,
                },
                Ok(RejectCode::CanisterReject | RejectCode::CanisterError) => {
                    LedgerOutcome::CalleeFailed {
                        reject_code,
                        message,
                    }
                }
                Ok(RejectCode::SysUnknown) | Err(_) => LedgerOutcome::Unknown {
                    reject_code,
                    message,
                },
            }
        }
        CallFailed::InsufficientLiquidCycleBalance(_) | CallFailed::CallPerformFailed(_) => {
            LedgerOutcome::Rejected {
                reject_code: None,
                message,
            }
        }
    }
}

/// Decodes one reply value within the quotas. Never panics, whatever the bytes.
pub fn decode_reply<T>(reply: &[u8]) -> Result<T, ErrorText>
where
    T: CandidType + for<'de> Deserialize<'de>,
{
    decode_with_quotas::<(T,)>(reply).map(|(value,)| value)
}

fn decode_with_quotas<Tuple>(reply: &[u8]) -> Result<Tuple, ErrorText>
where
    Tuple: for<'de> ArgumentDecoder<'de>,
{
    let mut config = candid::de::DecoderConfig::new();
    config
        .set_decoding_quota(DECODING_QUOTA)
        .set_skipping_quota(SKIPPING_QUOTA)
        .set_max_type_len(MAX_TYPE_LEN)
        .set_full_error_message(false);
    candid::utils::decode_args_with_config(reply, &config)
        .map_err(|error| ErrorText::new(&error.to_string()))
}

#[cfg(test)]
mod tests;
