//! SNS governance only: runs an adopted treasury proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. Each token's open transfers
//! must leave room for all of the proposal's withdrawals of that token; the caps on calls in
//! flight never refuse it. Once committed, the withdrawals are sent; one the ledger refuses
//! goes back into the protocol fees.

use crate::TreasuryAction;

pub type Args = Vec<TreasuryAction>;
pub type Response = ();
