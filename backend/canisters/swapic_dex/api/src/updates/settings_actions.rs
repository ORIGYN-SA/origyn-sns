//! SNS governance only: runs an adopted settings proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. An action that would change
//! nothing, because the DEX already has its target state, is skipped with no event: an
//! approval of a ledger approved with the same symbol, decimals, fee and kind, a fee tier that
//! exists with the same tick spacing, or limits or a protocol fee the DEX has. A fee refresh
//! always stores the fee it reads. The DEX checks every action again after its ledger reads:
//! one it skipped before them, which now needs the read it skipped, fails the proposal.

use crate::SettingsAction;

pub type Args = Vec<SettingsAction>;
pub type Response = ();
