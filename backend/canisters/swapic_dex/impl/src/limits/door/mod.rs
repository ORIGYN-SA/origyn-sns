//! The door: a free check of a `swap` sent as ingress, in `canister_inspect_message`. It
//! decodes the argument and runs the swap's checks and its route on a throwaway overlay, as
//! the swap's own build does, with no ledger call and no state change. A swap that would
//! fail is refused here, so its refusal costs the DEX nothing; a swap the door lets through
//! still runs every check again inside the method.
//!
//! A wallet swap deposits first and runs its route only once the deposit landed, so the door
//! runs the route on a stand-in for that deposit: a swap that would fail is refused before
//! any deposit. As the swap itself does, the door refuses a swap from a DEX balance that does
//! not hold what the swap may take: the input of an exact input swap, the most an exact output
//! swap may take.
//!
//! The check runs the whole route, up to `max_swap_steps` steps, within `DOOR_BUDGET`
//! instructions. A meter asked before each step of the route stops the check when the budget
//! is spent, and the door then refuses the swap: it never lets through a swap it did not
//! check to the end, and it stops well before `canister_inspect_message` would trap.
//! `tests/fix_speed.rs` in the PocketIC suite measures the worst case at the default limits,
//! four hops and every step crossing a tick, and checks that it fits the budget.
//!
//! A canister that calls `swap` never meets the door: the IC runs `canister_inspect_message`
//! for ingress only.

use std::fmt;

use candid::Principal;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::SwapFailure;
use swapic_dex_core::events::{DepositReceipt, Source};
use swapic_dex_core::ops::{self, Commit};
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{Account, TokenId};

use super::{decode, ArgRefusal};
use crate::flows::checks::check_swap;
use crate::wire::swap_failure;

/// The most instructions the door's check may run. `canister_inspect_message` traps at 200 M
/// instructions, and the meter is asked before each step, so after it last lets a step run
/// the door runs at most that step, the end of the route (the hops left, the slippage check,
/// the delivery on the overlay), and the refusal's reason: about 1.6 M, which the 10 M above
/// the budget hold many times over. Below it, the worst swap at the default limits, 5,000
/// steps of an exact input swap through four hops, has about 5% of room, for the few percent
/// the instructions of a step move between builds. `tests/fix_speed.rs` measures both.
pub const DOOR_BUDGET: u64 = 190_000_000;

/// Why the door refuses a swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DoorRefusal {
    /// The argument does not decode within the swap's limits: its guard would refuse it.
    Argument(ArgRefusal),
    /// The swap would fail with this reply.
    Failure(SwapFailure),
    /// The check spent its budget before the route ended.
    OverBudget,
}

impl fmt::Display for DoorRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Argument(refusal) => write!(f, "swap: {refusal}"),
            Self::Failure(failure) => write!(
                f,
                "swap: the swap would fail, so the DEX refused it before it ran: {failure:?}"
            ),
            Self::OverBudget => write!(
                f,
                "swap: this swap needs more steps than one ingress swap can check; split it \
                 into smaller swaps"
            ),
        }
    }
}

/// The door's answer to a `swap` from `caller` with argument `bytes`: `None` lets it through.
/// `meter` is asked before each step of the route; once it says stop, it must keep saying so.
pub fn refusal(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    commit: Commit,
    bytes: &[u8],
    meter: fn() -> bool,
) -> Option<DoorRefusal> {
    let (args,) = match decode::<SwapArgs>(bytes) {
        Ok(decoded) => decoded,
        Err(refusal) => return Some(DoorRefusal::Argument(refusal)),
    };
    check(store, caller, dex, commit, &args, meter).err()
}

/// The swap's checks, then its route on a throwaway overlay of `store`, metered by `meter`:
/// what the swap runs before it commits, with a stand-in for a wallet deposit.
pub fn check(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    commit: Commit,
    args: &SwapArgs,
    meter: fn() -> bool,
) -> Result<(), DoorRefusal> {
    let checked = check_swap(store, caller, dex, commit.now, args)
        .map_err(|refusal| DoorRefusal::Failure(refusal.into_failure()))?;
    let deposit = (checked.args.source == Source::Wallet).then(|| {
        stand_in_deposit(
            checked.route.token_in(),
            checked.args.from,
            checked.deposit_amount(),
        )
    });
    let swap_args = ops::SwapArgs {
        deposit,
        ..checked.args
    };
    let mut overlay = Overlay::new(store);
    match ops::swap_metered(
        &mut overlay,
        &checked.route,
        &swap_args,
        commit,
        Some(meter),
    ) {
        Ok(_) => Ok(()),
        // The meter stopped the route if it still says stop: a meter never changes its mind.
        Err(ops::SwapFailure::TooManySteps { .. }) if !meter() => Err(DoorRefusal::OverBudget),
        Err(other) => Err(DoorRefusal::Failure(swap_failure(other, store))),
    }
}

/// A stand-in for the wallet deposit a swap makes before its route runs, so that the route
/// runs on what the deposit will credit. The door asks no ledger: a deposit that fails is
/// refused inside the method, after the door let the swap through.
fn stand_in_deposit(token: TokenId, from: Account, amount: u128) -> DepositReceipt {
    DepositReceipt {
        token,
        from,
        amount,
        memo: [0; 16],
        block_index: 0,
    }
}

#[cfg(test)]
mod tests;
