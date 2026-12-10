//! A PocketIC test can put an ended swap in `failed_swaps` as a swap that failed half way
//! leaves it there, without making a ledger or NFT call fail at the right moment of a call.

use crate::guards::caller_is_authorized;
use crate::state::mutate_state;
pub use gldt_swap_common::swap::SwapInfo;
use ic_cdk::update;

/// Records `swap` as an ended swap, under its own index.
#[update(guard = "caller_is_authorized")]
fn _insert_failed_swap(swap: SwapInfo) {
    mutate_state(|s| {
        s.data
            .swap_system
            .failed_swaps
            .insert(swap.index.clone(), swap);
    });
}
