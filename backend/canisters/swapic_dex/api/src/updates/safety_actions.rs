//! SNS governance only: runs an adopted safety proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. An action that would change
//! nothing is skipped, with no event and no ledger read: switches set to the state they have,
//! the guardians the DEX has (in any order), or a token pause or unpause of a token already in
//! that state. The DEX checks every action again after its ledger reads: an unpause it skipped
//! before them, which now needs the fee it did not read, fails the proposal.

use crate::SafetyAction;

pub type Args = Vec<SafetyAction>;
pub type Response = ();
