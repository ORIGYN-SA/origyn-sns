//! The door: a free check of a `swap` sent as ingress, in `canister_inspect_message`. It
//! decodes the argument and runs the swap's checks and its route on a throwaway overlay, as
//! the swap's own build does, with no ledger call and no state change. A swap that would
//! fail is refused here, so its refusal costs the DEX nothing; a swap the door lets through
//! still runs every check again inside the method.
//!
//! The door also refuses a swap from a DEX balance that does not hold what the swap may take:
//! the input of an exact input swap, the most an exact output swap may take.
//!
//! The check runs the whole route, up to `max_swap_steps` steps, under the instruction limit
//! of `canister_inspect_message`. `tests/fix_speed.rs` in the PocketIC suite measures the
//! worst case, four hops and every step crossing a tick, against that limit.
//!
//! A canister that calls `swap` never meets the door: the IC runs `canister_inspect_message`
//! for ingress only.

use std::fmt;

use candid::Principal;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::SwapFailure;
use swapic_dex_core::events::Source;
use swapic_dex_core::ops::{self, Commit};
use swapic_dex_core::store::{Overlay, Store};

use super::{decode, ArgRefusal};
use crate::flows::checks::{check_swap, provisional_receipt, Refusal};
use crate::wire::swap_failure;

/// Why the door refuses a swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DoorRefusal {
    /// The argument does not decode within the swap's limits: its guard would refuse it.
    Argument(ArgRefusal),
    /// The swap would fail with this reply.
    Failure(SwapFailure),
}

impl fmt::Display for DoorRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Argument(refusal) => write!(f, "swap: {refusal}"),
            Self::Failure(failure) => write!(
                f,
                "swap: the swap would fail, so the DEX refused it before it ran: {failure:?}"
            ),
        }
    }
}

/// The door's answer to a `swap` from `caller` with argument `bytes`: `None` lets it through.
pub fn refusal(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    commit: Commit,
    bytes: &[u8],
) -> Option<DoorRefusal> {
    let (args,) = match decode::<SwapArgs>(bytes) {
        Ok(decoded) => decoded,
        Err(refusal) => return Some(DoorRefusal::Argument(refusal)),
    };
    check(store, caller, dex, commit, &args)
        .err()
        .map(DoorRefusal::Failure)
}

/// The swap's checks, the DEX balance it may take, then its route on a throwaway overlay of
/// `store`: what the swap's build runs before it commits, with a stand-in for a wallet
/// deposit.
pub fn check(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    commit: Commit,
    args: &SwapArgs,
) -> Result<(), SwapFailure> {
    let checked =
        check_swap(store, caller, dex, commit.now, args).map_err(Refusal::into_failure)?;
    let token_in = checked.route.token_in();
    let required = checked.deposit_amount();
    let deposit = match checked.args.source {
        Source::DexBalance => {
            let balance = store.balance(&checked.args.from, token_in);
            if balance < required {
                let short = ops::SwapFailure::InsufficientDexBalance {
                    token: token_in,
                    balance,
                    required,
                };
                return Err(swap_failure(short, store));
            }
            None
        }
        Source::Wallet => Some(provisional_receipt(token_in, checked.args.from, required)),
    };
    let swap_args = ops::SwapArgs {
        deposit,
        ..checked.args
    };
    let mut overlay = Overlay::new(store);
    ops::swap(&mut overlay, &checked.route, &swap_args, commit)
        .map(drop)
        .map_err(|failure| swap_failure(failure, store))
}

#[cfg(test)]
mod tests;
