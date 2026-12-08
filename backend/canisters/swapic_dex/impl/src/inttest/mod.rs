//! Integration builds only (feature `inttest`): test hooks. None of this is in the production
//! wasm or in `can.did`.

mod debug_state_dump;

pub use debug_state_dump::*;
