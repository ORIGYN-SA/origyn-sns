//! Integration builds only (feature `inttest`): test hooks. None of this is in the production
//! wasm, and every endpoint here is hidden from `can.did`, so the interface of an integration
//! build is the release interface.
//!
//! Each endpoint has a caller guard, so a hook installed by mistake answers no one the DEX
//! does not already obey. The hooks take only SNS governance, as the config names it, and the
//! events they commit name it as the caller. `debug_replace_config_bytes` takes only a
//! controller instead, because it must also run while the stored config does not decode,
//! which the SNS governance check reads. On the IC the DEX's only controller is SNS root,
//! which never calls it.

mod debug_approve_token;
mod debug_custody;
mod debug_fill_ticks;
mod debug_replace_config_bytes;
mod debug_set_door_budget;
mod debug_set_paused;
mod debug_state_dump;
mod hooked_ledger;
mod lose_next_ledger_reply;
mod trap_after_next_ledger_call;

use candid::Principal;

pub use debug_set_door_budget::{door_budget, last_check, record_check};
pub use hooked_ledger::HookedLedger;

/// The ic-cdk guard of `debug_replace_config_bytes`: the caller must control the DEX.
fn caller_is_controller() -> Result<(), String> {
    let caller = ic_cdk::api::msg_caller();
    check_controller(caller, ic_cdk::api::is_controller(&caller))
}

/// Refuses `caller` unless it `controls` the DEX.
fn check_controller(caller: Principal, controls: bool) -> Result<(), String> {
    if controls {
        Ok(())
    } else {
        Err(format!(
            "only a controller of the DEX may call this method, and {caller} is not one"
        ))
    }
}

#[cfg(test)]
mod tests;
