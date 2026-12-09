//! SNS governance only: runs an adopted settings proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. An action whose target state
//! the DEX already has is skipped, with no event: an approval of a ledger approved with the
//! same symbol, decimals, fee and kind, or a fee tier that exists with the same tick spacing.

use crate::SettingsAction;

pub type Args = Vec<SettingsAction>;
pub type Response = ();
