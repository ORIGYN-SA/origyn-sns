//! What the read endpoints return, built from the stored state. Every listing walks one key
//! range of one map and stops at its page limit.

use candid::ser::ValueSerializer;
use candid::{CandidType, Principal};
use ic_stable_structures::Memory;
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    ConfigView, EventView, GetEventBytesResult, GetEventsArgs, GetEventsResult, OpenTransferStatus,
    PoolView, TickView, TokenView, TransferKind as WireTransferKind, TransferOwner, TransferView,
};
use swapic_dex_core::events;
use swapic_dex_core::journal::{Owner, TransferKind, TransferRecord, TransferState};
use swapic_dex_core::store::Store;
use swapic_dex_core::tick::max_liquidity_per_tick;
use swapic_dex_core::types::{
    Account, EventId, PoolId, PoolState, TickInfo, TokenInfo, TransferId,
};

use crate::env::Env;
use crate::event_log::PAGE_BYTE_CAP;
use crate::state::config::DEFAULT_PAGE_LIMIT;
use crate::state::State;
use crate::wire::{
    account_to_wire, build_version_to_wire, event_kind_view, fee_tier_to_wire, int_from_i128,
    ledger_kind_to_wire, limits_to_wire, nat_from_u128, nat_from_u256, pause_state_to_wire,
    pool_key_from_wire, pool_key_to_wire, purpose_to_wire, token_pause_by,
};

/// The rows a listing returns: `requested`, or 100 when it names none, never more than
/// `max_page_size`.
pub fn page_limit(requested: Option<u32>, max_page_size: u32) -> usize {
    let limit = requested.unwrap_or(DEFAULT_PAGE_LIMIT).min(max_page_size);
    usize::try_from(limit).unwrap_or(usize::MAX)
}

pub fn config_view<M: Memory>(state: &State<M>) -> ConfigView {
    let config = state.store.config();
    let counters = state.store.counters();
    ConfigView {
        version: build_version_to_wire(config.version),
        commit_hash: config.commit_hash,
        sns_governance: config.sns_governance,
        guardians: config.guardians,
        paused: pause_state_to_wire(config.paused),
        protocol_fee_divisor: config.protocol_fee_divisor,
        fee_tiers: config.fee_tiers.into_iter().map(fee_tier_to_wire).collect(),
        limits: limits_to_wire(config.limits),
        token_count: counters.next_token_id.0,
        pool_count: counters.next_pool_id.0,
        event_count: state.log.len(),
        open_transfers: state.store.transfer_count(),
    }
}

pub fn token_view(token: TokenInfo, protocol_fees: u128) -> TokenView {
    TokenView {
        ledger: token.ledger,
        symbol: token.symbol,
        decimals: token.decimals,
        fee: nat_from_u128(token.fee),
        minting_account: token.minting_account.as_ref().map(account_to_wire),
        protocol_fees: nat_from_u128(protocol_fees),
        approved_event: token.approved_event.0,
        paused: token.paused,
        paused_by: token.paused_by.map(token_pause_by),
        ledger_kind: ledger_kind_to_wire(token.ledger_kind),
        ledger_module_hash: token.ledger_module_hash.map(|hash| hash.to_vec()),
        ledger_controllers: token.ledger_controllers,
    }
}

/// Approved tokens in ledger order.
pub fn tokens_page<M: Memory>(state: &State<M>, args: &GetTokensArgs) -> Vec<TokenView> {
    let store = &state.store;
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    store
        .tokens_after(args.start_after.as_ref(), limit)
        .into_iter()
        .map(|(id, token)| token_view(token, store.protocol_fees(id)))
        .collect()
}

pub fn tick_view(tick: i32, info: TickInfo) -> TickView {
    TickView {
        tick,
        liquidity_gross: nat_from_u128(info.liquidity_gross),
        liquidity_net: int_from_i128(info.liquidity_net),
        fee_growth_outside0_x128: nat_from_u256(info.fee_growth_outside0_x128),
        fee_growth_outside1_x128: nat_from_u256(info.fee_growth_outside1_x128),
    }
}

/// The public view of pool `id` as `pool` holds it, or `None` when a token row it names is
/// missing.
pub fn pool_view(id: PoolId, pool: &PoolState, store: &impl Store) -> Option<PoolView> {
    let spacing = pool.tick_spacing.get();
    Some(PoolView {
        pool_id: id.0,
        pool: pool_key_to_wire(&pool.key(), store)?,
        tick_spacing: spacing,
        sqrt_price_x96: nat_from_u256(pool.sqrt_price_x96),
        tick: pool.tick,
        liquidity: nat_from_u128(pool.liquidity),
        fee_growth_global0_x128: nat_from_u256(pool.fee_growth_global0_x128),
        fee_growth_global1_x128: nat_from_u256(pool.fee_growth_global1_x128),
        reserve0: nat_from_u128(pool.reserve0),
        reserve1: nat_from_u128(pool.reserve1),
        max_liquidity_per_tick: nat_from_u128(max_liquidity_per_tick(spacing).ok()?),
        created_event: pool.created_event.0,
    })
}

/// The initialized ticks of one pool, lowest first; empty when there is no such pool.
pub fn ticks_page<M: Memory>(state: &State<M>, args: &GetTicksArgs) -> Vec<TickView> {
    let store = &state.store;
    let Some(pool) = pool_key_from_wire(&args.pool, store).and_then(|key| store.pool_by_key(&key))
    else {
        return Vec::new();
    };
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    store
        .ticks_after(pool, args.start_after, limit)
        .into_iter()
        .map(|(tick, info)| tick_view(tick, info))
        .collect()
}

/// The DEX balances of one principal's accounts: by subaccount, then by token id. A cursor
/// that names no valid subaccount or no approved token ends the listing.
pub fn balances_page<M: Memory>(state: &State<M>, args: &GetBalancesArgs) -> Vec<BalanceView> {
    let store = &state.store;
    let start_after = match &args.start_after {
        None => None,
        Some(cursor) => {
            let account = Account::from_wire(args.owner, cursor.subaccount.as_deref());
            match (account, store.token_by_ledger(&cursor.token)) {
                (Ok(account), Some(token)) => Some((account, token)),
                _ => return Vec::new(),
            }
        }
    };
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    store
        .balances_after(
            &args.owner,
            start_after
                .as_ref()
                .map(|(account, token)| (account, *token)),
            limit,
        )
        .into_iter()
        .filter_map(|(account, token, amount)| {
            Some(BalanceView {
                account: account_to_wire(&account),
                token: store.token(token)?.ledger,
                amount: nat_from_u128(amount),
            })
        })
        .collect()
}

/// The view of an open transfer record. `None` when its token has no row, which `apply`
/// never allows.
pub fn transfer_view(record: &TransferRecord, store: &impl Store) -> Option<TransferView> {
    Some(TransferView {
        id: record.id.0,
        token: store.token(record.token)?.ledger,
        kind: match &record.kind {
            TransferKind::Deposit { from } => WireTransferKind::Deposit {
                from: account_to_wire(from),
            },
            TransferKind::Withdrawal { to } => WireTransferKind::Withdrawal {
                to: account_to_wire(to),
            },
        },
        owner: match &record.owner {
            Owner::Account(account) => TransferOwner::Account(account_to_wire(account)),
            Owner::Protocol => TransferOwner::Protocol,
        },
        amount: nat_from_u128(record.amount),
        fee: record.fee.map(nat_from_u128),
        memo: record.memo.to_vec(),
        created_at_time: record.created_at_time,
        purpose: purpose_to_wire(record.purpose),
        event_id: record.event.0,
        status: match record.state {
            TransferState::InFlight { since } => OpenTransferStatus::InFlight { since },
            TransferState::Unknown { since } => OpenTransferStatus::Pending { since },
            TransferState::Stuck { since } => OpenTransferStatus::Stuck { since },
        },
        attempts: record.attempts,
        last_error: record
            .last_error
            .as_ref()
            .map(|text| text.as_str().to_owned()),
    })
}

/// One open transfer.
pub fn transfer<M: Memory>(state: &State<M>, id: u64) -> Option<TransferView> {
    let store = &state.store;
    transfer_view(&store.transfer(TransferId(id))?, store)
}

/// Open transfers in id order: all of them, or those whose books belong to one principal.
pub fn transfers_page<M: Memory>(state: &State<M>, args: &GetTransfersArgs) -> Vec<TransferView> {
    let store = &state.store;
    let limit = page_limit(args.limit, store.config().limits.max_page_size);
    let start_after = args.start_after.map(TransferId);
    let records = match &args.owner {
        None => store.transfers_after(start_after, limit),
        Some(owner) => owned_transfers(state, owner, start_after, limit),
    };
    records
        .iter()
        .filter_map(|record| transfer_view(record, store))
        .collect()
}

/// The open transfers of one principal's accounts after `start_after`, in id order. A
/// principal's records are few (in-flight caps and the per-token cap bound them), so they
/// are gathered from the owner index and sorted.
fn owned_transfers<M: Memory>(
    state: &State<M>,
    owner: &Principal,
    start_after: Option<TransferId>,
    limit: usize,
) -> Vec<TransferRecord> {
    let mut ids: Vec<TransferId> = state
        .store
        .transfer_ids_of(owner)
        .into_iter()
        .filter(|id| start_after.is_none_or(|after| *id > after))
        .collect();
    ids.sort_unstable();
    ids.into_iter()
        .take(limit)
        .filter_map(|id| state.store.transfer(id))
        .collect()
}

/// The number of events a page may hold: `requested`, never more than
/// `max_events_per_page`.
fn events_limit(requested: u32, max_events_per_page: u32) -> usize {
    usize::try_from(requested.min(max_events_per_page)).unwrap_or(usize::MAX)
}

/// Decoded events, at most `PAGE_BYTE_CAP` candid bytes of them (the first one whatever its
/// size). An event whose kind this version cannot decode shows its kind as `None`; one whose
/// envelope does not decode also shows time 0 and the anonymous caller.
pub fn events_page<M: Memory>(state: &State<M>, args: &GetEventsArgs) -> GetEventsResult {
    events_page_within(state, args, PAGE_BYTE_CAP)
}

/// `events_page` with `byte_cap` in place of `PAGE_BYTE_CAP`. A view can be larger than the
/// event it shows (a transfer number takes one byte stored and eight in candid), so the cap
/// applies to the stored bytes and again to the views.
fn events_page_within<M: Memory>(
    state: &State<M>,
    args: &GetEventsArgs,
    byte_cap: usize,
) -> GetEventsResult {
    let store = &state.store;
    let limit = events_limit(args.length, store.config().limits.max_events_per_page);
    let mut events = Vec::new();
    let mut size = 0usize;
    for (id, bytes) in state.log.page(args.start, limit, byte_cap) {
        let view = event_view(id, &bytes, store);
        size = size.saturating_add(candid_size(&view));
        if size > byte_cap && !events.is_empty() {
            break;
        }
        events.push(view);
    }
    GetEventsResult {
        events,
        log_length: state.log.len(),
    }
}

/// The view of the event stored as `bytes`.
pub fn event_view(id: EventId, bytes: &[u8], store: &impl Store) -> EventView {
    match events::decode_summary(bytes) {
        Ok(summary) => EventView {
            id: id.0,
            time: summary.time,
            caller: summary.caller,
            kind: summary.kind.and_then(|kind| event_kind_view(&kind, store)),
        },
        Err(_) => EventView {
            id: id.0,
            time: 0,
            caller: Principal::anonymous(),
            kind: None,
        },
    }
}

/// The bytes `value` takes in a candid reply, its type table aside.
pub fn candid_size(value: &impl CandidType) -> usize {
    let mut serializer = ValueSerializer::new();
    value
        .idl_serialize(&mut serializer)
        .map_or(usize::MAX, |()| serializer.get_result().len())
}

/// Stored events as they are, with the tip hash and, in a query, the IC certificate over it.
pub fn event_bytes_page<M: Memory>(
    state: &State<M>,
    env: &impl Env,
    args: &GetEventsArgs,
) -> GetEventBytesResult {
    let limit = events_limit(args.length, state.store.config().limits.max_events_per_page);
    GetEventBytesResult {
        start: args.start,
        blocks: state
            .log
            .page(args.start, limit, PAGE_BYTE_CAP)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect(),
        log_length: state.log.len(),
        tip_hash: state.store.tip().to_vec(),
        certificate: env.data_certificate(),
    }
}

mod positions;

pub use positions::*;

#[cfg(test)]
mod tests;
