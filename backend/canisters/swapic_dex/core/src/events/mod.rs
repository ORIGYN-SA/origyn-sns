//! Events: the envelope, every kind, the CBOR encoding and the hash chain.
//!
//! Every state change is one event that holds what happened (`kind`) and the rows it wrote
//! (`changes`). Every event stores all its rows but a swap, which leaves out the tick rows of
//! the ticks it crosses (`recorded_changes`): a swap crosses up to `max_swap_steps` ticks,
//! so those rows would let anyone fill the log cheaply. The replay runs each swap again to
//! write them, so applying every event in order still rebuilds the state.
//!
//! Encoding: CBOR through minicbor, with numbered fields. Structs are arrays in field
//! order; enums are a two-element array of the variant number and its fields. Wide numbers,
//! principals and subaccounts use the forms documented in `types::cbor`. Stored bytes are
//! never re-encoded, and each event's `parent_hash` is the SHA-256 of the previous event's
//! stored bytes (zeros for the first event), so the log is a hash chain.

mod kind;

use std::borrow::Cow;

use candid::Principal;
use minicbor::decode::{self, Decoder};
use minicbor::{Decode, Encode};
use sha2::{Digest, Sha256};

use crate::journal::ErrorText;
use crate::store::Changes;
use crate::types::cbor;

pub use crate::types::TokenPauseBy;
pub use kind::{
    Delivery, DepositReceipt, DesiredAmounts, EventKind, FeesCollected, HopRecord, LiquidityAdded,
    LiquidityRemoved, Minimums, PauseBy, RefundReason, Source, Swapped, TokenFeeBy,
};

/// The parent hash of the first event.
pub const GENESIS_PARENT: [u8; 32] = [0; 32];

/// One entry of the event log.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Event {
    /// Nanoseconds since the Unix epoch.
    #[n(0)]
    pub time: u64,
    /// The user, SNS governance, a guardian, or the DEX itself (its timer).
    #[cbor(n(1), with = "cbor::principal")]
    pub caller: Principal,
    #[n(2)]
    pub kind: EventKind,
    /// Every row the event wrote, with its value after. Once stored, the rows
    /// `recorded_changes` keeps: a swap's crossed tick rows are left out.
    #[n(3)]
    pub changes: Changes,
    #[cbor(n(4), with = "minicbor::bytes")]
    pub parent_hash: [u8; 32],
}

/// What a list of events shows of one stored event. `kind` is `None` when this code cannot
/// decode it: a kind added by a later version, or a damaged one. The time and the caller
/// still read, so a page of events never fails because of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSummary {
    pub time: u64,
    pub caller: Principal,
    pub kind: Option<EventKind>,
}

/// An event that could not be encoded. No encoding in this crate reports an error, so this
/// never happens; the canister encodes before it applies, so even then nothing is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeError;

/// Why stored bytes are not an event, or not a `store::Snapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes are not a valid value; `reason` says where decoding stopped.
    Malformed { reason: ErrorText },
    /// A valid value is followed by more bytes, starting at `at`.
    TrailingBytes { at: usize },
}

/// The bytes to store for `event`, with the changes `recorded_changes` keeps. So a swap's
/// stored bytes, and the hash the next event names, hold no crossed tick rows, while the
/// commit still writes every row of `event.changes` to the state.
pub fn encode(event: &Event) -> Result<Vec<u8>, EncodeError> {
    match recorded_changes(&event.kind, &event.changes) {
        Cow::Borrowed(_) => minicbor::to_vec(event),
        Cow::Owned(changes) => minicbor::to_vec(Event {
            time: event.time,
            caller: event.caller,
            kind: event.kind.clone(),
            changes,
            parent_hash: event.parent_hash,
        }),
    }
    .map_err(|_| EncodeError)
}

/// The changes an event of `kind` stores, out of the `changes` its commit writes: all of
/// them, but for a swap, which stores no tick rows. A swap writes a tick row only for each
/// tick it crosses, and the replay derives those rows again by running the swap. Borrowed
/// when nothing is left out.
pub fn recorded_changes<'a>(kind: &EventKind, changes: &'a Changes) -> Cow<'a, Changes> {
    if matches!(kind, EventKind::Swapped(_)) && !changes.ticks.is_empty() {
        Cow::Owned(without_ticks(changes))
    } else {
        Cow::Borrowed(changes)
    }
}

/// `changes` with no tick rows. Every other field is named, so a new kind of row does not
/// compile until it is placed here.
fn without_ticks(changes: &Changes) -> Changes {
    let Changes {
        config,
        counters,
        tokens,
        pools,
        ticks: _,
        positions,
        balances,
        protocol_fees,
        transfers,
    } = changes;
    Changes {
        config: config.clone(),
        counters: *counters,
        tokens: tokens.clone(),
        pools: pools.clone(),
        ticks: Vec::new(),
        positions: positions.clone(),
        balances: balances.clone(),
        protocol_fees: protocol_fees.clone(),
        transfers: transfers.clone(),
    }
}

/// The event stored as `bytes`. Never panics, whatever the bytes.
pub fn decode(bytes: &[u8]) -> Result<Event, DecodeError> {
    decode_all(bytes)
}

/// The time, caller and kind of the event stored as `bytes`, without decoding its changes.
/// Only bytes whose time or caller do not decode are an error. Never panics.
pub fn decode_summary(bytes: &[u8]) -> Result<EventSummary, DecodeError> {
    let mut d = Decoder::new(bytes);
    d.array().map_err(malformed)?;
    let time = d.u64().map_err(malformed)?;
    let caller = cbor::principal::decode(&mut d, &mut ()).map_err(malformed)?;
    let kind = d.decode::<EventKind>().ok();
    Ok(EventSummary { time, caller, kind })
}

/// The hash that the next event stores as its `parent_hash`.
pub fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The one `T` stored as `bytes`, which must hold nothing more. Never panics.
pub(crate) fn decode_all<T: for<'b> Decode<'b, ()>>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut d = Decoder::new(bytes);
    let value = T::decode(&mut d, &mut ()).map_err(malformed)?;
    if d.position() < bytes.len() {
        return Err(DecodeError::TrailingBytes { at: d.position() });
    }
    Ok(value)
}

fn malformed(error: decode::Error) -> DecodeError {
    DecodeError::Malformed {
        reason: ErrorText::new(&error.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests;
