//! SNS governance only: runs an adopted treasury proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. Once committed, the
//! withdrawals are sent; one the ledger refuses goes back into the protocol fees.

use crate::TreasuryAction;

pub type Args = Vec<TreasuryAction>;
pub type Response = ();
