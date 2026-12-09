//! Swapic DEX core: every rule that moves money, as pure Rust with no IC dependency.
//!
//! The canister crate (`swapic_dex`) adds storage, ledger calls and endpoints around it.
//! The same code runs in unit tests, in replay of the event log and in the check tool.
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        clippy::dbg_macro,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::print_stderr,
        clippy::print_stdout,
        clippy::unwrap_used
    )
)]

pub mod events;
pub mod governance;
pub mod invariants;
pub mod journal;
pub mod math;
pub mod ops;
pub mod pool;
pub mod position;
pub mod replay;
pub mod route;
pub mod store;
pub mod tick;
pub mod tick_bitmap;
pub mod types;
