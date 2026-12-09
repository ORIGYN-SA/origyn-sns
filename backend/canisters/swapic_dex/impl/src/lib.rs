//! Swapic DEX canister: stable storage, ledger calls and endpoints around `swapic_dex_core`.
//!
//! Every state change goes through `state::commit`. The IC is reached only through the `Env`
//! and `LedgerClient` seams, so every flow runs natively in unit tests with the doubles in
//! `testing`.

pub mod consent;
pub mod custody;
pub mod env;
pub mod event_log;
pub mod flows;
pub mod governance;
pub mod guards;
pub mod http;
#[cfg(feature = "inttest")]
pub mod inttest;
pub mod ledger;
pub mod lifecycle;
pub mod limits;
pub mod memory;
pub mod queries;
pub mod state;
#[cfg(test)]
pub mod testing;
pub mod updates;
pub mod views;
pub mod wire;

#[cfg(feature = "inttest")]
use inttest::*;
use lifecycle::*;
use queries::*;
use updates::*;

ic_cdk::export_candid!();

#[cfg(all(test, not(feature = "inttest")))]
mod tests;
