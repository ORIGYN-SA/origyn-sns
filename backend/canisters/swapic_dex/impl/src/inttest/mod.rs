//! Integration builds only (feature `inttest`): test hooks. None of this is in the production
//! wasm or in `can.did`.

mod debug_approve_token;
mod debug_custody;
mod debug_replace_config_bytes;
mod debug_set_paused;
mod debug_state_dump;
mod hooked_ledger;
mod lose_next_ledger_reply;
mod trap_after_next_ledger_call;

pub use debug_approve_token::*;
pub use debug_custody::*;
pub use debug_replace_config_bytes::*;
pub use debug_set_paused::*;
pub use debug_state_dump::*;
pub use hooked_ledger::HookedLedger;
