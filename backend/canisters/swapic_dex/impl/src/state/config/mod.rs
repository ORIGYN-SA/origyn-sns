//! The rules on settings that install and the governance actions share: the stored layout,
//! the default limits and their ranges, and the checks on fee tiers, guardians and the commit
//! hash. The caps on lists and text keep every `Installed` and `Upgraded` event small: a
//! page of events always holds its first event, so one huge event would block every page
//! that starts at it.

use std::collections::BTreeSet;

use candid::Principal;
use swapic_dex_core::types::{FeeTier, Limits};

/// The layout this code reads and writes. An upgrade refuses any other stored value.
pub const LAYOUT_VERSION: u32 = 1;

/// The most guardian keys.
pub const MAX_GUARDIANS: usize = 3;

/// The most fee tiers.
pub const MAX_FEE_TIERS: usize = 16;

/// The longest commit hash an install or upgrade records, in bytes: a SHA-256 git hash in
/// hex.
pub const MAX_COMMIT_HASH_BYTES: usize = 64;

/// The page size of a listing that names no limit.
pub const DEFAULT_PAGE_LIMIT: u32 = 100;

/// The share of each admission room kept for exits, in percent: of `max_in_flight_total`, and
/// of each token's `max_open_transfers_per_token`. Exits (withdrawals, refunds and leftovers)
/// may use a whole room; deposits only the rest. Deposits need nothing at stake and can wait
/// on a slow ledger, so without this share they could fill a room and refuse every exit; with
/// it, a flood of deposits refuses only new deposits. A Stuck record holds no room: the Stuck
/// thresholds (`MAX_STUCK_PER_USER`, `MAX_STUCK_PER_TOKEN`) bound those. A fixed share of the
/// limits the SNS sets, not a limit of its own: a pool of 4,000 keeps 1,000 for exits.
pub const EXIT_SHARE_PERCENT: u32 = 25;

/// The limits a fresh install gets when its argument names none. The step limits come from
/// the measured worst cases (integration test `cost.rs`): the worst four-hop swap from a
/// wallet to a wallet costs about 132 K instructions a step, so 5,000 steps keep it near
/// 0.66 B. A quote costs about 34 K a step. quote_many shares as many steps as one swap may
/// take, never fewer, so one call prices at most what the longest swap runs: 5,000 steps,
/// near 0.17 B. The ledger call timeout is its ceiling, 50 s (see `limit_ranges`).
pub fn default_limits() -> Limits {
    Limits {
        max_swap_steps: 5_000,
        max_quote_routes: 10,
        max_quote_steps: 5_000,
        max_page_size: 500,
        max_events_per_page: 1_000,
        max_in_flight_per_caller: 32,
        max_in_flight_total: 2_000,
        max_open_transfers_per_token: 1_000,
        ledger_call_timeout_seconds: 50,
        settle_interval_seconds: 60,
        settle_batch: 20,
    }
}

/// The values one limit may take, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitRange {
    pub name: &'static str,
    pub min: u32,
    pub max: u32,
}

/// A limit outside its range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitError {
    pub range: LimitRange,
    pub value: u32,
}

/// Every limit with its value in `limits` and its range. The ceilings are fixed in code; the
/// SNS sets values inside them.
pub fn limit_ranges(limits: &Limits) -> [(LimitRange, u32); 11] {
    let range = |name, min, max| LimitRange { name, min, max };
    [
        (range("max_swap_steps", 1, 10_000), limits.max_swap_steps),
        (range("max_quote_routes", 1, 20), limits.max_quote_routes),
        (range("max_quote_steps", 1, 16_000), limits.max_quote_steps),
        (range("max_page_size", 1, 1_000), limits.max_page_size),
        (
            range("max_events_per_page", 1, 2_000),
            limits.max_events_per_page,
        ),
        (
            range("max_in_flight_per_caller", 1, 1_000),
            limits.max_in_flight_per_caller,
        ),
        (
            range("max_in_flight_total", 1, 10_000),
            limits.max_in_flight_total,
        ),
        (
            range("max_open_transfers_per_token", 1, 10_000),
            limits.max_open_transfers_per_token,
        ),
        // Before an upgrade SNS root stops the DEX and waits at most 300 s for its calls to
        // end; a call context still waiting on a ledger then blocks the upgrade. One call
        // context awaits at most 5 ledger calls in a row: a wallet swap or a wallet add
        // deposits, sends that deposit once more after TooOld or CreatedInFuture, withdraws,
        // sends the rebuilt withdrawal once more after TooOld or CreatedInFuture, and reads
        // the fee after BadFee. On a ledger of another kind the deposit's allowance read
        // takes the place of its resend, which it never sends. So 5 times this maximum,
        // 250 s, stays well inside the window.
        // The maximum was 120 s before, but no swapic_dex was ever installed with it, so no
        // stored config can hold a value above 50 and none needs a migration.
        (
            range("ledger_call_timeout_seconds", 10, 50),
            limits.ledger_call_timeout_seconds,
        ),
        (
            range("settle_interval_seconds", 10, 3_600),
            limits.settle_interval_seconds,
        ),
        (range("settle_batch", 1, 100), limits.settle_batch),
    ]
}

/// Checks that every limit is inside its range.
pub fn check_limits(limits: &Limits) -> Result<(), LimitError> {
    match limit_ranges(limits)
        .into_iter()
        .find(|(range, value)| !(range.min..=range.max).contains(value))
    {
        Some((range, value)) => Err(LimitError { range, value }),
        None => Ok(()),
    }
}

/// Why a list of fee tiers is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeTierListError {
    Empty,
    TooMany {
        count: usize,
    },
    /// Two tiers with the same fee would make a pool key name two tick spacings.
    RepeatedFee {
        pips: u32,
    },
}

/// Checks the fee tiers of an install: at least one, at most `MAX_FEE_TIERS`, each fee once.
pub fn check_fee_tiers(tiers: &[FeeTier]) -> Result<(), FeeTierListError> {
    if tiers.is_empty() {
        return Err(FeeTierListError::Empty);
    }
    if tiers.len() > MAX_FEE_TIERS {
        return Err(FeeTierListError::TooMany { count: tiers.len() });
    }
    let mut seen = BTreeSet::new();
    match tiers.iter().find(|tier| !seen.insert(tier.fee)) {
        Some(tier) => Err(FeeTierListError::RepeatedFee {
            pips: tier.fee.pips(),
        }),
        None => Ok(()),
    }
}

/// A commit hash longer than `MAX_COMMIT_HASH_BYTES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitHashTooLong {
    pub bytes: usize,
}

/// Checks the commit hash of an install or upgrade: at most `MAX_COMMIT_HASH_BYTES` bytes.
pub fn check_commit_hash(commit_hash: &str) -> Result<(), CommitHashTooLong> {
    match commit_hash.len() {
        bytes if bytes > MAX_COMMIT_HASH_BYTES => Err(CommitHashTooLong { bytes }),
        _ => Ok(()),
    }
}

/// Why a list of guardian keys is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardianListError {
    TooMany { count: usize },
    Anonymous,
    Repeated(Principal),
}

/// Checks a list of guardian keys: at most three, none anonymous, none twice.
pub fn check_guardians(guardians: &[Principal]) -> Result<(), GuardianListError> {
    if guardians.len() > MAX_GUARDIANS {
        return Err(GuardianListError::TooMany {
            count: guardians.len(),
        });
    }
    if guardians.contains(&Principal::anonymous()) {
        return Err(GuardianListError::Anonymous);
    }
    let mut seen = BTreeSet::new();
    match guardians.iter().find(|guardian| !seen.insert(**guardian)) {
        Some(guardian) => Err(GuardianListError::Repeated(*guardian)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
