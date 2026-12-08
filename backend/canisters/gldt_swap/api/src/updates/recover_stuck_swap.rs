use candid::CandidType;
use serde::{Deserialize, Serialize};

use gldt_swap_common::swap::{SwapIndex, SwapInfo};

/// The index of a failed swap of the caller's.
pub type Args = SwapIndex;
/// The swap after the attempt.
pub type Response = Result<SwapInfo, RecoverSwapError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, CandidType)]
pub enum RecoverSwapError {
    /// No failed swap has this index.
    NoSwapExists,
    /// Only the swap's user or an authorized principal may retry it.
    NotAllowed,
    /// The swap is settled: nothing is owed.
    SwapIsNotStuck,
    /// Only an SNS resolution can settle the swap, for this reason.
    NeedsManualCheck(String),
    /// The swap is being settled right now.
    InProgress,
    /// The swap was tried less than 10 minutes ago; try again in this many milliseconds.
    TryAgainLater(u64),
    /// The attempt did not settle the swap, for this reason. It is retried every hour.
    AttemptFailed(String),
}
