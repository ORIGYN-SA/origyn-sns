//! Integration builds only (feature `inttest`): test hooks. None of this is in the production
//! wasm or in `can.did`.

mod debug_replace_config_bytes;
mod debug_state_dump;

pub use debug_replace_config_bytes::*;
pub use debug_state_dump::*;
