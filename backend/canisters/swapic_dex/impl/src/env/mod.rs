//! What the canister reads from the IC and asks of it, behind one trait, so every flow also
//! runs natively in unit tests with `testing::TestEnv`.

mod ic;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use candid::Principal;

pub use ic::IcEnv;

/// A task the timer runs once.
pub type Task = Pin<Box<dyn Future<Output = ()>>>;

/// The IC as one call sees it.
pub trait Env {
    /// Nanoseconds since the Unix epoch.
    fn now(&self) -> u64;
    /// Who sent the current message.
    fn caller(&self) -> Principal;
    /// The DEX's own principal.
    fn canister_id(&self) -> Principal;
    /// Certifies `data`; the IC certifies at most 32 bytes, so the type allows no more.
    fn set_certified_data(&self, data: &[u8; 32]);
    /// The IC certificate over the certified data. Only query calls get one.
    fn data_certificate(&self) -> Option<Vec<u8>>;
    /// Runs `task` once, `delay` from now.
    fn schedule(&self, delay: Duration, task: Task);
}
