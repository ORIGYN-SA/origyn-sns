//! Pure operations: an overlay in, an outcome and the changed rows out.
//!
//! One function per commit step of the trading flows. Each takes the overlay and every input
//! it needs (the caller's accounts, where tokens come from and go to, amounts and minimums,
//! the commit's time and event number) and returns a typed outcome that holds the exact
//! payload its event stores. All state such a commit writes comes from these functions; the
//! canister only adds the event around the overlay's changes.
//!
//! On an error the overlay may hold part of the work; the caller drops it, so a failed
//! operation never changes anything. The same functions serve dry runs: run them on a
//! throwaway overlay and drop it.

use candid::Principal;

use crate::events::Delivery;
use crate::journal::{JournalError, Owner, Purpose, PushAmounts, TransferRecord};
use crate::pool::PoolError;
use crate::store::{Overlay, OverlayError, Store};
use crate::types::{Account, Config, EventId, PauseSwitch, TokenId, TokenInfo};

mod funding;
mod liquidity;
mod pools;
mod swap;

pub use funding::{credit, refund_funding, Credited, FundingFailure, FundingRefund, Pulled};
pub use liquidity::{
    add_liquidity, collect_fees, open_position, remove_liquidity, AddLiquidityArgs,
    CollectFeesArgs, LiquidityAmounts, LiquidityFailure, OpenPositionArgs, RemoveLiquidityArgs,
};
pub use pools::{
    create_pool, pool_for_key, CreatePoolArgs, CreatePoolFailure, PoolCreated, PoolKeyFailure,
};
pub use swap::{quote, swap, swap_route, Quote, RouteRun, SwapArgs, SwapFailure};

pub(crate) use liquidity::{add_exact, AddRequest};

#[cfg(test)]
mod tests;

/// The commit an operation runs in: its time (nanoseconds) and the number its event gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    pub now: u64,
    pub event: EventId,
}

/// Where an operation's output goes, with the account already resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    DexBalance(Account),
    Wallet(Account),
}

/// A failure a consistent state never produces: the canister may treat it as a bug.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unexpected {
    Pool(PoolError),
    Overlay(OverlayError),
    Journal(JournalError),
    /// A row names a token that is not in the store.
    TokenMissing(TokenId),
}

/// Refuses a call whose deadline is before `now`.
fn deadline_passed(deadline: Option<u64>, now: u64) -> Option<(u64, u64)> {
    deadline
        .filter(|deadline| now > *deadline)
        .map(|deadline| (deadline, now))
}

/// The first of `switches` that is paused.
fn paused(
    config: &Config,
    switches: impl IntoIterator<Item = Option<PauseSwitch>>,
) -> Option<PauseSwitch> {
    switches
        .into_iter()
        .flatten()
        .find(|switch| config.paused.is_paused(*switch))
}

fn token<S: Store>(store: &S, id: TokenId) -> Result<TokenInfo, Unexpected> {
    store.token(id).ok_or(Unexpected::TokenMissing(id))
}

/// The first paused token among `tokens`.
fn paused_token<S: Store>(store: &S, tokens: &[TokenId]) -> Result<Option<TokenId>, Unexpected> {
    for id in tokens {
        if token(store, *id)?.paused {
            return Ok(Some(*id));
        }
    }
    Ok(None)
}

/// A withdrawal of `amount` to the wallet `to`, recorded in the journal: the books pay
/// `amount`, the recipient gets `amount - fee`, and `owner` gets `amount` back if the ledger
/// refuses it for sure. The tokens must already be off the books (out of a reserve or
/// debited from a balance).
#[allow(clippy::too_many_arguments)]
fn withdraw_to_wallet<S: Store>(
    ov: &mut Overlay<'_, S>,
    token: TokenId,
    to: Account,
    owner: Account,
    amount: u128,
    fee: u128,
    purpose: Purpose,
    now: u64,
) -> Result<Delivery, Unexpected> {
    let id = ov.alloc_transfer_id().map_err(Unexpected::Overlay)?;
    let amounts = PushAmounts { gross: amount, fee };
    let record = TransferRecord::push(id, token, to, Owner::Account(owner), amounts, purpose, now)
        .map_err(Unexpected::Journal)?;
    ov.set_transfer(id, Some(record));
    Ok(Delivery::Wallet {
        transfer: id,
        to,
        token,
        gross: amount,
        fee,
    })
}

/// Sends `amount` that sits in the DEX balance of `account` back to its wallet when it is
/// above the token's fee and neither withdrawals nor the token are paused; otherwise it stays
/// in the DEX balance. The wallet gets `amount - fee`.
fn send_back<S: Store>(
    ov: &mut Overlay<'_, S>,
    account: Account,
    token_id: TokenId,
    amount: u128,
    commit: Commit,
) -> Result<Delivery, Unexpected> {
    let info = token(ov, token_id)?;
    let withdrawals_paused = ov.config().paused.withdrawals;
    if amount <= info.fee || withdrawals_paused || info.paused {
        return Ok(Delivery::DexBalance {
            account,
            token: token_id,
            amount,
        });
    }
    ov.sub_balance(&account, token_id, amount)
        .map_err(Unexpected::Overlay)?;
    withdraw_to_wallet(
        ov,
        token_id,
        account,
        account,
        amount,
        info.fee,
        Purpose::Refund(commit.event),
        commit.now,
    )
}

/// The owner's principal for ownership checks.
fn owns(owner: &Account, caller: Principal) -> bool {
    owner.owner == caller
}
