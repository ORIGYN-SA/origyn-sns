//! What the tests make the fake ledger do: the planned answers of the next transfer calls,
//! the held replies, the numbers the queries answer instead of the books, and a record of
//! every transfer call received.

use std::collections::{BTreeMap, VecDeque};

use candid::{CandidType, Nat, Principal};
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use serde::Deserialize;

/// A transfer method of the ledger.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    Transfer,
    TransferFrom,
}

/// A query whose answer a test can replace.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Query {
    Fee,
    BalanceOf,
    Allowance,
}

/// A call the ledger makes to another canister.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OutgoingCall {
    pub canister: Principal,
    pub method: String,
    pub arg: Vec<u8>,
}

/// How one transfer call misbehaves.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Misbehaviour {
    /// Moves nothing and traps after an await, so the caller gets a reject.
    Trap,
    /// Executes the call, then answers a text instead of the result.
    WrongType,
    /// Executes the call, then answers a blob of this many bytes instead of the result.
    Oversized(u32),
    /// Executes the call, then answers `Ok` with this block index.
    BlockIndex(Nat),
    /// Moves nothing and answers `Ok` with this block index.
    FakeOk(Nat),
    /// Moves nothing and answers `Duplicate` of this block index.
    FakeDuplicate(Nat),
    /// Makes this call first and keeps its answer, then serves the transfer as usual.
    Reenter(OutgoingCall),
}

/// The planned answer of one transfer call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Moves nothing and answers this ledger error.
    Fail(TransferFromError),
    Misbehave(Misbehaviour),
}

/// The argument of a transfer call the ledger received.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ReceivedArg {
    Transfer(TransferArg),
    TransferFrom(TransferFromArgs),
}

impl ReceivedArg {
    pub fn method(&self) -> Method {
        match self {
            Self::Transfer(_) => Method::Transfer,
            Self::TransferFrom(_) => Method::TransferFrom,
        }
    }
}

/// A transfer call the ledger received, whatever it answered.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub caller: Principal,
    pub time: u64,
    pub arg: ReceivedArg,
}

#[derive(Clone, Debug, Default)]
pub struct Controls {
    plans: BTreeMap<Method, VecDeque<Plan>>,
    holds: u32,
    /// Counts the `release` calls: a held reply waits until it changes.
    releases: u64,
    answers: BTreeMap<Query, Nat>,
    received: Vec<Received>,
    reentries: Vec<Result<Vec<u8>, String>>,
}

impl Controls {
    /// The next `count` calls of `method` answer as `plan` says.
    pub fn plan(&mut self, method: Method, plan: Plan, count: u32) {
        let queue = self.plans.entry(method).or_default();
        queue.extend((0..count).map(|_| plan.clone()));
    }

    /// Records a received call and returns its plan, if one is queued.
    pub fn take(&mut self, received: Received) -> Option<Plan> {
        let method = received.arg.method();
        self.received.extend([received]);
        self.plans.get_mut(&method)?.pop_front()
    }

    /// The next `count` calls that execute or refuse as planned hold their replies until
    /// `release`.
    pub fn hold_next(&mut self, count: u32) {
        self.holds = count;
    }

    /// Lets every held reply go out, and holds no further call.
    pub fn release(&mut self) {
        self.releases += 1;
        self.holds = 0;
    }

    /// Starts holding one reply, if a hold is left: returns the release count to wait past.
    pub fn start_hold(&mut self) -> Option<u64> {
        if self.holds == 0 {
            return None;
        }
        self.holds -= 1;
        Some(self.releases)
    }

    /// Whether a reply held at release count `epoch` still waits.
    pub fn held(&self, epoch: u64) -> bool {
        self.releases == epoch
    }

    /// `query` answers `answer` from now on; `None` lets it answer from the books again.
    pub fn set_answer(&mut self, query: Query, answer: Option<Nat>) {
        match answer {
            Some(answer) => self.answers.insert(query, answer),
            None => self.answers.remove(&query),
        };
    }

    pub fn answer(&self, query: Query) -> Option<Nat> {
        self.answers.get(&query).cloned()
    }

    pub fn record_reentry(&mut self, reply: Result<Vec<u8>, String>) {
        self.reentries.extend([reply]);
    }

    pub fn received(&self) -> &[Received] {
        &self.received
    }

    pub fn reentries(&self) -> &[Result<Vec<u8>, String>] {
        &self.reentries
    }
}

#[cfg(test)]
mod tests;
