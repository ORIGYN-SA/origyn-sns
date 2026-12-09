//! Settled pulls credited to their owners, and pulled tokens sent back after a failed call.

use super::{send_back, Commit, Unexpected};
use crate::events::{Delivery, EventKind, FundingOf, RefundReason};
use crate::journal::TransferKind;
use crate::store::{Overlay, OverlayError, Store};
use crate::types::{Account, EventId, TokenId, TransferId};

/// Tokens a pull brought into the DEX balance of `account`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pulled {
    pub account: Account,
    pub token: TokenId,
    pub amount: u128,
}

/// A pull that settled and was credited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credited {
    pub transfer: TransferId,
    pub pulled: Pulled,
    pub block_index: u128,
    pub duplicate: bool,
}

impl Credited {
    /// The payload of the `TransferSettled` event.
    pub fn kind(&self) -> EventKind {
        EventKind::TransferSettled {
            transfer: self.transfer,
            block_index: self.block_index,
            duplicate: self.duplicate,
        }
    }
}

/// Pulled tokens sent back, or kept, after their call could not use them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FundingRefund {
    pub pull_event: EventId,
    pub funding_of: FundingOf,
    pub reason: RefundReason,
    /// A wallet push per token above the fee, a DEX balance entry for what stayed.
    pub refunds: Vec<Delivery>,
}

impl FundingRefund {
    /// The payload of the `FundingRefunded` event.
    pub fn kind(&self) -> EventKind {
        EventKind::FundingRefunded {
            pull_event: self.pull_event,
            funding_of: self.funding_of,
            reason: self.reason.clone(),
            refunds: self.refunds.clone(),
        }
    }
}

/// Why a credit or a refund refused. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FundingFailure {
    TransferNotFound(TransferId),
    /// The record is a push; only pulls are credited.
    NotAPull(TransferId),
    InsufficientBalance {
        token: TokenId,
        balance: u128,
        required: u128,
    },
    AmountTooLarge,
    Unexpected(Box<Unexpected>),
}

impl From<OverlayError> for FundingFailure {
    fn from(error: OverlayError) -> Self {
        match error {
            OverlayError::InsufficientBalance {
                token,
                balance,
                required,
                ..
            } => Self::InsufficientBalance {
                token,
                balance,
                required,
            },
            OverlayError::BalanceOverflow { .. } | OverlayError::ProtocolFeesOverflow { .. } => {
                Self::AmountTooLarge
            }
            error => Self::Unexpected(Box::new(Unexpected::Overlay(error))),
        }
    }
}

impl From<Unexpected> for FundingFailure {
    fn from(error: Unexpected) -> Self {
        match error {
            Unexpected::Overlay(error) => error.into(),
            error => Self::Unexpected(Box::new(error)),
        }
    }
}

/// Closes a pull the ledger executed: deletes its record and credits its amount to the
/// account it came from. Pauses never stop this: it finishes what was started.
pub fn credit<S: Store>(
    ov: &mut Overlay<'_, S>,
    transfer: TransferId,
    block_index: u128,
    duplicate: bool,
) -> Result<Credited, FundingFailure> {
    let record = ov
        .transfer(transfer)
        .ok_or(FundingFailure::TransferNotFound(transfer))?;
    let TransferKind::Pull { from } = record.kind else {
        return Err(FundingFailure::NotAPull(transfer));
    };
    ov.add_balance(&from, record.token, record.amount)?;
    ov.set_transfer(transfer, None);
    Ok(Credited {
        transfer,
        pulled: Pulled {
            account: from,
            token: record.token,
            amount: record.amount,
        },
        block_index,
        duplicate,
    })
}

/// Sends pulled tokens back to the wallets they came from, after the call they funded could
/// not use them. Each amount in `credited` sits in the DEX balance of its account already;
/// for a pull that settled after its call ended (`LateSettle`), its record is credited here
/// first. Each amount above its token's fee goes back as a push (the wallet gets the amount
/// minus the fee) unless withdrawals or the token are paused; the rest stays in the DEX
/// balance.
pub fn refund_funding<S: Store>(
    ov: &mut Overlay<'_, S>,
    pull_event: EventId,
    funding_of: FundingOf,
    reason: RefundReason,
    credited: &[Pulled],
    commit: Commit,
) -> Result<FundingRefund, FundingFailure> {
    let mut pulled = credited.to_vec();
    if let RefundReason::LateSettle { transfer } = reason {
        pulled.push(credit(ov, transfer, 0, false)?.pulled);
    }
    let mut refunds = Vec::with_capacity(pulled.len());
    for Pulled {
        account,
        token,
        amount,
    } in pulled
    {
        if amount > 0 {
            refunds.push(send_back(ov, account, token, amount, commit)?);
        }
    }
    Ok(FundingRefund {
        pull_event,
        funding_of,
        reason,
        refunds,
    })
}
