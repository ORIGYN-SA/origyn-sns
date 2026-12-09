//! The fake ledger's books: balances, allowances and the transactions it has seen. A transfer
//! is checked in the order of the reference ICRC ledger: fee, time window, duplicates,
//! allowance, balance. A transfer from the minting account mints, one to it burns.

use std::collections::BTreeMap;

use candid::Nat;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::approve::ApproveError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;

/// How long a transaction counts as a duplicate of an identical one: 24 hours.
pub const WINDOW_NANOS: u64 = 24 * 60 * 60 * 1_000_000_000;

/// How far ahead of the ledger's clock a `created_at_time` may be: 60 seconds.
pub const DRIFT_NANOS: u64 = 60 * 1_000_000_000;

/// The error code of a `GenericError` for a number that does not fit 128 bits.
pub const AMOUNT_TOO_LARGE: u64 = 1;

/// One transfer as the books check it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub from: Account,
    pub to: Account,
    /// The account that spends an allowance; `None` for `icrc1_transfer`.
    pub spender: Option<Account>,
    pub amount: Nat,
    pub fee: Option<Nat>,
    pub created_at_time: Option<u64>,
    /// Equal for identical transactions only: the duplicate check compares it.
    pub key: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Books {
    fee: u128,
    minting_account: Option<Account>,
    balances: BTreeMap<Account, u128>,
    allowances: BTreeMap<(Account, Account), u128>,
    seen: BTreeMap<Vec<u8>, u64>,
    blocks: u64,
}

/// What a transfer does to the supply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Mint,
    Burn,
    Move,
}

impl Books {
    pub fn new(minting_account: Account, fee: u128) -> Self {
        Self {
            fee,
            minting_account: Some(minting_account),
            ..Self::default()
        }
    }

    pub fn fee(&self) -> u128 {
        self.fee
    }

    pub fn set_fee(&mut self, fee: u128) {
        self.fee = fee;
    }

    pub fn minting_account(&self) -> Option<Account> {
        self.minting_account
    }

    pub fn balance(&self, account: &Account) -> u128 {
        self.balances.get(account).copied().unwrap_or(0)
    }

    pub fn allowance(&self, owner: &Account, spender: &Account) -> u128 {
        self.allowances
            .get(&(*owner, *spender))
            .copied()
            .unwrap_or(0)
    }

    /// Adds `amount` to `to` and returns the block index.
    pub fn mint(&mut self, to: Account, amount: u128) -> u64 {
        self.credit(to, amount);
        self.next_block()
    }

    /// Sets the allowance of `spender` over `owner`'s tokens and charges `owner` the fee.
    pub fn approve(
        &mut self,
        owner: Account,
        spender: Account,
        amount: u128,
        fee: Option<u128>,
    ) -> Result<u64, ApproveError> {
        if fee.is_some_and(|fee| fee != self.fee) {
            return Err(ApproveError::BadFee {
                expected_fee: Nat::from(self.fee),
            });
        }
        let balance = self.balance(&owner);
        if balance < self.fee {
            return Err(ApproveError::InsufficientFunds {
                balance: Nat::from(balance),
            });
        }
        self.balances.insert(owner, balance - self.fee);
        self.allowances.insert((owner, spender), amount);
        Ok(self.next_block())
    }

    /// Sets an allowance without a fee or a block, for test setups.
    pub fn set_allowance(&mut self, owner: Account, spender: Account, amount: u128) {
        self.allowances.insert((owner, spender), amount);
    }

    /// Checks `transfer` at time `now` and applies it. Returns the block index.
    pub fn transfer(&mut self, transfer: Transfer, now: u64) -> Result<u64, TransferFromError> {
        let kind = self.kind(&transfer);
        let amount = to_u128(&transfer.amount)?;
        let fee = self.check_fee(kind, amount, transfer.fee.as_ref())?;
        check_time(transfer.created_at_time, now)?;
        if transfer.created_at_time.is_some() {
            if let Some(block) = self.seen.get(&transfer.key) {
                return Err(TransferFromError::Duplicate {
                    duplicate_of: Nat::from(*block),
                });
            }
        }
        let debit = amount.checked_add(fee).ok_or_else(too_large)?;
        let allowance = self.check_allowance(&transfer, debit)?;
        if kind != Kind::Mint {
            let balance = self.balance(&transfer.from);
            if balance < debit {
                return Err(TransferFromError::InsufficientFunds {
                    balance: Nat::from(balance),
                });
            }
            self.balances.insert(transfer.from, balance - debit);
        }
        if kind != Kind::Burn {
            self.credit(transfer.to, amount);
        }
        if let (Some(spender), Some(allowance)) = (transfer.spender, allowance) {
            self.allowances
                .insert((transfer.from, spender), allowance - debit);
        }
        let block = self.next_block();
        if transfer.created_at_time.is_some() {
            self.seen.insert(transfer.key, block);
        }
        Ok(block)
    }

    fn kind(&self, transfer: &Transfer) -> Kind {
        if Some(transfer.from) == self.minting_account {
            Kind::Mint
        } else if Some(transfer.to) == self.minting_account {
            Kind::Burn
        } else {
            Kind::Move
        }
    }

    /// The fee the transfer pays. A mint or a burn pays none; a burn must burn at least the
    /// transfer fee.
    fn check_fee(
        &self,
        kind: Kind,
        amount: u128,
        given: Option<&Nat>,
    ) -> Result<u128, TransferFromError> {
        let expected = match kind {
            Kind::Mint | Kind::Burn => 0,
            Kind::Move => self.fee,
        };
        if given.is_some_and(|given| to_u128(given).ok() != Some(expected)) {
            return Err(TransferFromError::BadFee {
                expected_fee: Nat::from(expected),
            });
        }
        if kind == Kind::Burn && amount < self.fee {
            return Err(TransferFromError::BadBurn {
                min_burn_amount: Nat::from(self.fee),
            });
        }
        Ok(expected)
    }

    /// The spender's allowance when the transfer spends one, checked to cover `debit`.
    fn check_allowance(
        &self,
        transfer: &Transfer,
        debit: u128,
    ) -> Result<Option<u128>, TransferFromError> {
        let Some(spender) = transfer.spender.filter(|spender| *spender != transfer.from) else {
            return Ok(None);
        };
        let allowance = self.allowance(&transfer.from, &spender);
        if allowance < debit {
            return Err(TransferFromError::InsufficientAllowance {
                allowance: Nat::from(allowance),
            });
        }
        Ok(Some(allowance))
    }

    fn credit(&mut self, to: Account, amount: u128) {
        let balance = self.balance(&to).saturating_add(amount);
        self.balances.insert(to, balance);
    }

    fn next_block(&mut self) -> u64 {
        let block = self.blocks;
        self.blocks += 1;
        block
    }
}

/// Refuses a `created_at_time` older than the window or too far ahead of `now`.
fn check_time(created_at_time: Option<u64>, now: u64) -> Result<(), TransferFromError> {
    let Some(created) = created_at_time else {
        return Ok(());
    };
    if created.saturating_add(WINDOW_NANOS) < now {
        return Err(TransferFromError::TooOld);
    }
    if created > now.saturating_add(DRIFT_NANOS) {
        return Err(TransferFromError::CreatedInFuture { ledger_time: now });
    }
    Ok(())
}

/// `value` as a `u128`, or the ledger's refusal of a number that large.
pub fn to_u128(value: &Nat) -> Result<u128, TransferFromError> {
    u128::try_from(&value.0).map_err(|_| too_large())
}

fn too_large() -> TransferFromError {
    TransferFromError::GenericError {
        error_code: Nat::from(AMOUNT_TOO_LARGE),
        message: "the amount does not fit 128 bits".to_string(),
    }
}

#[cfg(test)]
mod tests;
