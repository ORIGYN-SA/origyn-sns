//! The deliveries of an operation as its reply shows them: what each needs is read from the
//! operation's overlay before the commit, so after the commit nothing can fail, and a credit
//! shows the balance that commit left; then the withdrawals are sent together and every
//! delivery gets its view.

use candid::Principal;
use swapic_dex_api_canister::{Delivery as WireDelivery, Withdrawal, WithdrawalStatus};
use swapic_dex_core::events::Delivery;
use swapic_dex_core::journal::TransferRecord;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{Account, TokenId, TokenInfo};

use crate::custody::{credit_view, withdrawal_view, Custody, Opening};
use crate::env::Env;
use crate::ledger::LedgerClient;

/// One delivery, with what its view needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// A credit to a DEX balance.
    Credit {
        account: Account,
        token: TokenId,
        ledger: Principal,
        amount: u128,
        /// The balance the operation's commit leaves, whatever later calls change while its
        /// withdrawals are sent.
        balance_after: u128,
    },
    /// A committed withdrawal record, sent after the commit.
    Withdrawal {
        record: Box<TransferRecord>,
        token: Box<TokenInfo>,
    },
}

impl Slot {
    /// What `delivery` needs, read from `store`: the operation's overlay before its commit.
    /// `None` when a row it names is missing, which a commit would refuse anyway.
    pub fn of(delivery: &Delivery, store: &impl Store) -> Option<Self> {
        match *delivery {
            Delivery::DexBalance {
                account,
                token,
                amount,
            } => Some(Self::Credit {
                account,
                token,
                ledger: store.token(token)?.ledger,
                amount,
                balance_after: store.balance(&account, token),
            }),
            Delivery::Wallet {
                transfer, token, ..
            } => Some(Self::Withdrawal {
                record: Box::new(store.transfer(transfer)?),
                token: Box::new(store.token(token)?),
            }),
        }
    }

    /// The withdrawal a slot opens, with its token's ledger; `None` for a credit.
    pub fn withdrawn(&self) -> Option<Opening> {
        match self {
            Self::Credit { .. } => None,
            Self::Withdrawal { record, token } => Some(Opening::Withdrawal {
                token: record.token,
                ledger: token.ledger,
            }),
        }
    }
}

/// The slots of `deliveries`, in order, or `None` when a row is missing.
pub fn slots<'a>(
    deliveries: impl IntoIterator<Item = &'a Delivery>,
    store: &impl Store,
) -> Option<Vec<Slot>> {
    deliveries
        .into_iter()
        .map(|delivery| Slot::of(delivery, store))
        .collect()
}

/// The withdrawals among `slots`, for the caps.
pub fn withdrawn<'a>(slots: impl IntoIterator<Item = &'a Slot>) -> Vec<Opening> {
    slots.into_iter().filter_map(Slot::withdrawn).collect()
}

/// Withdrawals sent, with their outcomes in order.
pub struct Sent {
    withdrawals: std::vec::IntoIter<Withdrawal>,
}

/// Sends the withdrawals among `slots` together and settles each answer. Call it right
/// after the commit that wrote them.
pub async fn send<'a, E, L>(
    custody: &Custody<E, L>,
    slots: impl IntoIterator<Item = &'a Slot>,
) -> Sent
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let records = slots
        .into_iter()
        .filter_map(|slot| match slot {
            Slot::Credit { .. } => None,
            Slot::Withdrawal { record, token } => {
                Some((TransferRecord::clone(record), TokenInfo::clone(token)))
            }
        })
        .collect();
    Sent {
        withdrawals: custody.send_withdrawals(records).await.into_iter(),
    }
}

impl Sent {
    /// The view of `slot`: a credit with the balance its commit left, or the next sent
    /// withdrawal with its status. A withdrawal without an outcome shows as pending: its
    /// record is committed and the settle timer settles it.
    pub fn view(&mut self, slot: Slot) -> WireDelivery {
        match slot {
            Slot::Credit {
                account,
                ledger,
                amount,
                balance_after,
                ..
            } => WireDelivery::DexBalance(credit_view(&account, ledger, amount, balance_after)),
            Slot::Withdrawal { record, token } => {
                WireDelivery::Wallet(self.withdrawals.next().unwrap_or_else(|| {
                    withdrawal_view(&record, token.ledger, WithdrawalStatus::Pending)
                }))
            }
        }
    }

    /// The views of `slots`, in order.
    pub fn views(&mut self, slots: Vec<Slot>) -> Vec<WireDelivery> {
        slots.into_iter().map(|slot| self.view(slot)).collect()
    }
}

#[cfg(test)]
mod tests;
