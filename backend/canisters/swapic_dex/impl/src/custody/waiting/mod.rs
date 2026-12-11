//! The deposit calls in flight, kept in stable memory outside the books and the event log.
//!
//! A deposit saves nothing in the books before its ledger answers, so a refused deposit
//! leaves no trace. Its fixed arguments wait here instead, under an attempt number that also
//! makes its memo, until the answer is saved: a landed deposit by the commit that credits it,
//! a lost answer by the commit that writes its journal record, a refusal by removing the
//! entry. A callback that traps after the call keeps its entry (the IC keeps state written
//! before an await), and the settle timer later treats an old entry as a lost answer.
//!
//! An entry whose bytes no longer decode is never deleted by the DEX, as it may be a deposit
//! the ledger executed: only the call that sent it, which still has the call in memory, saves
//! and removes it. Otherwise it counts nowhere, the metrics show how many there are, and an
//! upgrade with code that reads it can still settle it.

use std::borrow::Cow;
use std::num::NonZeroU128;

use ic_stable_structures::memory_manager::{MemoryManager, VirtualMemory};
use ic_stable_structures::storable::Bound;
use ic_stable_structures::{Memory, StableBTreeMap, StableCell, Storable};
use minicbor::{Decode, Encode};
use swapic_dex_core::journal::{deposit_memo, DepositCall, DepositFee, Purpose};
use swapic_dex_core::types::{Account, TokenId};

use crate::memory;

/// One deposit call whose answer is not saved yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct WaitingDeposit {
    #[n(0)]
    pub call: DepositCall,
    /// When the call was last sent.
    #[n(1)]
    pub sent_at: u64,
    /// The fee every call of the deposit names. Missing in entries written before it was
    /// kept, which name no fee.
    #[n(2)]
    pub fee: Option<DepositFee>,
}

/// What a new deposit call sends: `amount` from the wallet account `from`, for `purpose`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepositRequest {
    pub token: TokenId,
    pub from: Account,
    pub amount: NonZeroU128,
    pub purpose: Purpose,
}

/// The CBOR bytes of one entry.
struct StoredEntry(Vec<u8>);

impl Storable for StoredEntry {
    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.0)
    }

    fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    fn from_bytes(bytes: Cow<[u8]>) -> Self {
        Self(bytes.into_owned())
    }

    const BOUND: Bound = Bound::Unbounded;
}

impl StoredEntry {
    /// Encoding into a `Vec` cannot fail for this type. Were it ever to, the empty bytes would
    /// read back as no entry.
    fn new(entry: &WaitingDeposit) -> Self {
        Self(minicbor::to_vec(entry).unwrap_or_default())
    }

    fn entry(&self) -> Option<WaitingDeposit> {
        minicbor::decode(&self.0).ok()
    }
}

/// The waiting deposit calls, by attempt number, and the next attempt number.
pub struct WaitingList<M: Memory> {
    entries: StableBTreeMap<u64, StoredEntry, VirtualMemory<M>>,
    next_attempt: StableCell<u64, VirtualMemory<M>>,
}

impl<M: Memory> WaitingList<M> {
    /// Opens the list in `manager`'s memories.
    pub fn init(manager: &MemoryManager<M>) -> Self {
        Self {
            entries: StableBTreeMap::init(manager.get(memory::WAITING_DEPOSITS)),
            next_attempt: StableCell::init(manager.get(memory::DEPOSIT_ATTEMPTS), 0),
        }
    }

    /// Saves a new call for `request`, naming `fee` and sent `now`, under the next attempt
    /// number, which also makes its memo. `None` once every number is used: that takes 2^64
    /// calls.
    pub fn add(
        &mut self,
        request: &DepositRequest,
        fee: Option<DepositFee>,
        now: u64,
    ) -> Option<(u64, DepositCall)> {
        let attempt = *self.next_attempt.get();
        self.next_attempt.set(attempt.checked_add(1)?);
        let call = DepositCall {
            token: request.token,
            from: request.from,
            amount: request.amount.get(),
            purpose: request.purpose,
            memo: deposit_memo(attempt),
            created_at_time: now,
        };
        let entry = WaitingDeposit {
            call,
            sent_at: now,
            fee,
        };
        self.put(attempt, &entry);
        Some((attempt, call))
    }

    pub fn get(&self, attempt: u64) -> Option<WaitingDeposit> {
        self.entries.get(&attempt).and_then(|stored| stored.entry())
    }

    /// Whether the call `attempt` still waits, its bytes decoding or not.
    pub fn contains(&self, attempt: u64) -> bool {
        self.entries.contains_key(&attempt)
    }

    /// Writes `entry` under `attempt`: a new call, or the same call sent again.
    fn put(&mut self, attempt: u64, entry: &WaitingDeposit) {
        self.entries.insert(attempt, StoredEntry::new(entry));
    }

    /// Writes `entry` over the call waiting as `attempt`, sent again. `false`, writing
    /// nothing, once that call no longer waits: the settle timer took it over.
    pub fn replace(&mut self, attempt: u64, entry: &WaitingDeposit) -> bool {
        let waiting = self.contains(attempt);
        if waiting {
            self.put(attempt, entry);
        }
        waiting
    }

    /// Removes the entry of `attempt` and returns it, if it was there.
    pub fn remove(&mut self, attempt: u64) -> Option<WaitingDeposit> {
        self.entries
            .remove(&attempt)
            .and_then(|stored| stored.entry())
    }

    /// Every entry, by attempt number.
    pub fn entries(&self) -> Vec<(u64, WaitingDeposit)> {
        self.entries
            .iter()
            .filter_map(|entry| Some((*entry.key(), entry.value().entry()?)))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether any entry decodes. Damaged bytes are no entry.
    pub fn has_entries(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.value().entry().is_some())
    }

    /// How many entries have bytes that do not decode.
    pub fn damaged_count(&self) -> u64 {
        let damaged = self
            .entries
            .iter()
            .filter(|entry| entry.value().entry().is_none())
            .count();
        u64::try_from(damaged).unwrap_or(u64::MAX)
    }

    /// The attempt number the next call gets.
    pub fn next_attempt(&self) -> u64 {
        *self.next_attempt.get()
    }
}

#[cfg(test)]
impl<M: Memory> WaitingList<M> {
    /// Sets the next attempt number, to reach the end of the numbers in tests.
    pub fn set_next_attempt(&mut self, attempt: u64) {
        self.next_attempt.set(attempt);
    }

    /// Stores bytes that are no entry, as damaged memory would hold.
    pub fn put_damaged(&mut self, attempt: u64) {
        self.entries.insert(attempt, StoredEntry(vec![0xFF]));
    }
}

#[cfg(test)]
mod tests;
