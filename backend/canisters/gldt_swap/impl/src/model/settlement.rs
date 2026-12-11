//! The settlement of failed swaps: a swap that ended without being settled
//! ([`SwapInfo::reserves_nft`]) is undone, so its user gets back what they put in.
//!
//! - A forward swap gives the NFT back to its user, once gldt_swap is seen to hold it.
//! - A reverse swap refunds the GLDT it burned, once gldt_swap is seen to still hold the NFT.
//!   The swap fee is kept, as when a reverse swap fails in its own call.
//!
//! Every attempt first asks the NFT canister who owns the NFT ([`decide`]). A reserved NFT can
//! only have left gldt_swap through its own swap's transfer to the user: no swap may take a
//! reserved NFT, every swap holds its NFTs' guards from before it checks who owns them to the
//! end of its call, and gldt_swap moves NFTs nowhere else. So the user holding it means they
//! got it, and anyone else holding it means something this rests on did not hold (state 2.1.2
//! left, or a user who moved the NFT on before the check): a person finds out.
//!
//! | Type | Status | gldt_swap holds the NFT | Its user does | Anyone else does |
//! |---|---|---|---|---|
//! | Forward | `Init` | give it back | `NftTransferFromFailed`: it never came in | a person |
//! | Forward | `MintFailed`, `ReimburseFailed` | give it back | `Reimbursed` | a person |
//! | Reverse | `Burned`, `NftTransferFailed`, `ReimburseFailed` | refund the GLDT | `Complete`, unless a refund call went out | a person |
//!
//! Some swaps need a person, who checks the ledger and settles the swap by an SNS resolution
//! ([`SwapInfo::sns_resolution`]); each raises one critical alert, and `get_bridge_status` lists
//! them until they are settled:
//!
//! - a forward swap in `NftTransferredFrom` with no stored mint timestamp: its GLDT mint was
//!   sent, and a trap hid the outcome;
//! - a reverse swap in `Init` with no stored burn timestamp: its fee or burn was sent, and a trap
//!   hid the outcome;
//! - every swap that reserved its NFT at the upgrade from 2.1.2, which reserved no NFT of a
//!   failed swap, and whose `Burned` did not mean burned ([`migrate_legacy_swaps`]);
//! - a swap whose NFT is with anyone but gldt_swap or its user;
//! - a reverse swap in `NftTransferFailed` with no refund timestamp: 2.1.2 sent its refund
//!   without a fixed timestamp, and a trap hid the outcome;
//! - a refund, mint or burn whose outcome was still unknown when the ledger's deduplication
//!   window passed;
//! - a reverse swap whose NFT reached its user while a refund may also have been minted.
//!
//! A swap call's mint and burn are one transfer per swap, each with a memo and a
//! `created_at_time` stored in the step that sends it ([`mint_call`], [`burn_call`]). A swap
//! left with no answer that settles them, `NftTransferredFrom` or `Init`, is sent the same
//! transfer again ([`Plan::Resend`]), and the ledger answers `Duplicate` if the first went
//! through (audit finding A2). The fee is one transfer per ledger, with the memo `GLDT-FE` and
//! an id: the swap call refunds it when the swap stops before its burn, and keeps it once the
//! burn was sent; the settlement never refunds a fee. Swaps from before stored no timestamp,
//! and sent one mint and one burn per ledger for all their swaps with no memo, so the alert
//! names the user's swaps made at the same time and their total ([`hidden_reason`]).
//!
//! A refund is an `icrc1_transfer` from the minting account with the memo `GLDT-RF` and the
//! swap index, and a `created_at_time` stored before the first call ([`begin_refund`]), which
//! also records that a call went out. A call with no answer, or a trap after it, is retried
//! with the same arguments, and the ledger answers `Duplicate` if it minted. The swap flow's
//! own refund goes the same way.
//!
//! The settlement never brings an NFT in. It gives an NFT back, refunds GLDT, which raises the
//! supply, or sends a swap's own mint or burn again, always for a swap whose NFT the supply
//! balancer already leaves out of the gold: a mint raises the supply, and a burn only takes the
//! GLDT out for that NFT. A settlement during a balancer run can only make it mint less.

use crate::bridge::inbound::MintResult;
use crate::model::swap_system::SwapSystem;
use bity_ic_canister_time::{HOUR_IN_MS, MINUTE_IN_MS};
use candid::{Nat, Principal};
use gldt_swap_common::bridge::{SettlementStatus, Severity, SupplyGap, SwapWaiting};
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{
    ResolveSwap, SnsResolution, SwapIndex, SwapInfo, SwapStatus, SwapType,
};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{Memo, TransferArg};
use icrc_ledger_types::icrc2::transfer_from::TransferFromArgs;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::discriminant;
use tracing::info;

/// The refund memo is these 7 bytes and the swap index, big endian: 15 bytes.
pub const REFUND_MEMO_PREFIX: &[u8; 7] = b"GLDT-RF";

/// The memo of a forward swap's mint, as [`REFUND_MEMO_PREFIX`].
pub const MINT_MEMO_PREFIX: &[u8; 7] = b"GLDT-MT";

/// The memo of a reverse swap's burn, as [`REFUND_MEMO_PREFIX`].
pub const BURN_MEMO_PREFIX: &[u8; 7] = b"GLDT-BN";

/// The settlement job stops retrying a swap after this many attempts in a row that did not
/// settle it, with a critical alert; `recover_stuck_swap` still retries it. Hourly, they stay
/// well inside the ledger's 24 hour deduplication window, so a refund retried with its first
/// timestamp is still deduplicated.
pub const MAX_JOB_ATTEMPTS: u32 = 12;

/// The settlement job runs this often.
pub const SETTLE_INTERVAL_MS: u64 = HOUR_IN_MS;

/// The job retries a swap once this long has passed since its last attempt. A little under
/// the interval, so a run that starts late does not skip a swap.
pub const JOB_RETRY_SPACING_NANOS: u64 = 50 * MINUTE_IN_MS * 1_000_000;

/// `recover_stuck_swap` runs on a swap once this long has passed since its last attempt.
pub const RECOVER_SPACING_NANOS: u64 = 10 * MINUTE_IN_MS * 1_000_000;

/// A run of the settlement job settles at most this many swaps, one after the other, which
/// keeps it well inside the job lease.
pub const MAX_SETTLEMENTS_PER_RUN: usize = 20;

/// An SNS proposal resolves at most this many swaps.
pub const MAX_RESOLUTIONS_PER_PROPOSAL: usize = 50;

/// `get_bridge_status` lists at most this many swaps of each kind, the oldest first.
pub const MAX_STATUS_SWAPS: usize = 50;

/// Where the settlement of one failed swap stands. Kept in [`SwapSystem::settlements`] while the
/// swap is not settled, and removed once it is.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Settlement {
    /// The `created_at_time` of the swap's refund, set before its first call and kept while a
    /// call with it may have minted, so a retry sends the same arguments.
    #[serde(default)]
    pub refund_created_at: Option<u64>,
    /// Whether a refund call with `refund_created_at` went out: set in the step that sends it,
    /// so a trap before the call leaves it unset. A timestamp alone, fixed before any call,
    /// means nothing was minted with it.
    #[serde(default)]
    pub refund_sent: bool,
    /// Attempts in a row that did not settle the swap.
    #[serde(default)]
    pub failures: u32,
    /// When the last attempt started, in nanoseconds.
    #[serde(default)]
    pub last_attempt_at: Option<u64>,
    /// Why the last attempt did not settle the swap.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Set when only an SNS resolution can settle the swap: why. Raised with a critical alert.
    #[serde(default)]
    pub manual_check: Option<String>,
    /// The `created_at_time` of the forward swap's mint, stored in the step that sends it: the
    /// same mint can be sent again ([`mint_call`]).
    #[serde(default)]
    pub mint_created_at: Option<u64>,
    /// The `created_at_time` of the reverse swap's burn, stored in the step that sends it: the
    /// same burn can be sent again ([`burn_call`]).
    #[serde(default)]
    pub burn_created_at: Option<u64>,
}

/// What an attempt to settle a failed swap does first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The swap is settled.
    Nothing,
    /// Only an SNS resolution settles it, for this reason, raised already.
    Manual(String),
    /// Only an SNS resolution settles it: a trap hid what a call did. The next attempt raises
    /// it, with [`hidden_reason`].
    Hidden(Hidden),
    /// Ask the NFT canister who owns the NFT, then [`decide`].
    CheckOwner,
    /// Send the swap's mint or burn again with its stored arguments.
    Resend(Resend),
}

/// The transfer a swap left with no answer that settles it, sent again by its settlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resend {
    /// Forward `NftTransferredFrom`: the GLDT mint. Minted, the swap is `Complete`.
    Mint,
    /// Reverse `Init`: the burn. Burned, the swap is `Burned` and its GLDT is refunded, as the
    /// NFT was not sent; refused, it is `BurnFailed`.
    Burn,
}

/// What a trap hid from a swap, so only a person can settle it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    /// Forward `NftTransferredFrom` with no stored mint timestamp: whether the GLDT was minted.
    /// The swap was made before mints had their own memo, or its call trapped before sending
    /// one.
    Mint,
    /// Reverse `Init` with no stored burn timestamp: whether the swap fee and the burn were
    /// taken. The swap was made before burns had their own memo, or its call trapped before
    /// sending one.
    FeeOrBurn,
    /// Reverse `NftTransferFailed` with no refund timestamp: whether the refund 2.1.2 sent was
    /// minted.
    LegacyRefund,
}

/// Who started an attempt. Only the job's attempts count towards [`MAX_JOB_ATTEMPTS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// The hourly settlement job.
    Job,
    /// `recover_stuck_swap`.
    Recover,
}

/// What an attempt does once it knows whether gldt_swap holds the NFT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Forward: give the NFT back to the user.
    ReturnNft,
    /// Reverse: refund the GLDT to the user.
    Refund,
    /// The swap is settled in this status, with nothing to send.
    Close(SwapStatus),
    /// Only an SNS resolution settles it, for this reason.
    Manual(String),
}

/// What the next attempt on `swap` does first.
pub fn plan(swap: &SwapInfo, settlement: Option<&Settlement>) -> Plan {
    use SwapStatus::*;
    use SwapType::*;

    if !swap.reserves_nft() {
        return Plan::Nothing;
    }
    if let Some(reason) = settlement.and_then(|s| s.manual_check.clone()) {
        return Plan::Manual(reason);
    }
    let refund_timestamp = settlement.and_then(|s| s.refund_created_at);
    let stored = |at: fn(&Settlement) -> Option<u64>| settlement.and_then(at).is_some();
    match (swap.swap_type, &swap.status) {
        (Forward, NftTransferredFrom) if stored(|s| s.mint_created_at) => {
            Plan::Resend(Resend::Mint)
        }
        (Forward, NftTransferredFrom) => Plan::Hidden(Hidden::Mint),
        (Reverse, Init) if stored(|s| s.burn_created_at) => Plan::Resend(Resend::Burn),
        (Reverse, Init) => Plan::Hidden(Hidden::FeeOrBurn),
        (Reverse, NftTransferFailed(_)) if refund_timestamp.is_none() => {
            Plan::Hidden(Hidden::LegacyRefund)
        }
        _ => Plan::CheckOwner,
    }
}

/// Why `swap` waits for a person, and what to look for. The call that made it sent one transfer
/// per ledger for all its swaps, with no memo: the text names the call's swaps in the same
/// status ([`SwapSystem::swaps_of_call`]) and the total to look for, and they are resolved
/// together.
pub fn hidden_reason(system: &SwapSystem, swap: &SwapInfo, hidden: Hidden) -> String {
    let (call, total) = system.swaps_of_call(swap);
    let user = swap.user_account;
    let ledger = swap.tokens_amount.ledger_id;
    let after = swap.created_at;
    let call_text = if call.len() > 1 {
        let indexes: Vec<String> = call.iter().map(|index| index.to_string()).collect();
        format!(
            "{total} GLDT e8s in all, for the swaps of {user} made at the same time in this \
             status ({}): a call sends one transfer per ledger for all its swaps, and calls made \
             in the same round share their time, so look for one or more transfers summing to \
             it, and resolve these swaps together",
            indexes.join(", ")
        )
    } else {
        format!("{total} GLDT e8s")
    };
    match hidden {
        Hidden::Mint => format!(
            "a GLDT mint may have been sent and a trap hid its outcome. Look in ledger {ledger} for a \
             mint to {user} after {after} ms of {call_text}. Then resolve by SNS: Complete if it \
             was minted, MintFailed if not"
        ),
        Hidden::FeeOrBurn => format!(
            "the swap fee or the burn may have been sent and a trap hid the outcome. Look in ledger \
             {ledger} for a burn from {user} after {after} ms of {call_text}, and ask the NFT \
             canister who holds the NFT. Then resolve by SNS: BurnFailed if nothing was burned; \
             if it was, Complete if {user} holds the NFT, ReimburseFailed if not"
        ),
        Hidden::LegacyRefund => format!(
            "2.1.2 sent the refund with no memo and no fixed timestamp, and a trap hid its \
             outcome. Look in ledger {ledger} for a mint to {user} after {after} ms of \
             {call_text}. Then resolve by SNS: Reimbursed if it was minted, ReimburseFailed if \
             not"
        ),
    }
}

/// What the attempt on `swap` does, given the NFT's `owner` and gldt_swap's id `here`, whoever
/// asked: the settlement, or a reverse swap call for its own swaps. Only for a swap whose next
/// step is the owner check.
///
/// - gldt_swap holds the NFT: give it back (forward) or refund the GLDT (reverse).
/// - The swap's user holds it, at the account the swap's NFT transfers go to: the swap is
///   settled, unless a refund call also went out.
/// - Anyone else holds it: a person finds out where it went. Every NFT transfer of gldt_swap
///   holds the NFT's guard and refuses an NFT in use, so this means state 2.1.2 left, or a
///   user who moved the NFT on before the check.
pub fn decide(
    swap: &SwapInfo,
    settlement: Option<&Settlement>,
    owner: &Account,
    here: Principal,
) -> Action {
    use SwapStatus::*;
    use SwapType::*;

    let user = swap.user_account;
    if is_default_account_of(owner, here) {
        return match swap.swap_type {
            Forward => Action::ReturnNft,
            Reverse => Action::Refund,
        };
    }
    let sent = settlement
        .filter(|s| s.refund_sent)
        .and_then(|s| s.refund_created_at)
        .map(|created_at_time| {
            format!(
                " A refund was also sent: look in the ledger for memo {} with created_at_time \
                 {created_at_time} first.",
                refund_memo_text(&swap.index)
            )
        });
    if !is_default_account_of(owner, user.owner) {
        let resolve = match swap.swap_type {
            Forward => "Reimbursed if it went back to the user, who moved it on; if it never did, \
                        the user is owed the NFT or its GLDT"
                .to_string(),
            Reverse => "Complete if it reached the user, who moved it on; ReimburseFailed to \
                        refund the GLDT if it did not"
                .to_string(),
        };
        return Action::Manual(format!(
            "gldt_swap no longer holds the NFT and its owner is {owner}, not the swap's user \
             {user}. Look at the NFT's transfers since the swap, then resolve by SNS: \
             {resolve}.{}",
            sent.unwrap_or_default()
        ));
    }
    match (swap.swap_type, sent) {
        (Forward, _) => match swap.status {
            Init => Action::Close(NftTransferFromFailed(
                "settled: the NFT never came in to gldt_swap".to_string(),
            )),
            _ => Action::Close(Reimbursed),
        },
        (Reverse, None) => Action::Close(Complete),
        (Reverse, Some(sent)) => Action::Manual(format!(
            "the NFT is with the swap's user {user} and a refund may also have been minted.\
             {sent} Then resolve by SNS: Complete if there is none, Reimbursed if there is one \
             and the user should keep both"
        )),
    }
}

/// Whether `owner` is the default account of `principal`.
pub fn is_default_account_of(owner: &Account, principal: Principal) -> bool {
    owner.owner == principal && owner.subaccount.is_none_or(|sub| sub == [0; 32])
}

/// `prefix` and `index`, big endian. `None` when the index is above `u64`.
fn swap_memo(prefix: &[u8; 7], index: &SwapIndex) -> Option<Memo> {
    let index = u64::try_from(&index.0).ok()?;
    let mut memo = prefix.to_vec();
    memo.extend_from_slice(&index.to_be_bytes());
    Some(Memo::from(memo))
}

/// The memo `prefix` and `index` make, in hex, as the alerts name it.
fn swap_memo_text(prefix: &[u8; 7], index: &SwapIndex) -> String {
    match swap_memo(prefix, index) {
        Some(memo) => alloy_primitives::hex::encode(memo.0.as_slice()),
        None => format!("{} {index}", String::from_utf8_lossy(prefix)),
    }
}

/// `b"GLDT-RF"` and `index`, big endian. `None` when the index is above `u64`.
pub fn refund_memo(index: &SwapIndex) -> Option<Memo> {
    swap_memo(REFUND_MEMO_PREFIX, index)
}

/// The refund memo of `index` in hex, as the alerts name it.
pub fn refund_memo_text(index: &SwapIndex) -> String {
    swap_memo_text(REFUND_MEMO_PREFIX, index)
}

/// The mint of the forward swap `index` on its ledger, from the minting account, with the
/// memo `GLDT-MT` and the swap index and a `created_at_time` stored before the first call:
/// `None` stores `now`. A swap in `NftTransferredFrom` only. Every call for the swap sends the
/// same arguments, so the ledger mints at most once and answers `Duplicate` after.
pub fn mint_call(
    system: &mut SwapSystem,
    index: &SwapIndex,
    now: u64,
) -> Result<(Principal, TransferArg), String> {
    let swap = system
        .swap_mut_anywhere(index)
        .ok_or_else(|| format!("no swap {index}"))?
        .clone();
    if (swap.swap_type, &swap.status) != (SwapType::Forward, &SwapStatus::NftTransferredFrom) {
        return Err(format!(
            "swap {index} is not a forward swap waiting for its mint: {:?} {:?}",
            swap.swap_type, swap.status
        ));
    }
    let memo = swap_memo(MINT_MEMO_PREFIX, index)
        .ok_or_else(|| format!("swap index {index} is above u64"))?;
    let settlement = system.settlements.entry(index.clone()).or_default();
    let created_at_time = *settlement.mint_created_at.get_or_insert(now);
    let args = TransferArg {
        from_subaccount: None,
        to: swap.user_account,
        fee: None,
        created_at_time: Some(created_at_time),
        memo: Some(memo),
        amount: Nat::from(swap.tokens_amount.division),
    };
    Ok((swap.tokens_amount.ledger_id, args))
}

/// The burn of the reverse swap `index` on its ledger: its GLDT from its user to the minting
/// account, gldt_swap's own account `here`, with the memo `GLDT-BN` and the swap index and a
/// `created_at_time` stored before the first call, as [`mint_call`]. A swap in `Init` only.
pub fn burn_call(
    system: &mut SwapSystem,
    index: &SwapIndex,
    now: u64,
    here: Principal,
) -> Result<(Principal, TransferFromArgs), String> {
    let swap = system
        .swap_mut_anywhere(index)
        .ok_or_else(|| format!("no swap {index}"))?
        .clone();
    if (swap.swap_type, &swap.status) != (SwapType::Reverse, &SwapStatus::Init) {
        return Err(format!(
            "swap {index} is not a reverse swap waiting for its burn: {:?} {:?}",
            swap.swap_type, swap.status
        ));
    }
    let memo = swap_memo(BURN_MEMO_PREFIX, index)
        .ok_or_else(|| format!("swap index {index} is above u64"))?;
    let settlement = system.settlements.entry(index.clone()).or_default();
    let created_at_time = *settlement.burn_created_at.get_or_insert(now);
    let args = TransferFromArgs {
        spender_subaccount: None,
        from: swap.user_account,
        to: Account {
            owner: here,
            subaccount: None,
        },
        fee: None,
        created_at_time: Some(created_at_time),
        memo: Some(memo),
        amount: Nat::from(swap.tokens_amount.division),
    };
    Ok((swap.tokens_amount.ledger_id, args))
}

/// Why a swap whose mint or burn was sent again waits for a person: the ledger's
/// deduplication window passed with its outcome still not known.
pub fn resend_too_old_reason(system: &SwapSystem, swap: &SwapInfo, resend: Resend) -> String {
    let index = &swap.index;
    let ledger = swap.tokens_amount.ledger_id;
    let user = swap.user_account;
    let amount = swap.tokens_amount.division;
    let settlement = system.settlements.get(index);
    match resend {
        Resend::Mint => format!(
            "the ledger's deduplication window passed before the outcome of the mint of {amount} \
             GLDT e8s to {user} was known. Look in ledger {ledger} for memo {} with \
             created_at_time {:?}, then resolve by SNS: Complete if it was minted, MintFailed if \
             not",
            swap_memo_text(MINT_MEMO_PREFIX, index),
            settlement.and_then(|s| s.mint_created_at)
        ),
        Resend::Burn => format!(
            "the ledger's deduplication window passed before the outcome of the burn of {amount} \
             GLDT e8s from {user} was known; the NFT was not sent. Look in ledger {ledger} for \
             memo {} with created_at_time {:?}, then resolve by SNS: ReimburseFailed if it was \
             burned, BurnFailed if not",
            swap_memo_text(BURN_MEMO_PREFIX, index),
            settlement.and_then(|s| s.burn_created_at)
        ),
    }
}

/// The refund of `swap`: the GLDT it recorded, minted to its user from the minting account
/// (`from_subaccount: None`), built only from the swap and its fixed `created_at_time`.
pub fn refund_args(swap: &SwapInfo, created_at_time: u64) -> Option<TransferArg> {
    Some(TransferArg {
        from_subaccount: None,
        to: swap.user_account,
        fee: None,
        created_at_time: Some(created_at_time),
        memo: Some(refund_memo(&swap.index)?),
        amount: Nat::from(swap.tokens_amount.division),
    })
}

/// Fixes the `created_at_time` of the refund the reverse swap `index` waits for, if it has none,
/// in the same step that sets the swap `NftTransferFailed`. A trap before the refund call then
/// leaves a swap the settlement refunds with that timestamp, deduplicated if a call went out,
/// instead of one with no timestamp, which reads as a refund 2.1.2 sent.
pub fn fix_refund_timestamp(system: &mut SwapSystem, index: &SwapIndex, now: u64) {
    system
        .settlements
        .entry(index.clone())
        .or_default()
        .refund_created_at
        .get_or_insert(now);
}

/// The synchronous step before a refund call of the reverse swap `index`, active or failed,
/// in `NftTransferFailed` or `ReimburseFailed`. The first attempt fixes `created_at_time`, if
/// an earlier step did not, and records that a call goes out, before the call, so a trap
/// after it leaves a retry with the same arguments. Returns the ledger, the arguments, and
/// whether an earlier call with them may have minted.
pub fn begin_refund(
    system: &mut SwapSystem,
    index: &SwapIndex,
    now: u64,
) -> Result<(Principal, TransferArg, bool), String> {
    let swap = system
        .swap_mut_anywhere(index)
        .ok_or_else(|| format!("no swap {index}"))?
        .clone();
    if swap.swap_type != SwapType::Reverse
        || !matches!(
            swap.status,
            SwapStatus::NftTransferFailed(_) | SwapStatus::ReimburseFailed(_)
        )
    {
        return Err(format!(
            "swap {index} is not a reverse swap waiting for its refund: {:?} {:?}",
            swap.swap_type, swap.status
        ));
    }
    let settlement = system.settlements.entry(index.clone()).or_default();
    // a timestamp fixed in an earlier step went out with no call yet: this one is the first
    let retry = settlement.refund_sent;
    settlement.refund_sent = true;
    let created_at_time = *settlement.refund_created_at.get_or_insert(now);
    let args = refund_args(&swap, created_at_time)
        .ok_or_else(|| format!("swap index {index} is above u64"))?;
    Ok((swap.tokens_amount.ledger_id, args, retry))
}

/// Applies the ledger's answer to the refund of the reverse swap `index`, active or failed.
/// Returns an alert to raise: only when a person must act.
///
/// - `Ok` or `Duplicate`: `Reimbursed`, and the settlement entry goes.
/// - `NoAnswer`: `ReimburseFailed`, retried with the same arguments.
/// - `Refused`, on a first call: `ReimburseFailed`; nothing was minted, so the timestamp goes
///   and the next attempt takes a new one.
/// - `TooOld`: `ReimburseFailed`, and only an SNS resolution settles it.
pub fn apply_refund_result(
    system: &mut SwapSystem,
    index: &SwapIndex,
    result: MintResult,
) -> Option<(Severity, String)> {
    let swap = system.swap_mut_anywhere(index)?;
    let user = swap.user_account;
    let amount = swap.tokens_amount.division;
    let (status, alert) = match &result {
        MintResult::Ok(block) | MintResult::Duplicate(block) => {
            info!(%index, amount, %user, %block, "refunded");
            (SwapStatus::Reimbursed, None)
        }
        MintResult::NoAnswer => (
            SwapStatus::ReimburseFailed(
                "the refund got no answer that settles it; it is retried with the same arguments"
                    .to_string(),
            ),
            None,
        ),
        MintResult::Refused(e) => (
            SwapStatus::ReimburseFailed(format!("the ledger refused the refund: {e}")),
            None,
        ),
        MintResult::TooOld => (
            SwapStatus::ReimburseFailed(
                "the ledger's deduplication window passed before the refund's outcome was known"
                    .to_string(),
            ),
            None,
        ),
    };
    if let Err(e) = swap.settle_status(status) {
        return Some((
            Severity::Critical,
            format!("swap {index}: refund answer {result:?} not applied: {e}"),
        ));
    }
    match result {
        MintResult::Ok(_) | MintResult::Duplicate(_) => {
            system.settlements.remove(index);
            alert
        }
        MintResult::NoAnswer => alert,
        MintResult::Refused(_) => {
            if let Some(settlement) = system.settlements.get_mut(index) {
                settlement.refund_created_at = None;
                settlement.refund_sent = false;
            }
            alert
        }
        MintResult::TooOld => {
            let created_at_time = system
                .settlements
                .get(index)
                .and_then(|s| s.refund_created_at);
            let reason = format!(
                "the ledger's deduplication window passed before the outcome of the refund of \
                 {amount} GLDT e8s to {user} was known; look in the ledger for memo {} with \
                 created_at_time {created_at_time:?}, then resolve by SNS: Reimbursed if it was \
                 minted, ReimburseFailed if not",
                refund_memo_text(index)
            );
            system
                .settlements
                .entry(index.clone())
                .or_default()
                .manual_check = Some(reason.clone());
            Some((
                Severity::Critical,
                format!("swap {index} needs a manual check: {reason}"),
            ))
        }
    }
}

/// The upgrade from 2.1.2, once. Reverse swaps it left `Burned` go back to `Init`
/// ([`SwapSystem::migrate_legacy_statuses`]). Then every swap, active or failed, that reserves
/// its NFT waits for a person: 2.1.2 reserved no NFT of a failed swap, so another swap may have
/// taken it, and who holds it now no longer tells whether the swap's user got it. Returns the
/// swaps that wait, by index; the caller raises one alert for all of them.
pub fn migrate_legacy_swaps(system: &mut SwapSystem) -> Vec<SwapIndex> {
    if system.legacy_statuses_migrated {
        return Vec::new();
    }
    system.migrate_legacy_statuses();
    let mut reserving: Vec<SwapInfo> = system
        .swaps
        .values()
        .chain(system.failed_swaps.values())
        .filter(|swap| swap.reserves_nft())
        .cloned()
        .collect();
    reserving.sort_by(|a, b| a.index.cmp(&b.index));
    for swap in &reserving {
        let what = match plan(swap, system.settlements.get(&swap.index)) {
            Plan::Hidden(hidden) => hidden_reason(system, swap, hidden),
            _ => format!(
                "it is {:?}. Look at the NFT's transfers since the swap was made at {} ms and \
                 at the ledger, then resolve by SNS",
                swap.status, swap.created_at
            ),
        };
        let reason = format!(
            "made before the upgrade from 2.1.2, which reserved no NFT of a failed swap, so \
             another swap may have taken this one's NFT and who holds it no longer shows \
             whether {} got it; {what}",
            swap.user_account
        );
        require_manual_check(system, &swap.index, reason);
    }
    reserving.into_iter().map(|swap| swap.index).collect()
}

/// Records that `index` needs an SNS resolution, once. Returns the alert to raise the first
/// time.
pub fn require_manual_check(
    system: &mut SwapSystem,
    index: &SwapIndex,
    reason: String,
) -> Option<(Severity, String)> {
    let settlement = system.settlements.entry(index.clone()).or_default();
    if settlement.manual_check.is_some() {
        return None;
    }
    settlement.manual_check = Some(reason.clone());
    Some((
        Severity::Critical,
        format!("swap {index} needs a manual check: {reason}"),
    ))
}

/// Records an attempt on `index` that did not settle it. Returns the alert to raise when the
/// job stops retrying it. Only the job's own attempts count towards [`MAX_JOB_ATTEMPTS`], so
/// `recover_stuck_swap` calls during an outage do not use up the job's hourly retries.
pub fn record_failure(
    system: &mut SwapSystem,
    index: &SwapIndex,
    error: String,
    attempt: Attempt,
) -> Option<(Severity, String)> {
    let settlement = system.settlements.entry(index.clone()).or_default();
    settlement.last_error = Some(error.clone());
    if attempt != Attempt::Job {
        return None;
    }
    settlement.failures = settlement.failures.saturating_add(1);
    (settlement.failures == MAX_JOB_ATTEMPTS).then(|| {
        (
            Severity::Critical,
            format!(
                "swap {index}: the settlement job stops after {MAX_JOB_ATTEMPTS} attempts that did \
                 not settle it; last error: {error}. recover_stuck_swap retries it"
            ),
        )
    })
}

/// Whether the settlement job tries `index` in a run at `now`.
pub fn job_due(swap: &SwapInfo, settlement: Option<&Settlement>, now: u64) -> bool {
    match plan(swap, settlement) {
        // raised already: only an SNS resolution moves it
        Plan::Nothing | Plan::Manual(_) => false,
        // raised once, by the attempt that finds it
        Plan::Hidden(_) => true,
        Plan::CheckOwner | Plan::Resend(_) => settlement.is_none_or(|s| {
            s.failures < MAX_JOB_ATTEMPTS
                && s.last_attempt_at
                    .is_none_or(|at| now >= at.saturating_add(JOB_RETRY_SPACING_NANOS))
        }),
    }
}

/// The settlement as `get_bridge_status` reports it: the failed swaps not settled, those that
/// wait for a person, raised or not yet, with why, those the job stopped retrying, and the
/// supply balancer's known `gaps`.
pub fn settlement_status(system: &SwapSystem, gaps: &BTreeMap<Principal, Nat>) -> SettlementStatus {
    let mut unsettled: Vec<&SwapInfo> = system
        .failed_swaps
        .values()
        .filter(|swap| swap.reserves_nft())
        .collect();
    unsettled.sort_by(|a, b| a.index.cmp(&b.index));
    let mut waiting = Vec::new();
    let mut stopped = Vec::new();
    for swap in &unsettled {
        let settlement = system.settlements.get(&swap.index);
        match plan(swap, settlement) {
            Plan::Manual(reason) => waiting.push(SwapWaiting {
                index: swap.index.clone(),
                reason,
            }),
            Plan::Hidden(hidden) => waiting.push(SwapWaiting {
                index: swap.index.clone(),
                reason: hidden_reason(system, swap, hidden),
            }),
            Plan::CheckOwner | Plan::Resend(_)
                if settlement.is_some_and(|s| s.failures >= MAX_JOB_ATTEMPTS) =>
            {
                stopped.push(swap.index.clone())
            }
            Plan::CheckOwner | Plan::Resend(_) | Plan::Nothing => {}
        }
    }
    let waiting_for_sns_total = waiting.len() as u64;
    waiting.truncate(MAX_STATUS_SWAPS);
    stopped.truncate(MAX_STATUS_SWAPS);
    SettlementStatus {
        unsettled: unsettled.len() as u64,
        waiting_for_sns: waiting,
        waiting_for_sns_total,
        job_stopped: stopped,
        supply_gaps: gaps
            .iter()
            .map(|(ledger, gap)| SupplyGap {
                ledger: *ledger,
                gap: gap.clone(),
            })
            .collect(),
    }
}

/// Checks the SNS resolutions `resolutions` against the failed swaps and returns the text
/// voters read. Each must name a failed swap, once; the swap must be in a status of the same
/// kind as the one the proposal names, with no settlement attempt running on it (`guarded`
/// holds its NFT), and the move must be one [`SwapInfo::sns_resolution`] allows. A new refund
/// of a swap whose refund has a timestamp is allowed only once the swap waits for a person:
/// until then the job may still retry with that timestamp, and a call that minted unseen
/// would be paid again under a new one. Changes nothing.
pub fn check_resolutions(
    system: &SwapSystem,
    guarded: &BTreeSet<Nft>,
    resolutions: &[ResolveSwap],
) -> Result<String, String> {
    if resolutions.is_empty() {
        return Err("ResolveSwaps has no resolution".to_string());
    }
    if resolutions.len() > MAX_RESOLUTIONS_PER_PROPOSAL {
        return Err(format!(
            "ResolveSwaps has {} resolutions, more than {MAX_RESOLUTIONS_PER_PROPOSAL}",
            resolutions.len()
        ));
    }
    let mut seen = BTreeSet::new();
    let mut texts = Vec::with_capacity(resolutions.len());
    for resolve in resolutions {
        let index = &resolve.index;
        if !seen.insert(index.clone()) {
            return Err(format!("swap {index} is resolved twice"));
        }
        let swap = system
            .failed_swaps
            .get(index)
            .ok_or_else(|| format!("swap {index}: no failed swap has this index"))?;
        if discriminant(&swap.status) != discriminant(&resolve.status) {
            return Err(format!(
                "swap {index}: its status is {:?}, not {:?}",
                swap.status, resolve.status
            ));
        }
        if guarded.contains(&swap.nft) {
            return Err(format!(
                "swap {index}: a settlement attempt is running on it; try again in a few minutes"
            ));
        }
        let resolution = swap
            .sns_resolution(&resolve.to)
            .map_err(|e| format!("swap {index}: {e}"))?;
        let settlement = system.settlements.get(index);
        let refunds_again = swap.swap_type == SwapType::Reverse
            && matches!(
                swap.status,
                SwapStatus::NftTransferFailed(_) | SwapStatus::ReimburseFailed(_)
            )
            && matches!(resolve.to, SwapStatus::ReimburseFailed(_));
        if refunds_again {
            if let Some(settlement) = settlement {
                if let (Some(created_at_time), None) =
                    (settlement.refund_created_at, &settlement.manual_check)
                {
                    return Err(format!(
                        "swap {index}: the settlement job still retries its refund with memo {} \
                         and created_at_time {created_at_time}; a new refund is allowed once \
                         the swap waits for a person",
                        refund_memo_text(index)
                    ));
                }
            }
        }
        texts.push(resolution_text(
            swap,
            system.settlements.get(index),
            &resolve.to,
            resolution,
        ));
    }
    Ok(texts.join("\n\n"))
}

fn resolution_text(
    swap: &SwapInfo,
    settlement: Option<&Settlement>,
    to: &SwapStatus,
    resolution: SnsResolution,
) -> String {
    let then = if resolution.settles_again {
        "The settlement job then undoes the swap."
    } else {
        "The swap is then settled; nothing more is sent."
    };
    let waiting = settlement
        .and_then(|s| s.manual_check.as_deref())
        .map(|reason| format!("\nWhy it waits for a person: {reason}"))
        .unwrap_or_default();
    let refund = settlement
        .and_then(|s| s.refund_created_at.map(|t| (t, s.refund_sent)))
        .map(|(created_at_time, sent)| {
            format!(
                "\nIts refund {} memo {} and created_at_time {created_at_time}.",
                if sent {
                    "was sent with"
                } else {
                    "has, unsent,"
                },
                refund_memo_text(&swap.index)
            )
        })
        .unwrap_or_default();
    format!(
        "Resolve failed swap {}: a {:?} swap of NFT {} of {}, worth {} GLDT e8s, for {}.\n\
         From {:?} to {:?}: {}. {then}{waiting}{refund}",
        swap.index,
        swap.swap_type,
        swap.nft.id,
        swap.nft.canister_id,
        swap.tokens_amount.division,
        swap.user_account,
        swap.status,
        to,
        resolution.fact,
    )
}

/// Applies the SNS resolutions `resolutions`, after [`check_resolutions`] passes on the state
/// as it is: each swap moves to its new status, and its settlement entry goes, so a swap handed
/// back to the settlement starts afresh, with a new refund timestamp. Returns one line per
/// swap, and the swaps now `Complete`, which leave the failed swaps ([`take_completed`]) and
/// go to the swap log. On `Err` nothing was changed.
pub fn apply_resolutions(
    system: &mut SwapSystem,
    guarded: &BTreeSet<Nft>,
    resolutions: &[ResolveSwap],
) -> Result<(Vec<String>, Vec<SwapInfo>), String> {
    check_resolutions(system, guarded, resolutions)?;
    let mut lines = Vec::with_capacity(resolutions.len());
    let mut completed = Vec::new();
    for resolve in resolutions {
        let swap = system
            .failed_swaps
            .get_mut(&resolve.index)
            .ok_or_else(|| format!("swap {}: no failed swap has this index", resolve.index))?;
        let from = swap.status.clone();
        swap.settle_status(resolve.to.clone())?;
        system.settlements.remove(&resolve.index);
        completed.extend(take_completed(system, &resolve.index));
        lines.push(format!(
            "swap {} from {from:?} to {:?}",
            resolve.index, resolve.to
        ));
    }
    Ok((lines, completed))
}

/// Takes the failed swap `index` out of the failed swaps when it is settled `Complete`, as a
/// swap call drops a swap that completes, and returns it for the swap log. Its settlement
/// entry goes too.
pub fn take_completed(system: &mut SwapSystem, index: &SwapIndex) -> Option<SwapInfo> {
    if system.failed_swaps.get(index)?.status != SwapStatus::Complete {
        return None;
    }
    system.settlements.remove(index);
    system.failed_swaps.remove(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gldt_swap_common::swap_canister_config::GeneralFractionalizationConfig;
    use icrc_ledger_types::icrc1::transfer::TransferError;

    const NOW: u64 = 1_800_000_000_000_000_000;

    fn user() -> Principal {
        Principal::from_slice(&[3; 29])
    }

    fn ledger() -> Principal {
        Principal::from_slice(&[2; 10])
    }

    fn swap(index: u64, swap_type: SwapType, status: SwapStatus) -> SwapInfo {
        SwapInfo {
            index: Nat::from(index),
            status,
            created_at: 1_000,
            swap_type,
            user_account: user().into(),
            nft: Nft {
                id: Nat::from(index),
                canister_id: Principal::from_slice(&[1; 10]),
            },
            tokens_amount: GeneralFractionalizationConfig {
                division: 10_000_000_000,
                swap_fee: Nat::from(90_000_000u64),
                ledger_id: ledger(),
            },
        }
    }

    fn failed(system: &mut SwapSystem, swap: SwapInfo) -> SwapIndex {
        let index = swap.index.clone();
        system.failed_swaps.insert(index.clone(), swap);
        index
    }

    fn e() -> String {
        "e".to_string()
    }

    #[test]
    fn the_refund_memo_is_the_prefix_and_the_index_big_endian() {
        let memo = refund_memo(&Nat::from(0x0102u64)).unwrap();
        assert_eq!(memo.0.as_slice(), b"GLDT-RF\0\0\0\0\0\0\x01\x02");
        assert_eq!(memo.0.len(), 15);
        assert_eq!(
            refund_memo_text(&Nat::from(1u8)),
            "474c44542d52460000000000000001"
        );
        let too_big = Nat::from(u128::from(u64::MAX) + 1);
        assert!(refund_memo(&too_big).is_none());
    }

    #[test]
    fn the_refund_mints_the_recorded_value_to_the_user_with_its_fixed_timestamp() {
        let swap = swap(7, SwapType::Reverse, SwapStatus::ReimburseFailed(e()));
        let args = refund_args(&swap, 42).unwrap();
        assert_eq!(args.from_subaccount, None);
        assert_eq!(args.to, Account::from(user()));
        assert_eq!(args.fee, None);
        assert_eq!(args.created_at_time, Some(42));
        assert_eq!(args.amount, Nat::from(10_000_000_000u64));
        assert_eq!(args.memo, refund_memo(&Nat::from(7u8)));
    }

    #[test]
    fn a_settled_swap_needs_nothing() {
        use SwapStatus::*;
        for (swap_type, status) in [
            (SwapType::Forward, Complete),
            (SwapType::Forward, Reimbursed),
            (SwapType::Forward, NftTransferFromFailed(e())),
            (SwapType::Reverse, BurnFailed(e())),
            (SwapType::Reverse, Complete),
            (SwapType::Reverse, Reimbursed),
        ] {
            let swap = swap(1, swap_type, status.clone());
            assert_eq!(plan(&swap, None), Plan::Nothing, "{swap_type:?} {status:?}");
            assert!(!job_due(&swap, None, NOW));
        }
    }

    #[test]
    fn a_swap_whose_outcome_a_trap_hid_needs_a_person() {
        use SwapStatus::*;
        for (swap, hidden) in [
            (swap(1, SwapType::Forward, NftTransferredFrom), Hidden::Mint),
            (swap(2, SwapType::Reverse, Init), Hidden::FeeOrBurn),
            (
                swap(3, SwapType::Reverse, NftTransferFailed(e())),
                Hidden::LegacyRefund,
            ),
        ] {
            assert_eq!(
                plan(&swap, None),
                Plan::Hidden(hidden),
                "{:?} {:?}",
                swap.swap_type,
                swap.status
            );
            // the job raises it once
            assert!(job_due(&swap, None, NOW));
            let flagged = Settlement {
                manual_check: Some(e()),
                ..Settlement::default()
            };
            assert!(!job_due(&swap, Some(&flagged), NOW));
        }
        // a refund sent with a fixed timestamp is retried, not handed to a person
        let with_timestamp = Settlement {
            refund_created_at: Some(5),
            ..Settlement::default()
        };
        let swap = swap(3, SwapType::Reverse, NftTransferFailed(e()));
        assert_eq!(plan(&swap, Some(&with_timestamp)), Plan::CheckOwner);
    }

    /// A swap call stores the mint or burn timestamp in the step that sends it: a swap left
    /// with one is sent the same transfer again, not handed to a person (audit finding A2).
    #[test]
    fn a_swap_with_a_stored_mint_or_burn_sends_it_again() {
        use SwapStatus::*;
        let mint_sent = Settlement {
            mint_created_at: Some(5),
            ..Settlement::default()
        };
        let burn_sent = Settlement {
            burn_created_at: Some(5),
            ..Settlement::default()
        };
        let forward = swap(1, SwapType::Forward, NftTransferredFrom);
        let reverse = swap(2, SwapType::Reverse, Init);
        assert_eq!(plan(&forward, Some(&mint_sent)), Plan::Resend(Resend::Mint));
        assert_eq!(plan(&reverse, Some(&burn_sent)), Plan::Resend(Resend::Burn));
        // the other one's timestamp says nothing
        assert_eq!(plan(&forward, Some(&burn_sent)), Plan::Hidden(Hidden::Mint));
        assert_eq!(
            plan(&reverse, Some(&mint_sent)),
            Plan::Hidden(Hidden::FeeOrBurn)
        );
        // retried like an owner check, and a manual check stops it
        assert!(job_due(&forward, Some(&mint_sent), NOW));
        let recent = Settlement {
            last_attempt_at: Some(NOW),
            ..mint_sent.clone()
        };
        assert!(!job_due(&forward, Some(&recent), NOW + 1));
        let flagged = Settlement {
            manual_check: Some(e()),
            ..mint_sent
        };
        assert_eq!(plan(&forward, Some(&flagged)), Plan::Manual(e()));
        // a swap that moved on needs nothing of it
        let minted = swap(1, SwapType::Forward, Complete);
        assert_eq!(plan(&minted, Some(&flagged)), Plan::Nothing);
    }

    #[test]
    fn a_mint_keeps_its_first_timestamp_and_its_memo() {
        let mut system = SwapSystem::default();
        let mut forward = swap(0x0102, SwapType::Forward, SwapStatus::NftTransferredFrom);
        forward.user_account = Account {
            owner: user(),
            subaccount: Some([7; 32]),
        };
        let index = failed(&mut system, forward.clone());
        let (to_ledger, args) = mint_call(&mut system, &index, 42).unwrap();
        assert_eq!(to_ledger, ledger());
        assert_eq!(args.from_subaccount, None);
        assert_eq!(args.to, forward.user_account);
        assert_eq!(args.fee, None);
        assert_eq!(args.created_at_time, Some(42));
        assert_eq!(args.amount, Nat::from(10_000_000_000u64));
        assert_eq!(
            args.memo.as_ref().unwrap().0.as_slice(),
            b"GLDT-MT\0\0\0\0\0\0\x01\x02"
        );
        assert_eq!(system.settlements[&index].mint_created_at, Some(42));
        // sent again later: the same arguments, so the ledger mints once
        assert_eq!(mint_call(&mut system, &index, 99).unwrap().1, args);

        // only a forward swap waiting for its mint
        for other in [
            swap(1, SwapType::Forward, SwapStatus::Init),
            swap(2, SwapType::Forward, SwapStatus::MintFailed(e())),
            swap(3, SwapType::Reverse, SwapStatus::Init),
        ] {
            let index = failed(&mut system, other);
            assert!(mint_call(&mut system, &index, 42).is_err());
            assert!(!system.settlements.contains_key(&index));
        }
        let too_big = Nat::from(u128::from(u64::MAX) + 1);
        let mut big = swap(9, SwapType::Forward, SwapStatus::NftTransferredFrom);
        big.index = too_big.clone();
        system.failed_swaps.insert(too_big.clone(), big);
        assert!(mint_call(&mut system, &too_big, 42).is_err());
        assert!(!system.settlements.contains_key(&too_big));
    }

    #[test]
    fn a_burn_keeps_its_first_timestamp_and_its_memo() {
        let mut system = SwapSystem::default();
        let here = Principal::from_slice(&[9; 29]);
        let index = failed(&mut system, swap(5, SwapType::Reverse, SwapStatus::Init));
        let (to_ledger, args) = burn_call(&mut system, &index, 42, here).unwrap();
        assert_eq!(to_ledger, ledger());
        assert_eq!(args.spender_subaccount, None);
        assert_eq!(args.from, Account::from(user()));
        // the minting account: a burn
        assert_eq!(
            args.to,
            Account {
                owner: here,
                subaccount: None
            }
        );
        assert_eq!(args.fee, None);
        assert_eq!(args.created_at_time, Some(42));
        assert_eq!(args.amount, Nat::from(10_000_000_000u64));
        assert_eq!(
            args.memo.as_ref().unwrap().0.as_slice(),
            b"GLDT-BN\0\0\0\0\0\0\0\x05"
        );
        assert_eq!(system.settlements[&index].burn_created_at, Some(42));
        assert_eq!(burn_call(&mut system, &index, 99, here).unwrap().1, args);

        for other in [
            swap(1, SwapType::Reverse, SwapStatus::Burned),
            swap(2, SwapType::Forward, SwapStatus::NftTransferredFrom),
        ] {
            let index = failed(&mut system, other);
            assert!(burn_call(&mut system, &index, 42, here).is_err());
            assert!(!system.settlements.contains_key(&index));
        }
    }

    /// `Settlement` as it was before the mint and burn timestamps.
    #[derive(Serialize)]
    struct SettlementBefore {
        refund_created_at: Option<u64>,
        refund_sent: bool,
        failures: u32,
        last_attempt_at: Option<u64>,
        last_error: Option<String>,
        manual_check: Option<String>,
    }

    #[test]
    fn a_settlement_without_mint_or_burn_timestamps_deserializes() {
        let old = SettlementBefore {
            refund_created_at: Some(7),
            refund_sent: true,
            failures: 2,
            last_attempt_at: Some(5),
            last_error: Some(e()),
            manual_check: None,
        };
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&old, &mut buf).unwrap();
        let back: Settlement = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();
        assert_eq!(
            back,
            Settlement {
                refund_created_at: Some(7),
                refund_sent: true,
                failures: 2,
                last_attempt_at: Some(5),
                last_error: Some(e()),
                manual_check: None,
                mint_created_at: None,
                burn_created_at: None,
            }
        );
    }

    /// The call's mint was one transfer for all its swaps: the person looks for the total, and
    /// resolves them together.
    #[test]
    fn a_hidden_outcome_names_the_calls_swaps_and_their_total() {
        let mut system = SwapSystem::default();
        for index in [1, 2] {
            failed(
                &mut system,
                swap(index, SwapType::Forward, SwapStatus::NftTransferredFrom),
            );
        }
        // the same call's swap whose NFT never came in took no part in the mint
        failed(
            &mut system,
            swap(3, SwapType::Forward, SwapStatus::NftTransferFromFailed(e())),
        );
        let one = system.failed_swaps[&Nat::from(1u8)].clone();
        let reason = hidden_reason(&system, &one, Hidden::Mint);
        assert!(
            reason.contains(&format!("{}", 2 * 10_000_000_000u64)),
            "{reason}"
        );
        assert!(reason.contains("(1, 2)"), "{reason}");
        assert!(reason.contains("resolve these swaps together"), "{reason}");
        assert!(
            reason.contains("one or more transfers summing to it"),
            "{reason}"
        );
        assert!(reason.contains("Complete if it was minted, MintFailed if not"));

        // alone, it names its own value
        let mut system = SwapSystem::default();
        let index = failed(&mut system, swap(4, SwapType::Reverse, SwapStatus::Init));
        let alone = system.failed_swaps[&index].clone();
        let reason = hidden_reason(&system, &alone, Hidden::FeeOrBurn);
        assert!(reason.contains("of 10000000000 GLDT e8s"), "{reason}");
        assert!(!reason.contains("together"));
    }

    #[test]
    fn the_status_lists_what_waits_for_a_person_and_what_the_job_gave_up() {
        let mut system = SwapSystem::default();
        failed(
            &mut system,
            swap(1, SwapType::Forward, SwapStatus::NftTransferredFrom),
        );
        let stuck = failed(
            &mut system,
            swap(2, SwapType::Forward, SwapStatus::MintFailed(e())),
        );
        failed(
            &mut system,
            swap(3, SwapType::Reverse, SwapStatus::BurnFailed(e())),
        );
        let flagged = failed(
            &mut system,
            swap(4, SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        );
        require_manual_check(&mut system, &flagged, "window passed".to_string());
        system
            .settlements
            .entry(stuck.clone())
            .or_default()
            .failures = MAX_JOB_ATTEMPTS;
        let gaps = BTreeMap::from([(ledger(), Nat::from(5u8))]);

        let status = settlement_status(&system, &gaps);
        assert_eq!(status.unsettled, 3, "BurnFailed is settled");
        let waiting: Vec<(SwapIndex, bool)> = status
            .waiting_for_sns
            .iter()
            .map(|w| (w.index.clone(), w.reason.contains("Look in ledger")))
            .collect();
        assert_eq!(
            waiting,
            vec![(Nat::from(1u8), true), (Nat::from(4u8), false)]
        );
        assert_eq!(status.waiting_for_sns_total, 2);
        assert_eq!(status.job_stopped, vec![stuck]);
        assert_eq!(
            status.supply_gaps,
            vec![SupplyGap {
                ledger: ledger(),
                gap: Nat::from(5u8)
            }]
        );
    }

    /// While the job still retries a refund with its timestamp, an SNS proposal may not start a
    /// new one: a retry that minted during the vote would be paid twice.
    #[test]
    fn a_new_refund_by_sns_waits_until_the_job_has_given_up() {
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(5, SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        );
        let again = || {
            vec![ResolveSwap {
                index: Nat::from(5u8),
                status: SwapStatus::ReimburseFailed(e()),
                to: SwapStatus::ReimburseFailed("checked: no mint".to_string()),
            }]
        };
        // no refund sent yet: allowed
        assert!(check_resolutions(&system, &BTreeSet::new(), &again()).is_ok());
        begin_refund(&mut system, &index, NOW).unwrap();
        let refused = check_resolutions(&system, &BTreeSet::new(), &again()).unwrap_err();
        assert!(refused.contains("still retries"), "{refused}");
        // closing it is still allowed, and voters see the refund's memo and timestamp
        let closed = vec![ResolveSwap {
            index: Nat::from(5u8),
            status: SwapStatus::ReimburseFailed(e()),
            to: SwapStatus::Reimbursed,
        }];
        let text = check_resolutions(&system, &BTreeSet::new(), &closed).unwrap();
        assert!(text.contains(&format!("created_at_time {NOW}")), "{text}");
        // once the swap waits for a person, a new refund is allowed
        require_manual_check(&mut system, &index, "window passed".to_string());
        assert!(check_resolutions(&system, &BTreeSet::new(), &again()).is_ok());
    }

    #[test]
    fn a_manual_check_stops_every_automatic_attempt() {
        let swap = swap(1, SwapType::Reverse, SwapStatus::ReimburseFailed(e()));
        assert_eq!(plan(&swap, None), Plan::CheckOwner);
        let flagged = Settlement {
            manual_check: Some("why".to_string()),
            ..Settlement::default()
        };
        assert_eq!(plan(&swap, Some(&flagged)), Plan::Manual("why".to_string()));
    }

    #[test]
    fn the_owner_decides_what_the_attempt_does() {
        use SwapStatus::*;
        let gldt_swap = Principal::from_slice(&[8; 10]);
        let here = Account::from(gldt_swap);
        let with_user = Account::from(user());
        let sent = Settlement {
            refund_created_at: Some(5),
            refund_sent: true,
            ..Settlement::default()
        };
        // forward: give it back, or it is with the user already
        for status in [Init, MintFailed(e()), ReimburseFailed(e())] {
            let swap = swap(1, SwapType::Forward, status.clone());
            assert_eq!(decide(&swap, None, &here, gldt_swap), Action::ReturnNft);
        }
        assert_eq!(
            decide(
                &swap(1, SwapType::Forward, Init),
                None,
                &with_user,
                gldt_swap
            ),
            Action::Close(NftTransferFromFailed(
                "settled: the NFT never came in to gldt_swap".to_string()
            ))
        );
        for status in [MintFailed(e()), ReimburseFailed(e())] {
            let swap = swap(1, SwapType::Forward, status);
            assert_eq!(
                decide(&swap, None, &with_user, gldt_swap),
                Action::Close(Reimbursed)
            );
        }
        // reverse: refund, or the NFT reached the user
        for status in [Burned, NftTransferFailed(e()), ReimburseFailed(e())] {
            let swap = swap(1, SwapType::Reverse, status);
            assert_eq!(decide(&swap, None, &here, gldt_swap), Action::Refund);
            assert_eq!(
                decide(&swap, None, &with_user, gldt_swap),
                Action::Close(Complete)
            );
            // the NFT reached the user and a refund may have been minted too: a person looks
            assert!(matches!(
                decide(&swap, Some(&sent), &with_user, gldt_swap),
                Action::Manual(_)
            ));
            assert_eq!(decide(&swap, Some(&sent), &here, gldt_swap), Action::Refund);
        }
    }

    /// Another swap took the NFT, or the user moved it on: whoever holds it is not proof that
    /// the swap's user got it, so a person looks, whatever the swap.
    #[test]
    fn an_nft_with_a_third_party_waits_for_a_person() {
        use SwapStatus::*;
        let gldt_swap = Principal::from_slice(&[8; 10]);
        let third = Account::from(Principal::from_slice(&[9; 29]));
        let user_subaccount = Account {
            owner: user(),
            subaccount: Some([1; 32]),
        };
        for (swap_type, status) in [
            (SwapType::Forward, Init),
            (SwapType::Forward, MintFailed(e())),
            (SwapType::Forward, ReimburseFailed(e())),
            (SwapType::Reverse, Burned),
            (SwapType::Reverse, NftTransferFailed(e())),
            (SwapType::Reverse, ReimburseFailed(e())),
        ] {
            let swap = swap(1, swap_type, status);
            for owner in [&third, &user_subaccount] {
                let Action::Manual(reason) = decide(&swap, None, owner, gldt_swap) else {
                    panic!("{swap:?} with {owner} is not for a person");
                };
                assert!(reason.contains("not the swap's user"), "{reason}");
            }
        }
    }

    /// The early timestamp of a reverse swap is not a refund: until a call went out with it,
    /// the NFT back with its user closes the swap, and the first call's refusal is a refusal.
    #[test]
    fn a_refund_timestamp_alone_is_not_a_sent_refund() {
        let gldt_swap = Principal::from_slice(&[8; 10]);
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(1, SwapType::Reverse, SwapStatus::NftTransferFailed(e())),
        );
        fix_refund_timestamp(&mut system, &index, 7);
        let swap = system.failed_swaps[&index].clone();
        assert_eq!(
            decide(
                &swap,
                system.settlements.get(&index),
                &Account::from(user()),
                gldt_swap
            ),
            Action::Close(SwapStatus::Complete)
        );

        let (_, args, retry) = begin_refund(&mut system, &index, 9).unwrap();
        assert!(!retry, "the first call");
        assert_eq!(args.created_at_time, Some(7), "the timestamp fixed first");
        assert!(system.settlements[&index].refund_sent);
        // a refusal of that first call: nothing was minted, so a new timestamp next time
        apply_refund_result(
            &mut system,
            &index,
            MintResult::Refused(TransferError::GenericError {
                error_code: Nat::from(1u8),
                message: "refused".to_string(),
            }),
        );
        let settlement = &system.settlements[&index];
        assert_eq!(settlement.refund_created_at, None);
        assert!(!settlement.refund_sent);
        let (_, _, retry) = begin_refund(&mut system, &index, 11).unwrap();
        assert!(!retry);
        let (_, args, retry) = begin_refund(&mut system, &index, 13).unwrap();
        assert!(retry, "a call went out with it");
        assert_eq!(args.created_at_time, Some(11));
    }

    /// On the upgrade from 2.1.2 every swap that reserves its NFT waits for a person, once,
    /// with its reason; none is due for the job.
    #[test]
    fn the_upgrade_from_2_1_2_hands_reserving_swaps_to_a_person_once() {
        use SwapStatus::*;
        let mut system = SwapSystem {
            legacy_statuses_migrated: false,
            ..SwapSystem::default()
        };
        failed(&mut system, swap(1, SwapType::Forward, MintFailed(e())));
        failed(&mut system, swap(2, SwapType::Reverse, Burned));
        failed(&mut system, swap(3, SwapType::Reverse, BurnFailed(e())));
        failed(
            &mut system,
            swap(4, SwapType::Reverse, ReimburseFailed(e())),
        );
        let active = swap(5, SwapType::Forward, NftTransferredFrom);
        system.swaps.insert(active.index.clone(), active);

        let waiting = migrate_legacy_swaps(&mut system);
        assert_eq!(
            waiting,
            vec![
                Nat::from(1u8),
                Nat::from(2u8),
                Nat::from(4u8),
                Nat::from(5u8)
            ]
        );
        assert_eq!(system.failed_swaps[&Nat::from(2u8)].status, Init);
        for index in &waiting {
            let swap = system
                .failed_swaps
                .get(index)
                .or_else(|| system.swaps.get(index))
                .unwrap();
            let Plan::Manual(reason) = plan(swap, system.settlements.get(index)) else {
                panic!("swap {index} is not for a person");
            };
            assert!(reason.contains("2.1.2"), "{reason}");
        }
        // the burned one says what to look for
        let burned = plan(
            &system.failed_swaps[&Nat::from(2u8)],
            system.settlements.get(&Nat::from(2u8)),
        );
        assert!(matches!(burned, Plan::Manual(reason) if reason.contains("Look in ledger")));
        assert!(migrate_legacy_swaps(&mut system).is_empty(), "once");
    }

    #[test]
    fn a_default_account_has_no_subaccount_or_the_zero_one() {
        let p = user();
        assert!(is_default_account_of(&Account::from(p), p));
        assert!(is_default_account_of(
            &Account {
                owner: p,
                subaccount: Some([0; 32])
            },
            p
        ));
        assert!(!is_default_account_of(
            &Account {
                owner: p,
                subaccount: Some([1; 32])
            },
            p
        ));
        assert!(!is_default_account_of(&Account::from(ledger()), p));
    }

    #[test]
    fn a_refund_keeps_its_first_timestamp_until_it_is_settled() {
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(4, SwapType::Reverse, SwapStatus::NftTransferFailed(e())),
        );

        let (ledger_id, args, retry) = begin_refund(&mut system, &index, NOW).unwrap();
        assert_eq!(ledger_id, ledger());
        assert!(!retry);
        assert_eq!(args.created_at_time, Some(NOW));
        assert_eq!(system.settlements[&index].refund_created_at, Some(NOW));

        // no answer: the same arguments next time, flagged as a retry
        assert_eq!(
            apply_refund_result(&mut system, &index, MintResult::NoAnswer),
            None
        );
        assert!(matches!(
            system.failed_swaps[&index].status,
            SwapStatus::ReimburseFailed(_)
        ));
        let (_, again, retry) = begin_refund(&mut system, &index, NOW + 3_600).unwrap();
        assert!(retry);
        assert_eq!(again, args);

        // the ledger says it minted already
        let alert = apply_refund_result(&mut system, &index, MintResult::Duplicate(77));
        assert_eq!(alert, None, "logged, not alerted: nobody needs to act");
        assert_eq!(system.failed_swaps[&index].status, SwapStatus::Reimbursed);
        assert!(!system.settlements.contains_key(&index));
        assert!(system.reserved_nfts().is_empty());
        // a settled swap is not refunded again
        assert!(begin_refund(&mut system, &index, NOW).is_err());
    }

    #[test]
    fn a_refused_first_refund_takes_a_new_timestamp_next_time() {
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(4, SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        );
        begin_refund(&mut system, &index, NOW).unwrap();
        let refused = MintResult::Refused(TransferError::GenericError {
            error_code: Nat::from(1u8),
            message: "no".to_string(),
        });
        assert_eq!(apply_refund_result(&mut system, &index, refused), None);
        assert_eq!(system.settlements[&index].refund_created_at, None);
        let (_, args, retry) = begin_refund(&mut system, &index, NOW + 9).unwrap();
        assert!(!retry);
        assert_eq!(args.created_at_time, Some(NOW + 9));
    }

    #[test]
    fn a_refund_past_the_deduplication_window_waits_for_a_person() {
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(4, SwapType::Reverse, SwapStatus::ReimburseFailed(e())),
        );
        begin_refund(&mut system, &index, NOW).unwrap();
        let alert = apply_refund_result(&mut system, &index, MintResult::TooOld);
        assert_eq!(
            alert.map(|(severity, _)| severity),
            Some(Severity::Critical)
        );
        let swap = &system.failed_swaps[&index];
        assert!(matches!(
            plan(swap, system.settlements.get(&index)),
            Plan::Manual(_)
        ));
        // still reserved: the NFT stays out of the gold and out of reach
        assert!(system.reserved_nfts().contains(&swap.nft));
    }

    #[test]
    fn only_a_reverse_swap_waiting_for_its_refund_is_refunded() {
        use SwapStatus::*;
        let mut system = SwapSystem::default();
        for (i, (swap_type, status)) in [
            (SwapType::Reverse, Burned),
            (SwapType::Reverse, Init),
            (SwapType::Reverse, Complete),
            (SwapType::Forward, ReimburseFailed(e())),
            (SwapType::Forward, MintFailed(e())),
        ]
        .into_iter()
        .enumerate()
        {
            let index = failed(&mut system, swap(i as u64, swap_type, status));
            assert!(begin_refund(&mut system, &index, NOW).is_err());
            assert!(!system.settlements.contains_key(&index));
        }
        assert!(begin_refund(&mut system, &Nat::from(99u8), NOW).is_err());
    }

    #[test]
    fn the_job_stops_after_its_attempts_and_spaces_them() {
        let mut system = SwapSystem::default();
        let index = failed(
            &mut system,
            swap(4, SwapType::Forward, SwapStatus::ReimburseFailed(e())),
        );
        let swap = system.failed_swaps[&index].clone();
        assert!(job_due(&swap, None, NOW));
        for attempt in 1..=MAX_JOB_ATTEMPTS {
            let alert = record_failure(&mut system, &index, format!("try {attempt}"), Attempt::Job);
            assert_eq!(
                alert.is_some(),
                attempt == MAX_JOB_ATTEMPTS,
                "attempt {attempt}"
            );
        }
        assert!(!job_due(&swap, system.settlements.get(&index), NOW));

        let recent = Settlement {
            last_attempt_at: Some(NOW),
            ..Settlement::default()
        };
        assert!(!job_due(
            &swap,
            Some(&recent),
            NOW + JOB_RETRY_SPACING_NANOS - 1
        ));
        assert!(job_due(&swap, Some(&recent), NOW + JOB_RETRY_SPACING_NANOS));
    }

    #[test]
    fn a_manual_check_is_raised_once() {
        let mut system = SwapSystem::default();
        let index = failed(&mut system, swap(4, SwapType::Reverse, SwapStatus::Init));
        assert!(require_manual_check(&mut system, &index, "why".to_string()).is_some());
        assert!(require_manual_check(&mut system, &index, "why".to_string()).is_none());
    }

    /// The hourly job's retries stay inside the ledger's 24 hour deduplication window.
    #[test]
    fn the_job_retries_fit_in_the_deduplication_window() {
        let window_nanos = 24 * HOUR_IN_MS * 1_000_000;
        let interval_nanos = SETTLE_INTERVAL_MS * 1_000_000;
        // the first job attempt comes at most one interval after the swap's own refund
        let last_retry = interval_nanos * u64::from(MAX_JOB_ATTEMPTS + 1);
        assert!(last_retry < window_nanos);
    }
}
