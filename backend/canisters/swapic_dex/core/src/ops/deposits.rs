//! Landed deposits credited to the accounts that paid them, and deposits sent back to their
//! wallets when their call could not use them.
//!
//! A deposit that landed is credited by the commit of the call it paid for: a `deposit` call
//! (`deposit`), or a swap or a liquidity call, whose own operation credits the receipt it is
//! given. When that call cannot use it, `refund_deposits` sends it back in one commit. A
//! deposit whose answer was lost is a journal record; when the settle timer finds it executed,
//! `settle_deposit` closes the record and credits it, or sends it back when it paid for a swap
//! or a liquidity call, as that call has ended.

use super::{back_to_wallet, credit, withdraw_to_wallet, Commit, Unexpected};
use crate::events::{Delivery, DepositReceipt, EventKind, RefundReason};
use crate::journal::{Purpose, TransferKind};
use crate::store::{Overlay, OverlayError, Store};
use crate::types::TransferId;

/// Why a deposit's credit or refund refused. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepositFailure {
    TransferNotFound(TransferId),
    /// The record is a withdrawal; only deposits are credited.
    NotADeposit(TransferId),
    /// A deposit that landed after its call ended is settled by `settle_deposit`, from its
    /// journal record alone; a refund of a call's own landed deposits never names one.
    LateSettle(TransferId),
    /// A credit past `u128`.
    AmountTooLarge,
    Unexpected(Box<Unexpected>),
}

impl From<OverlayError> for DepositFailure {
    fn from(error: OverlayError) -> Self {
        match error {
            OverlayError::BalanceOverflow { .. } | OverlayError::ProtocolFeesOverflow { .. } => {
                Self::AmountTooLarge
            }
            error => Self::Unexpected(Box::new(Unexpected::Overlay(error))),
        }
    }
}

impl From<Unexpected> for DepositFailure {
    fn from(error: Unexpected) -> Self {
        match error {
            Unexpected::Overlay(error) => error.into(),
            error => Self::Unexpected(Box::new(error)),
        }
    }
}

/// Deposits sent back to their wallets, or credited to the DEX balance when they cannot go
/// back, after the call they paid for could not use them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositRefund {
    /// The call the deposits paid for.
    pub purpose: Purpose,
    pub reason: RefundReason,
    /// One per deposit, in order: the withdrawal back to its wallet, or the DEX balance entry
    /// of what stayed.
    pub refunds: Vec<Delivery>,
    /// The landed deposits this commit settles. Empty for `LateSettle`: that deposit is the
    /// journal record the reason names.
    pub deposits: Vec<DepositReceipt>,
}

impl DepositRefund {
    /// The payload of the `DepositRefunded` event.
    pub fn kind(&self) -> EventKind {
        EventKind::DepositRefunded {
            purpose: self.purpose,
            reason: self.reason.clone(),
            refunds: self.refunds.clone(),
            deposits: self.deposits.clone(),
        }
    }

    /// The journal records of the refund withdrawals, in order, to send once committed.
    pub fn withdrawals(&self) -> impl Iterator<Item = TransferId> + '_ {
        self.refunds.iter().filter_map(|delivery| match delivery {
            Delivery::Wallet { transfer, .. } => Some(*transfer),
            Delivery::DexBalance { .. } => None,
        })
    }
}

/// A deposit record the ledger executed, closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettledDeposit {
    /// Credited to the account that paid it, where it stays: a `deposit` call's tokens.
    Credited {
        transfer: TransferId,
        deposit: DepositReceipt,
        duplicate: bool,
    },
    /// The deposit of a swap or a liquidity call, which landed after its call ended: sent back
    /// to its wallet, or credited to the DEX balance when it cannot go back.
    Refunded(DepositRefund),
}

impl SettledDeposit {
    /// The payload of its event: `TransferSettled`, or `DepositRefunded` with `LateSettle`.
    pub fn kind(&self) -> EventKind {
        match self {
            Self::Credited {
                transfer,
                deposit,
                duplicate,
            } => EventKind::TransferSettled {
                transfer: *transfer,
                block_index: deposit.block_index,
                duplicate: *duplicate,
            },
            Self::Refunded(refund) => refund.kind(),
        }
    }
}

/// A landed `deposit` call: credits it and returns the `Deposited` payload.
pub fn deposit<S: Store>(
    ov: &mut Overlay<'_, S>,
    deposit: &DepositReceipt,
) -> Result<EventKind, DepositFailure> {
    credit(ov, deposit)?;
    Ok(EventKind::Deposited {
        token: deposit.token,
        from: deposit.from,
        amount: deposit.amount,
        memo: deposit.memo,
        block_index: deposit.block_index,
    })
}

/// Sends the landed deposits of a call that could not use them back to the wallets they came
/// from, for `purpose` (the call they paid for): the wallet receives the deposit less one
/// ledger fee. At or below the fee, or while withdrawals or the token are paused, the deposit
/// is credited to the DEX balance of its payer instead. Refuses `LateSettle`, which only
/// `settle_deposit` writes.
pub fn refund_deposits<S: Store>(
    ov: &mut Overlay<'_, S>,
    purpose: Purpose,
    reason: RefundReason,
    deposits: &[DepositReceipt],
    commit: Commit,
) -> Result<DepositRefund, DepositFailure> {
    if let RefundReason::LateSettle { transfer, .. } = reason {
        return Err(DepositFailure::LateSettle(transfer));
    }
    let mut refunds = Vec::with_capacity(deposits.len());
    for deposit in deposits {
        refunds.push(refund(ov, deposit, commit)?);
    }
    Ok(DepositRefund {
        purpose,
        reason,
        refunds,
        deposits: deposits.to_vec(),
    })
}

/// Closes the deposit record `transfer`, which the ledger executed at `block_index`. A
/// `deposit` call's tokens are credited to the account that paid them. The deposit of a swap
/// or a liquidity call landed after its call ended, so it goes back to its wallet as
/// `refund_deposits` sends deposits back, in the same commit. Pauses never stop the credit:
/// it finishes what was started.
pub fn settle_deposit<S: Store>(
    ov: &mut Overlay<'_, S>,
    transfer: TransferId,
    block_index: u128,
    duplicate: bool,
    commit: Commit,
) -> Result<SettledDeposit, DepositFailure> {
    let record = ov
        .transfer(transfer)
        .ok_or(DepositFailure::TransferNotFound(transfer))?;
    let TransferKind::Deposit { from } = record.kind else {
        return Err(DepositFailure::NotADeposit(transfer));
    };
    let deposit = DepositReceipt {
        token: record.token,
        from,
        amount: record.amount,
        memo: record.memo,
        block_index,
    };
    ov.set_transfer(transfer, None);
    if !record.purpose.refunds_late_deposit() {
        credit(ov, &deposit)?;
        return Ok(SettledDeposit::Credited {
            transfer,
            deposit,
            duplicate,
        });
    }
    let refunded = refund(ov, &deposit, commit)?;
    Ok(SettledDeposit::Refunded(DepositRefund {
        purpose: record.purpose,
        reason: RefundReason::LateSettle {
            transfer,
            block_index,
            duplicate,
        },
        refunds: vec![refunded],
        deposits: Vec::new(),
    }))
}

/// Sends one landed deposit back to the wallet it came from, by the refund rule: the deposit
/// goes straight into the refund withdrawal and touches no balance. When it cannot go back it
/// is credited to the DEX balance of its payer instead.
fn refund<S: Store>(
    ov: &mut Overlay<'_, S>,
    deposit: &DepositReceipt,
    commit: Commit,
) -> Result<Delivery, Unexpected> {
    let DepositReceipt {
        token,
        from,
        amount,
        ..
    } = *deposit;
    match back_to_wallet(ov, token, amount)? {
        Some(amounts) => {
            withdraw_to_wallet(ov, token, from, from, amounts, Purpose::Refund, commit)
        }
        None => {
            credit(ov, deposit)?;
            Ok(Delivery::DexBalance {
                account: from,
                token,
                amount,
            })
        }
    }
}
