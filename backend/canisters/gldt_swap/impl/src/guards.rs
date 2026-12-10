use crate::state::mutate_state;
use crate::state::read_state;
use candid::Principal;
use gldt_swap_common::bridge::{BridgeError, EvmChain};
use gldt_swap_common::nft::Nft;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use utils::env::Environment;

/// Keeps two calls from working on the same NFT at once. There is no limit on how many NFTs
/// are held at once: a shared limit let one caller block every swap and the settlement with
/// made-up NFT ids (audit finding A7). A reverse swap takes its fee before it holds an NFT,
/// and a forward swap holds only NFTs its caller owns.
#[must_use]
pub struct GuardNft {
    nft: Nft,
    _marker: PhantomData<GuardNft>,
}

impl GuardNft {
    /// Fails while another call holds `nft`.
    pub fn new(nft: Nft) -> Result<Self, String> {
        mutate_state(|s| {
            if s.data.nft_guards.contains(&nft) {
                return Err("Error: Duplicate request".to_string());
            }
            s.data.nft_guards.insert(nft.clone());
            Ok(Self {
                nft,
                _marker: PhantomData,
            })
        })
    }
}

impl Drop for GuardNft {
    fn drop(&mut self) {
        mutate_state(|s| s.data.nft_guards.remove(&self.nft));
    }
}

pub fn caller_is_nft_canister() -> Result<(), String> {
    if read_state(|state| state.is_caller_is_nft_canister()) {
        Ok(())
    } else {
        Err("Caller is not a valid NFT canister".to_string())
    }
}

pub fn caller_is_authorized() -> Result<(), String> {
    if read_state(|state| state.is_caller_authorized()) {
        Ok(())
    } else {
        Err("Caller is not an authorized principal".to_string())
    }
}

/// Only the bridge's configured SNS governance; nobody while the bridge has no config.
pub fn caller_is_sns_governance() -> Result<(), String> {
    read_state(|s| crate::bridge::sns::check_caller(&s.data.bridge, s.env.caller()))
}

/// The largest argument, in bytes, a method takes from a caller that is not authorized or the
/// bridge's SNS governance. A swap of 100 NFTs takes about 1.5 KB. Candid reads a `nat` in
/// time that grows with the square of its length: a 4 KB number costs about 0.2B cycles to
/// read, a 100 KB one about 100B (audit finding A4).
pub const MAX_ARG_BYTES: usize = 4 * 1024;

/// Whether an argument of `size` bytes is allowed, from a caller that is `privileged` or not.
fn arg_fits(size: usize, privileged: bool) -> bool {
    size <= MAX_ARG_BYTES || privileged
}

/// Whether this message's argument is allowed from its caller. Reads only the argument's size.
pub fn arg_allowed() -> bool {
    arg_fits(ic0::msg_arg_data_size(), false)
        || read_state(|s| {
            s.is_caller_authorized()
                || crate::bridge::sns::check_caller(&s.data.bridge, s.env.caller()).is_ok()
        })
}

/// The guard of every method a caller may use without being authorized: it runs before the
/// argument is read. A query answered by one node is left alone: only replicated execution
/// is charged to the canister. `inspect_message` refuses the same messages sent by users.
pub fn small_arg() -> Result<(), String> {
    if !ic_cdk::api::in_replicated_execution() || arg_allowed() {
        Ok(())
    } else {
        Err(format!("The argument is larger than {MAX_ARG_BYTES} bytes"))
    }
}

pub fn reject_anonymous_caller() -> Result<(), String> {
    if ic_cdk::api::msg_caller() == Principal::anonymous() {
        return Err("You may not use an anonymous principal".to_string());
    }
    Ok(())
}

// Bridge guards
//
// They live on the heap only: every call and job they guard has ended before an upgrade,
// because an upgrade first stops the canister, which waits for every open call.

/// At most this many bridge calls run at once. Unlike [GuardNft], this limit stays: without it,
/// a flood of `bridge_to_evm` calls from many callers could take every slot the canister has
/// for calls to the ledger, and swaps, settlements and mints would fail with it.
/// Filling it needs 100 calls running at once, sent again as each ends.
const MAX_CONCURRENT_BRIDGE_CALLS: usize = 100;

/// A job guard older than this no longer blocks a new run of the same job.
pub const JOB_LEASE_NANOS: u64 = 10 * 60 * 1_000_000_000;

thread_local! {
    static BRIDGE_CALLERS: RefCell<BTreeSet<Principal>> = const { RefCell::new(BTreeSet::new()) };
    static JOB_GUARDS: RefCell<BTreeMap<Job, u64>> = const { RefCell::new(BTreeMap::new()) };
    static OUTBOUND_IN_FLIGHT: RefCell<BTreeSet<u64>> = const { RefCell::new(BTreeSet::new()) };
    static SWAP_FEES_HELD: Cell<u64> = const { Cell::new(0) };
}

/// Marks a reverse swap whose fee may have to be refunded: from before the fee is asked for
/// until the swap no longer needs a refund. Released on drop, also when the call traps after
/// an await. While one is held, the fee job leaves the swap fee account alone, so a refund
/// always finds its fee there.
#[must_use]
pub struct SwapFeeHeld {
    _marker: PhantomData<SwapFeeHeld>,
}

impl SwapFeeHeld {
    pub fn new() -> Self {
        SWAP_FEES_HELD.with(|held| held.set(held.get() + 1));
        Self {
            _marker: PhantomData,
        }
    }
}

impl Drop for SwapFeeHeld {
    fn drop(&mut self) {
        SWAP_FEES_HELD.with(|held| held.set(held.get().saturating_sub(1)));
    }
}

/// Whether a reverse swap holds a fee it may refund.
pub fn swap_fees_held() -> bool {
    SWAP_FEES_HELD.with(|held| held.get() > 0)
}

/// Whether a `bridge_to_evm` call is running: its burn may be in flight.
pub fn bridge_calls_in_flight() -> bool {
    BRIDGE_CALLERS.with_borrow(|callers| !callers.is_empty())
}

/// One bridge call per caller at a time, released on drop like [GuardNft].
#[must_use]
pub struct BridgeCallerGuard {
    caller: Principal,
    _marker: PhantomData<BridgeCallerGuard>,
}

impl BridgeCallerGuard {
    pub fn new(caller: Principal) -> Result<Self, BridgeError> {
        BRIDGE_CALLERS.with_borrow_mut(|callers| {
            if callers.contains(&caller) || callers.len() >= MAX_CONCURRENT_BRIDGE_CALLS {
                return Err(BridgeError::Busy);
            }
            callers.insert(caller);
            Ok(Self {
                caller,
                _marker: PhantomData,
            })
        })
    }
}

impl Drop for BridgeCallerGuard {
    fn drop(&mut self) {
        BRIDGE_CALLERS.with_borrow_mut(|callers| callers.remove(&self.caller));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Job {
    Scrape(EvmChain),
    Process,
    Balancer,
    Settle,
}

/// Keeps a job from overlapping itself. Released on drop (also when the job traps after an
/// await), with a 10 minute lease as a backstop for a job that never finishes.
#[must_use]
pub struct JobGuard {
    job: Job,
    taken_at: u64,
    _marker: PhantomData<JobGuard>,
}

impl JobGuard {
    /// `None` while a guard for the same job is younger than [JOB_LEASE_NANOS].
    pub fn new(job: Job, now_nanos: u64) -> Option<JobGuard> {
        JOB_GUARDS.with_borrow_mut(|guards| {
            if let Some(&taken_at) = guards.get(&job) {
                if now_nanos.saturating_sub(taken_at) < JOB_LEASE_NANOS {
                    return None;
                }
            }
            guards.insert(job, now_nanos);
            Some(JobGuard {
                job,
                taken_at: now_nanos,
                _marker: PhantomData,
            })
        })
    }
}

/// Whether a run of `job` holds its guard, within the lease.
pub fn job_running(job: Job, now_nanos: u64) -> bool {
    JOB_GUARDS.with_borrow(|guards| {
        guards
            .get(&job)
            .is_some_and(|&taken_at| now_nanos.saturating_sub(taken_at) < JOB_LEASE_NANOS)
    })
}

/// Whether a supply balancer run is in progress; swaps wait for it.
pub fn balancer_running() -> bool {
    job_running(Job::Balancer, read_state(|s| s.env.now_nanos()))
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        JOB_GUARDS.with_borrow_mut(|guards| {
            // after a lease ran out, a newer guard owns the entry; leave it alone
            if guards.get(&self.job) == Some(&self.taken_at) {
                guards.remove(&self.job);
            }
        });
    }
}

/// Marks an outbound transfer whose burn or voucher signing is awaiting an answer, so
/// `bridge_to_evm` and the processor never work on the same transfer at once.
/// Released on drop, also when the call traps after an await.
#[must_use]
pub struct OutboundGuard {
    id: u64,
    _marker: PhantomData<OutboundGuard>,
}

impl OutboundGuard {
    /// `None` while another call holds the transfer.
    pub fn new(id: u64) -> Option<Self> {
        // `then`, not `then_some`: a guard built on refusal would release the holder's id on drop
        let taken = OUTBOUND_IN_FLIGHT.with_borrow_mut(|in_flight| in_flight.insert(id));
        taken.then(|| Self {
            id,
            _marker: PhantomData,
        })
    }
}

impl Drop for OutboundGuard {
    fn drop(&mut self) {
        OUTBOUND_IN_FLIGHT.with_borrow_mut(|in_flight| in_flight.remove(&self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_guard_refuses_within_lease_and_allows_after_10_min() {
        let t0 = 1_700_000_000_000_000_000u64;
        let first = JobGuard::new(Job::Process, t0).expect("first guard");
        assert!(JobGuard::new(Job::Process, t0 + 1).is_none());
        assert!(JobGuard::new(Job::Process, t0 + JOB_LEASE_NANOS - 1).is_none());

        // other jobs have their own guard
        let scrape_eth = JobGuard::new(Job::Scrape(EvmChain::Ethereum), t0).expect("scrape eth");
        assert!(JobGuard::new(Job::Scrape(EvmChain::Base), t0).is_some());
        assert!(JobGuard::new(Job::Balancer, t0).is_some());

        // after 10 minutes a new guard takes over
        let second = JobGuard::new(Job::Process, t0 + JOB_LEASE_NANOS).expect("lease expired");
        // dropping the expired guard must not release the new one
        drop(first);
        assert!(JobGuard::new(Job::Process, t0 + JOB_LEASE_NANOS + 1).is_none());
        drop(second);
        assert!(JobGuard::new(Job::Process, t0 + JOB_LEASE_NANOS + 2).is_some());

        drop(scrape_eth);
        assert!(JobGuard::new(Job::Scrape(EvmChain::Ethereum), t0 + 3).is_some());
        assert_eq!(JOB_LEASE_NANOS, 600_000_000_000);
    }

    #[test]
    fn bridge_caller_guard_allows_one_call_per_caller() {
        let alice = Principal::from_slice(&[1; 29]);
        let bob = Principal::from_slice(&[2; 29]);
        let guard = BridgeCallerGuard::new(alice).expect("first call");
        assert_eq!(BridgeCallerGuard::new(alice).err(), Some(BridgeError::Busy));
        let bob_guard = BridgeCallerGuard::new(bob).expect("other caller");
        drop(guard);
        assert!(BridgeCallerGuard::new(alice).is_ok());
        drop(bob_guard);
    }

    #[test]
    fn an_argument_over_the_limit_is_allowed_only_from_a_privileged_caller() {
        assert!(arg_fits(0, false));
        assert!(arg_fits(MAX_ARG_BYTES, false));
        assert!(!arg_fits(MAX_ARG_BYTES + 1, false));
        assert!(!arg_fits(2 * 1024 * 1024, false));
        assert!(arg_fits(MAX_ARG_BYTES + 1, true));
        assert_eq!(MAX_ARG_BYTES, 4096);
    }

    #[test]
    fn swap_fee_held_counts_every_holder() {
        assert!(!swap_fees_held());
        let first = SwapFeeHeld::new();
        let second = SwapFeeHeld::new();
        assert!(swap_fees_held());
        drop(first);
        assert!(swap_fees_held());
        drop(second);
        assert!(!swap_fees_held());
    }

    #[test]
    fn outbound_guard_holds_one_transfer_at_a_time() {
        let first = OutboundGuard::new(3).expect("first");
        assert!(OutboundGuard::new(3).is_none());
        let other = OutboundGuard::new(4).expect("another transfer");
        drop(first);
        assert!(OutboundGuard::new(3).is_some());
        drop(other);
    }
}
