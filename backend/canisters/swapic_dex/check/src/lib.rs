//! Swapic DEX check tool: checks a live DEX against its own certified event log.
//!
//! `verify` downloads the whole event log, checks it against the tip hash the IC certifies,
//! rebuilds the state from it, runs every event again with the authority of its recorded
//! caller, and compares the rebuilt state with every live query. `solvency` compares each approved token's ledger balance with
//! the DEX's books. `ledgers` checks that each approved ledger still runs the code and has the
//! controllers it was approved with, or that a person reviewed.
//!
//! Every command is a plain async function over a [`source::Source`], the trait that covers
//! everything the tool reads. [`agent::AgentSource`] reads a real network with ic-agent; the
//! unit tests read an in-memory fake.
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

pub mod agent;
pub mod cli;
pub mod command;
pub mod hash;
pub mod init_arg;
pub mod ledgers;
pub mod log;
pub mod pins;
pub mod render;
pub mod reviewed;
pub mod solvency;
pub mod source;
pub mod verify;

#[cfg(test)]
mod testkit;
