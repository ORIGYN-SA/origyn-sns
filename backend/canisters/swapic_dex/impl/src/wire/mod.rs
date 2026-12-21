//! Conversions between the public candid types and core's domain types. A wire value becomes
//! a domain value once, at the endpoint, with a typed error; stored values become views here.

mod events;
mod results;

use alloy_primitives::U256;
use candid::{Int, Nat};
use swapic_dex_api_canister as api;
use swapic_dex_core::journal::Purpose;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{
    Account, AccountError, BuildVersion, Fee, FeeTier, LedgerKind, Limits, PauseState, PauseSwitch,
    PoolKey, TickSpacing,
};

pub use events::{event_kind_view, hop_results, token_pause_by};
pub use results::{
    create_pool_failure, internal_error, liquidity_failure, pool_key_failure, route_error,
    swap_failure,
};

/// `value` as a candid `nat`.
pub fn nat_from_u128(value: u128) -> Nat {
    Nat::from(value)
}

/// `value` as a candid `nat`.
pub fn nat_from_u256(value: U256) -> Nat {
    let [l0, l1, l2, l3] = *value.as_limbs();
    let high = (u128::from(l3) << 64) | u128::from(l2);
    let low = (u128::from(l1) << 64) | u128::from(l0);
    let two_pow_128 = Nat::from(u128::MAX) + Nat::from(1u8);
    Nat::from(high) * two_pow_128 + Nat::from(low)
}

/// `value` as a candid `int`.
pub fn int_from_i128(value: i128) -> Int {
    Int::from(value)
}

/// `value` as a u128, or `None` when it does not fit.
pub fn u128_from_nat(value: &Nat) -> Option<u128> {
    u128::try_from(&value.0).ok()
}

pub fn build_version_to_wire(version: BuildVersion) -> bity_ic_types::BuildVersion {
    bity_ic_types::BuildVersion {
        major: version.major,
        minor: version.minor,
        patch: version.patch,
    }
}

pub fn build_version_from_wire(version: &bity_ic_types::BuildVersion) -> BuildVersion {
    BuildVersion {
        major: version.major,
        minor: version.minor,
        patch: version.patch,
    }
}

pub fn account_to_wire(account: &Account) -> api::Account {
    api::Account {
        owner: account.owner,
        subaccount: account.wire_subaccount().map(|bytes| bytes.to_vec()),
    }
}

/// The account a wire account names; its subaccount must have 32 bytes.
pub fn account_from_wire(account: &api::Account) -> Result<Account, AccountError> {
    Account::from_wire(account.owner, account.subaccount.as_deref())
}

pub fn pause_state_to_wire(paused: PauseState) -> api::PauseState {
    api::PauseState {
        swaps: paused.swaps,
        add_liquidity: paused.add_liquidity,
        remove_liquidity: paused.remove_liquidity,
        deposits: paused.deposits,
        withdrawals: paused.withdrawals,
    }
}

pub fn pause_switch_to_wire(switch: PauseSwitch) -> api::PauseSwitch {
    match switch {
        PauseSwitch::Swaps => api::PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity => api::PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity => api::PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits => api::PauseSwitch::Deposits,
        PauseSwitch::Withdrawals => api::PauseSwitch::Withdrawals,
    }
}

pub fn pause_switch_from_wire(switch: api::PauseSwitch) -> PauseSwitch {
    match switch {
        api::PauseSwitch::Swaps => PauseSwitch::Swaps,
        api::PauseSwitch::AddLiquidity => PauseSwitch::AddLiquidity,
        api::PauseSwitch::RemoveLiquidity => PauseSwitch::RemoveLiquidity,
        api::PauseSwitch::Deposits => PauseSwitch::Deposits,
        api::PauseSwitch::Withdrawals => PauseSwitch::Withdrawals,
    }
}

pub fn purpose_to_wire(purpose: Purpose) -> api::TransferPurpose {
    match purpose {
        Purpose::Deposit => api::TransferPurpose::Deposit,
        Purpose::Withdraw => api::TransferPurpose::Withdraw,
        Purpose::Swap => api::TransferPurpose::Swap,
        Purpose::AddLiquidity => api::TransferPurpose::AddLiquidity,
        Purpose::RemoveLiquidity => api::TransferPurpose::RemoveLiquidity,
        Purpose::CollectFees => api::TransferPurpose::CollectFees,
        Purpose::Refund => api::TransferPurpose::Refund,
        Purpose::ProtocolFees => api::TransferPurpose::ProtocolFees,
    }
}

pub fn ledger_kind_to_wire(kind: LedgerKind) -> api::LedgerKind {
    match kind {
        LedgerKind::Dfinity => api::LedgerKind::Dfinity,
        LedgerKind::Other => api::LedgerKind::Other,
    }
}

pub fn ledger_kind_from_wire(kind: api::LedgerKind) -> LedgerKind {
    match kind {
        api::LedgerKind::Dfinity => LedgerKind::Dfinity,
        api::LedgerKind::Other => LedgerKind::Other,
    }
}

pub fn fee_tier_to_wire(tier: FeeTier) -> api::FeeTier {
    api::FeeTier {
        fee: tier.fee.pips(),
        tick_spacing: tier.tick_spacing.get(),
    }
}

/// Why a wire fee tier is not a valid tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeTierError {
    /// The fee is 1,000,000 pips or more.
    Fee { pips: u32 },
    /// The tick spacing is outside 1 to 16,383.
    TickSpacing { spacing: i32 },
}

pub fn fee_tier_from_wire(tier: &api::FeeTier) -> Result<FeeTier, FeeTierError> {
    Ok(FeeTier {
        fee: Fee::new(tier.fee).map_err(|e| FeeTierError::Fee { pips: e.pips })?,
        tick_spacing: TickSpacing::new(tier.tick_spacing)
            .map_err(|e| FeeTierError::TickSpacing { spacing: e.spacing })?,
    })
}

pub fn limits_to_wire(limits: Limits) -> api::Limits {
    api::Limits {
        max_swap_steps: limits.max_swap_steps,
        max_quote_routes: limits.max_quote_routes,
        max_quote_steps: limits.max_quote_steps,
        max_page_size: limits.max_page_size,
        max_events_per_page: limits.max_events_per_page,
        max_in_flight_per_caller: limits.max_in_flight_per_caller,
        max_in_flight_total: limits.max_in_flight_total,
        max_open_transfers_per_token: limits.max_open_transfers_per_token,
        ledger_call_timeout_seconds: limits.ledger_call_timeout_seconds,
        settle_interval_seconds: limits.settle_interval_seconds,
        settle_batch: limits.settle_batch,
    }
}

/// The limits a wire value names; `state::config::check_limits` checks their ranges.
pub fn limits_from_wire(limits: &api::Limits) -> Limits {
    Limits {
        max_swap_steps: limits.max_swap_steps,
        max_quote_routes: limits.max_quote_routes,
        max_quote_steps: limits.max_quote_steps,
        max_page_size: limits.max_page_size,
        max_events_per_page: limits.max_events_per_page,
        max_in_flight_per_caller: limits.max_in_flight_per_caller,
        max_in_flight_total: limits.max_in_flight_total,
        max_open_transfers_per_token: limits.max_open_transfers_per_token,
        ledger_call_timeout_seconds: limits.ledger_call_timeout_seconds,
        settle_interval_seconds: limits.settle_interval_seconds,
        settle_batch: limits.settle_batch,
    }
}

/// The wire key of a stored pool key: token ids become their ledgers. `None` when a token
/// row is missing, which `apply` never allows.
pub fn pool_key_to_wire(key: &PoolKey, store: &impl Store) -> Option<api::PoolKey> {
    Some(api::PoolKey {
        token0: store.token(key.token0)?.ledger,
        token1: store.token(key.token1)?.ledger,
        fee: key.fee.pips(),
    })
}

/// The stored key a wire pool key names: both ledgers approved, in canonical order, with a
/// valid fee. `None` when no pool can have this key.
pub fn pool_key_from_wire(key: &api::PoolKey, store: &impl Store) -> Option<PoolKey> {
    let token0 = store.token_by_ledger(&key.token0)?;
    let token1 = store.token_by_ledger(&key.token1)?;
    let fee = Fee::new(key.fee).ok()?;
    PoolKey::new((token0, key.token0), (token1, key.token1), fee).ok()
}

#[cfg(test)]
mod tests;
