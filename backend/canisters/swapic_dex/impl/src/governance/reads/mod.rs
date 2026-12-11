//! What an approval or a fee refresh reads from a ledger, each call with the bounded wait of
//! the ledger client and its decode quotas.
//!
//! An approval reads the ledger's metadata, fee, minting account and standards, asks the
//! management canister for its controllers and module hash, and makes one
//! `icrc2_transfer_from` call, the ICRC-2 check: 1 token from an account of the DEX that never
//! approved anyone. A ledger that enforces allowances refuses it with its own error, which
//! shows it has a working `icrc2_transfer_from`; a ledger that only claims ICRC-2 cannot answer
//! it at all. A ledger that executes the check does not enforce allowances: it moves 1 unit
//! from the check subaccount, and the approval is refused.
//!
//! The amount is 1, not 0: DFINITY's ledger checks the allowance against the amount plus the
//! fee before it touches a balance. With a fee of 0 and an amount of 0 that check passes, and
//! once anyone has sent the probe account a unit the call traps, so one unit would block the
//! approval of every zero-fee token. With an amount of 1 the allowance check refuses it,
//! whatever the fee: no spender was ever approved.

use candid::{Nat, Principal};
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account as IcrcAccount;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_core::governance::LedgerFacts;
use swapic_dex_core::journal::ErrorText;
use swapic_dex_core::types::Account;

use super::text::plain;
use crate::ledger::{CallTimeout, LedgerClient, LedgerOutcome};
use crate::wire::u128_from_nat;

/// The subaccount the `icrc2_transfer_from` of an approval asks 1 token from. The DEX
/// approves no spender for any of its accounts, so a ledger that enforces allowances refuses
/// the check; one that executes it anyway moves 1 unit from this subaccount.
pub const PROBE_SUBACCOUNT: [u8; 32] = [0xFF; 32];

/// The metadata keys of the symbol and the decimals.
pub const SYMBOL_KEY: &str = "icrc1:symbol";
pub const DECIMALS_KEY: &str = "icrc1:decimals";

/// How a call ended without a reply of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoReply {
    /// The bounded wait ended first.
    WaitEnded { reject_code: u32 },
    /// The canister failed the call, or does not have the method.
    CalleeFailed { reject_code: u32 },
    /// The call did not reach the canister.
    NotReached { reject_code: Option<u32> },
    /// The reply did not decode.
    Undecodable,
}

/// Why a ledger read gave no value the DEX can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The call got no reply of its type; `message` is what the IC or the ledger said, which a
    /// refusal shows `plain`.
    NoAnswer {
        method: &'static str,
        why: NoReply,
        message: ErrorText,
    },
    /// `icrc1_metadata` has no entry `key`.
    MissingMetadata { key: &'static str },
    /// `icrc1_metadata` holds `key` with a value of another type, or one out of range.
    BadMetadata { key: &'static str },
    /// The fee does not fit 128 bits.
    FeeTooLarge,
    /// The management canister gave a module hash that is not 32 bytes.
    BadModuleHash { len: usize },
    /// The ledger executed the ICRC-2 check, which no allowance permits: it does not enforce
    /// allowances.
    CheckExecuted,
}

/// Reads ledgers for the governance actions.
pub struct Reader<'a, L> {
    pub ledger: &'a L,
    pub timeout: CallTimeout,
    /// The DEX's own principal.
    pub dex: Principal,
}

impl<L: LedgerClient> Reader<'_, L> {
    /// Everything an approval checks, all calls at once.
    pub async fn facts(&self, ledger: Principal) -> Result<LedgerFacts, ReadError> {
        let client = self.ledger;
        let timeout = self.timeout;
        let (metadata, fee, minting_account, standards, info, probe) = futures::join!(
            client.icrc1_metadata(ledger, timeout),
            client.icrc1_fee(ledger, timeout),
            client.icrc1_minting_account(ledger, timeout),
            client.icrc1_supported_standards(ledger, timeout),
            client.canister_info(ledger, timeout),
            client.icrc2_transfer_from(ledger, self.probe(), timeout),
        );
        let metadata = value("icrc1_metadata", metadata)?;
        let symbol = metadata_text(&metadata, SYMBOL_KEY)?;
        let decimals = metadata_decimals(&metadata)?;
        let fee = fee_value(value("icrc1_fee", fee)?)?;
        let minting_account = value("icrc1_minting_account", minting_account)?
            .map(|account| Account::new(account.owner, account.subaccount));
        let standards = value("icrc1_supported_standards", standards)?
            .into_iter()
            .map(|standard| standard.name)
            .collect();
        let info = value("canister_info", info)?;
        let module_hash = info.module_hash.map(module_hash).transpose()?;
        // A ledger error is what a ledger that enforces allowances answers. A block index
        // means the ledger moved a unit no allowance permits.
        let check: Result<Nat, TransferFromError> = answer("icrc2_transfer_from", probe)?;
        if check.is_ok() {
            return Err(ReadError::CheckExecuted);
        }
        Ok(LedgerFacts {
            symbol,
            decimals,
            fee,
            minting_account,
            standards,
            controllers: info.controllers,
            module_hash,
        })
    }

    /// The ledger's `icrc1_fee`.
    pub async fn fee(&self, ledger: Principal) -> Result<u128, ReadError> {
        let outcome = self.ledger.icrc1_fee(ledger, self.timeout).await;
        fee_value(value("icrc1_fee", outcome)?)
    }

    /// The `icrc2_transfer_from` of an approval: 1 token from the DEX's probe subaccount to
    /// its default account, which a ledger that enforces allowances refuses for want of one.
    pub fn probe(&self) -> TransferFromArgs {
        TransferFromArgs {
            spender_subaccount: None,
            from: IcrcAccount {
                owner: self.dex,
                subaccount: Some(PROBE_SUBACCOUNT),
            },
            to: IcrcAccount {
                owner: self.dex,
                subaccount: None,
            },
            amount: Nat::from(1u8),
            fee: None,
            memo: None,
            created_at_time: None,
        }
    }
}

/// The reply of a call: its value or the ledger's own error. A call with no reply of its type
/// is a `NoAnswer`.
fn answer<T, E>(
    method: &'static str,
    outcome: LedgerOutcome<T, E>,
) -> Result<Result<T, E>, ReadError> {
    let (why, message) = match outcome {
        LedgerOutcome::Ok(value) => return Ok(Ok(value)),
        LedgerOutcome::LedgerError(error) => return Ok(Err(error)),
        LedgerOutcome::Unknown {
            reject_code,
            message,
        } => (NoReply::WaitEnded { reject_code }, message),
        LedgerOutcome::CalleeFailed {
            reject_code,
            message,
        } => (NoReply::CalleeFailed { reject_code }, message),
        LedgerOutcome::Rejected {
            reject_code,
            message,
        } => (NoReply::NotReached { reject_code }, message),
        LedgerOutcome::DecodeFailed { message } => (NoReply::Undecodable, message),
    };
    Err(ReadError::NoAnswer {
        method,
        why,
        message,
    })
}

/// The value of a call whose reply has no error case.
fn value<T>(method: &'static str, outcome: LedgerOutcome<T>) -> Result<T, ReadError> {
    let Ok(value) = answer(method, outcome)?;
    Ok(value)
}

fn fee_value(fee: Nat) -> Result<u128, ReadError> {
    u128_from_nat(&fee).ok_or(ReadError::FeeTooLarge)
}

fn metadata_entry<'a>(
    metadata: &'a [(String, MetadataValue)],
    key: &'static str,
) -> Result<&'a MetadataValue, ReadError> {
    metadata
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
        .ok_or(ReadError::MissingMetadata { key })
}

fn metadata_text(
    metadata: &[(String, MetadataValue)],
    key: &'static str,
) -> Result<String, ReadError> {
    match metadata_entry(metadata, key)? {
        MetadataValue::Text(text) => Ok(text.clone()),
        _ => Err(ReadError::BadMetadata { key }),
    }
}

fn metadata_decimals(metadata: &[(String, MetadataValue)]) -> Result<u8, ReadError> {
    let key = DECIMALS_KEY;
    match metadata_entry(metadata, key)? {
        MetadataValue::Nat(decimals) => u128_from_nat(decimals)
            .and_then(|decimals| u8::try_from(decimals).ok())
            .ok_or(ReadError::BadMetadata { key }),
        _ => Err(ReadError::BadMetadata { key }),
    }
}

fn module_hash(bytes: Vec<u8>) -> Result<[u8; 32], ReadError> {
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| ReadError::BadModuleHash { len: bytes.len() })
}

impl NoReply {
    fn text(self) -> String {
        match self {
            Self::WaitEnded { reject_code } => {
                format!("no reply before the wait ended (reject code {reject_code})")
            }
            Self::CalleeFailed { reject_code } => {
                format!("the canister failed the call (reject code {reject_code})")
            }
            Self::NotReached { reject_code } => format!(
                "the call did not reach the canister (reject code {})",
                reject_code.map_or_else(|| "none".to_owned(), |code| code.to_string())
            ),
            Self::Undecodable => "the reply does not decode".to_owned(),
        }
    }
}

impl ReadError {
    /// The refusal as the proposer and the SNS read it, in plain text. The message the IC or
    /// the ledger gave shows `plain`, cut to `ErrorText::MAX_BYTES`.
    pub fn text(&self) -> String {
        match self {
            Self::NoAnswer {
                method,
                why,
                message,
            } => format!(
                "{method}: {}: {}",
                why.text(),
                plain(message.as_str(), ErrorText::MAX_BYTES)
            ),
            Self::MissingMetadata { key } => format!("icrc1_metadata has no {key}"),
            Self::BadMetadata { key } => {
                format!("icrc1_metadata holds {key} with a value no ICRC-1 ledger has")
            }
            Self::FeeTooLarge => "icrc1_fee is larger than 128 bits".to_owned(),
            Self::BadModuleHash { len } => {
                format!("canister_info gave a module hash of {len} bytes, not 32")
            }
            Self::CheckExecuted => "icrc2_transfer_from: the ledger executed the ICRC-2 check, \
                                    which no allowance permits, so it does not enforce allowances"
                .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests;
