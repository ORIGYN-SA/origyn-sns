//! The fields of each compared object as text: once from the rebuilt state, once from the
//! live answer, with the same names in the same order. Two objects are equal exactly when
//! their field texts are.

use candid::Principal;
use swapic_dex_api_canister::{
    ConfigView, LedgerKind as WireLedgerKind, OpenTransferStatus, PoolKey, PoolView, PositionView,
    TickView, TokenPauseBy as WirePauseBy, TokenView, TransferKind as WireTransferKind,
    TransferOwner, TransferPurpose, TransferView,
};
use swapic_dex_core::journal::{Owner, Purpose, TransferKind, TransferRecord, TransferState};
use swapic_dex_core::math::liquidity_amounts::get_amounts_for_liquidity;
use swapic_dex_core::math::safe_cast::to_u160;
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::position::{update as update_position, PositionError};
use swapic_dex_core::tick::{fee_growth_inside, max_liquidity_per_tick, FeeGrowth};
use swapic_dex_core::types::{
    Config, IdCounters, LedgerKind, Limits, PauseState, PoolId, PoolState, PositionId,
    PositionState, TickInfo, TokenInfo, TokenPauseBy,
};

use crate::render;

/// An object's fields: name and text.
pub type Fields = Vec<(&'static str, String)>;

const PAUSE_NAMES: [&str; 5] = [
    "paused.swaps",
    "paused.add_liquidity",
    "paused.remove_liquidity",
    "paused.deposits",
    "paused.withdrawals",
];

const LIMIT_NAMES: [&str; 11] = [
    "limits.max_swap_steps",
    "limits.max_quote_routes",
    "limits.max_quote_steps",
    "limits.max_page_size",
    "limits.max_events_per_page",
    "limits.max_in_flight_per_caller",
    "limits.max_in_flight_total",
    "limits.max_open_transfers_per_token",
    "limits.ledger_call_timeout_seconds",
    "limits.settle_interval_seconds",
    "limits.settle_batch",
];

pub fn version(major: u32, minor: u32, patch: u32) -> String {
    format!("{major}.{minor}.{patch}")
}

/// A fee tier as `fee/tick_spacing`.
pub fn fee_tier(fee: u32, tick_spacing: i32) -> String {
    format!("{fee}/{tick_spacing}")
}

fn pause_fields(values: [bool; 5]) -> Fields {
    PAUSE_NAMES
        .into_iter()
        .zip(values)
        .map(|(name, value)| (name, value.to_string()))
        .collect()
}

/// The eleven limits, in the order of the candid record.
pub fn limit_fields(values: [u32; 11]) -> Fields {
    LIMIT_NAMES
        .into_iter()
        .zip(values)
        .map(|(name, value)| (name, value.to_string()))
        .collect()
}

pub fn core_limits(limits: &Limits) -> [u32; 11] {
    [
        limits.max_swap_steps,
        limits.max_quote_routes,
        limits.max_quote_steps,
        limits.max_page_size,
        limits.max_events_per_page,
        limits.max_in_flight_per_caller,
        limits.max_in_flight_total,
        limits.max_open_transfers_per_token,
        limits.ledger_call_timeout_seconds,
        limits.settle_interval_seconds,
        limits.settle_batch,
    ]
}

pub fn wire_limits(limits: &swapic_dex_api_canister::Limits) -> [u32; 11] {
    [
        limits.max_swap_steps,
        limits.max_quote_routes,
        limits.max_quote_steps,
        limits.max_page_size,
        limits.max_events_per_page,
        limits.max_in_flight_per_caller,
        limits.max_in_flight_total,
        limits.max_open_transfers_per_token,
        limits.ledger_call_timeout_seconds,
        limits.settle_interval_seconds,
        limits.settle_batch,
    ]
}

fn core_pause(paused: &PauseState) -> [bool; 5] {
    [
        paused.swaps,
        paused.add_liquidity,
        paused.remove_liquidity,
        paused.deposits,
        paused.withdrawals,
    ]
}

/// The config `get_config` must show for the rebuilt state of a log of `event_count` events
/// with `open_transfers` open records.
pub fn config_rebuilt(
    config: &Config,
    counters: &IdCounters,
    event_count: u64,
    open_transfers: usize,
) -> Fields {
    let mut fields: Fields = vec![
        (
            "version",
            version(
                config.version.major,
                config.version.minor,
                config.version.patch,
            ),
        ),
        ("commit_hash", render::text(&config.commit_hash)),
        ("sns_governance", config.sns_governance.to_text()),
        ("guardians", render::principals(&config.guardians)),
    ];
    fields.extend(pause_fields(core_pause(&config.paused)));
    fields.push((
        "protocol_fee_divisor",
        config.protocol_fee_divisor.to_string(),
    ));
    fields.push((
        "fee_tiers",
        render::list(
            config
                .fee_tiers
                .iter()
                .map(|tier| fee_tier(tier.fee.pips(), tier.tick_spacing.get())),
        ),
    ));
    fields.extend(limit_fields(core_limits(&config.limits)));
    fields.push(("token_count", counters.next_token_id.0.to_string()));
    fields.push(("pool_count", counters.next_pool_id.0.to_string()));
    fields.push(("event_count", event_count.to_string()));
    fields.push(("open_transfers", open_transfers.to_string()));
    fields
}

pub fn config_live(view: &ConfigView) -> Fields {
    let paused = &view.paused;
    let mut fields: Fields = vec![
        (
            "version",
            version(view.version.major, view.version.minor, view.version.patch),
        ),
        ("commit_hash", render::text(&view.commit_hash)),
        ("sns_governance", view.sns_governance.to_text()),
        ("guardians", render::principals(&view.guardians)),
    ];
    fields.extend(pause_fields([
        paused.swaps,
        paused.add_liquidity,
        paused.remove_liquidity,
        paused.deposits,
        paused.withdrawals,
    ]));
    fields.push((
        "protocol_fee_divisor",
        view.protocol_fee_divisor.to_string(),
    ));
    fields.push((
        "fee_tiers",
        render::list(
            view.fee_tiers
                .iter()
                .map(|tier| fee_tier(tier.fee, tier.tick_spacing)),
        ),
    ));
    fields.extend(limit_fields(wire_limits(&view.limits)));
    fields.push(("token_count", view.token_count.to_string()));
    fields.push(("pool_count", view.pool_count.to_string()));
    fields.push(("event_count", view.event_count.to_string()));
    fields.push(("open_transfers", view.open_transfers.to_string()));
    fields
}

fn ledger_kind(kind: LedgerKind) -> String {
    match kind {
        LedgerKind::Dfinity => "Dfinity",
        LedgerKind::Other => "Other",
    }
    .to_owned()
}

fn wire_ledger_kind(kind: &WireLedgerKind) -> String {
    match kind {
        WireLedgerKind::Dfinity => "Dfinity",
        WireLedgerKind::Other => "Other",
    }
    .to_owned()
}

fn pause_by(by: TokenPauseBy) -> String {
    match by {
        TokenPauseBy::Sns => "Sns".to_owned(),
        TokenPauseBy::Guardian => "Guardian".to_owned(),
        TokenPauseBy::Dex { transfer } => format!("Dex (transfer {})", transfer.0),
    }
}

fn wire_pause_by(by: &WirePauseBy) -> String {
    match by {
        WirePauseBy::Sns => "Sns".to_owned(),
        WirePauseBy::Guardian => "Guardian".to_owned(),
        WirePauseBy::Dex { transfer } => format!("Dex (transfer {transfer})"),
    }
}

pub fn token_rebuilt(info: &TokenInfo, protocol_fees: u128) -> Fields {
    vec![
        ("symbol", render::text(&info.symbol)),
        ("decimals", info.decimals.to_string()),
        ("fee", info.fee.to_string()),
        (
            "minting_account",
            render::option(info.minting_account.as_ref(), render::core_account),
        ),
        ("protocol_fees", protocol_fees.to_string()),
        ("approved_event", info.approved_event.0.to_string()),
        ("paused", info.paused.to_string()),
        ("paused_by", render::option(info.paused_by, pause_by)),
        ("ledger_kind", ledger_kind(info.ledger_kind)),
        (
            "ledger_module_hash",
            render::option(info.ledger_module_hash, hex::encode),
        ),
        (
            "ledger_controllers",
            render::principals(&info.ledger_controllers),
        ),
    ]
}

pub fn token_live(view: &TokenView) -> Fields {
    vec![
        ("symbol", render::text(&view.symbol)),
        ("decimals", view.decimals.to_string()),
        ("fee", render::nat(&view.fee)),
        (
            "minting_account",
            render::option(view.minting_account.as_ref(), render::wire_account),
        ),
        ("protocol_fees", render::nat(&view.protocol_fees)),
        ("approved_event", view.approved_event.to_string()),
        ("paused", view.paused.to_string()),
        (
            "paused_by",
            render::option(view.paused_by.as_ref(), wire_pause_by),
        ),
        ("ledger_kind", wire_ledger_kind(&view.ledger_kind)),
        (
            "ledger_module_hash",
            render::option(view.ledger_module_hash.as_ref(), hex::encode),
        ),
        (
            "ledger_controllers",
            render::principals(&view.ledger_controllers),
        ),
    ]
}

pub fn tick_rebuilt(info: &TickInfo) -> Fields {
    vec![
        ("liquidity_gross", info.liquidity_gross.to_string()),
        ("liquidity_net", info.liquidity_net.to_string()),
        (
            "fee_growth_outside0_x128",
            info.fee_growth_outside0_x128.to_string(),
        ),
        (
            "fee_growth_outside1_x128",
            info.fee_growth_outside1_x128.to_string(),
        ),
    ]
}

pub fn tick_live(view: &TickView) -> Fields {
    vec![
        ("liquidity_gross", render::nat(&view.liquidity_gross)),
        ("liquidity_net", render::int(&view.liquidity_net)),
        (
            "fee_growth_outside0_x128",
            render::nat(&view.fee_growth_outside0_x128),
        ),
        (
            "fee_growth_outside1_x128",
            render::nat(&view.fee_growth_outside1_x128),
        ),
    ]
}

/// A pool key as text: its two ledgers and its fee in pips.
pub fn pool_key(key: &PoolKey) -> String {
    format!("{} {} {}", key.token0, key.token1, key.fee)
}

/// The fields `get_pool` and `get_pools` must show for pool `id`, whose tokens' ledgers make
/// `key`. Every pool has them: the liquidity cap fails only for a tick spacing the event
/// decoder refuses, and then its field says so and differs from any live answer.
pub fn pool_rebuilt(id: PoolId, pool: &PoolState, key: &PoolKey) -> Fields {
    let spacing = pool.tick_spacing.get();
    let max_liquidity = max_liquidity_per_tick(spacing).map_or_else(
        |error| format!("could not compute: {error:?}"),
        |max| max.to_string(),
    );
    vec![
        ("pool_id", id.0.to_string()),
        ("pool", pool_key(key)),
        ("tick_spacing", spacing.to_string()),
        ("sqrt_price_x96", pool.sqrt_price_x96.to_string()),
        ("tick", pool.tick.to_string()),
        ("liquidity", pool.liquidity.to_string()),
        (
            "fee_growth_global0_x128",
            pool.fee_growth_global0_x128.to_string(),
        ),
        (
            "fee_growth_global1_x128",
            pool.fee_growth_global1_x128.to_string(),
        ),
        ("reserve0", pool.reserve0.to_string()),
        ("reserve1", pool.reserve1.to_string()),
        ("max_liquidity_per_tick", max_liquidity),
        ("created_event", pool.created_event.0.to_string()),
    ]
}

pub fn pool_live(view: &PoolView) -> Fields {
    vec![
        ("pool_id", view.pool_id.to_string()),
        ("pool", pool_key(&view.pool)),
        ("tick_spacing", view.tick_spacing.to_string()),
        ("sqrt_price_x96", render::nat(&view.sqrt_price_x96)),
        ("tick", view.tick.to_string()),
        ("liquidity", render::nat(&view.liquidity)),
        (
            "fee_growth_global0_x128",
            render::nat(&view.fee_growth_global0_x128),
        ),
        (
            "fee_growth_global1_x128",
            render::nat(&view.fee_growth_global1_x128),
        ),
        ("reserve0", render::nat(&view.reserve0)),
        ("reserve1", render::nat(&view.reserve1)),
        (
            "max_liquidity_per_tick",
            render::nat(&view.max_liquidity_per_tick),
        ),
        ("created_event", view.created_event.to_string()),
    ]
}

/// The fields `get_position` and `get_positions` must show for position `id` in `pool`,
/// whose tokens' ledgers make `key`, with `lower` and `upper` its two tick rows. The DEX
/// computes two of them now, and so does this: the unclaimed fees are the stored ones plus
/// what the position earned since its last update (Uniswap's `PositionValue.fees`), and the
/// amounts are what its liquidity holds at the pool's current price
/// (`PositionValue.principal`). When that math fails, which the engine never allows, the
/// error says which part could not be computed.
pub fn position_rebuilt(
    id: PositionId,
    position: &PositionState,
    pool: &PoolState,
    key: &PoolKey,
    (lower, upper): (Option<&TickInfo>, Option<&TickInfo>),
) -> Result<Fields, String> {
    let (tick_lower, tick_upper) = (position.tick_lower, position.tick_upper);
    let global = FeeGrowth {
        token0: pool.fee_growth_global0_x128,
        token1: pool.fee_growth_global1_x128,
    };
    let inside = fee_growth_inside(lower, upper, tick_lower, tick_upper, pool.tick, global);
    let owed = match update_position(position, 0, inside) {
        Ok((updated, _)) => updated,
        // Without liquidity it earns nothing.
        Err(PositionError::EmptyPosition) => *position,
        Err(error) => return Err(format!("its fees owed: {error:?}")),
    };
    let amounts = |error: String| format!("its amounts: {error}");
    let price = to_u160(pool.sqrt_price_x96)
        .map_err(|error| amounts(format!("the pool's price: {error:?}")))?;
    let at_tick = |tick: i32| {
        get_sqrt_price_at_tick(tick).map_err(|error| amounts(format!("tick {tick}: {error:?}")))
    };
    let (amount0, amount1) = get_amounts_for_liquidity(
        price,
        at_tick(tick_lower)?,
        at_tick(tick_upper)?,
        position.liquidity,
    )
    .map_err(|error| amounts(format!("{error:?}")))?;
    Ok(vec![
        ("position_id", id.0.to_string()),
        ("owner", render::core_account(&position.owner)),
        ("pool", pool_key(key)),
        ("tick_lower", tick_lower.to_string()),
        ("tick_upper", tick_upper.to_string()),
        ("liquidity", position.liquidity.to_string()),
        (
            "fee_growth_inside0_last_x128",
            position.fee_growth_inside0_last_x128.to_string(),
        ),
        (
            "fee_growth_inside1_last_x128",
            position.fee_growth_inside1_last_x128.to_string(),
        ),
        ("tokens_owed0", owed.tokens_owed0.to_string()),
        ("tokens_owed1", owed.tokens_owed1.to_string()),
        ("amount0", amount0.to_string()),
        ("amount1", amount1.to_string()),
    ])
}

pub fn position_live(view: &PositionView) -> Fields {
    vec![
        ("position_id", view.position_id.to_string()),
        ("owner", render::wire_account(&view.owner)),
        ("pool", pool_key(&view.pool)),
        ("tick_lower", view.tick_lower.to_string()),
        ("tick_upper", view.tick_upper.to_string()),
        ("liquidity", render::nat(&view.liquidity)),
        (
            "fee_growth_inside0_last_x128",
            render::nat(&view.fee_growth_inside0_last_x128),
        ),
        (
            "fee_growth_inside1_last_x128",
            render::nat(&view.fee_growth_inside1_last_x128),
        ),
        ("tokens_owed0", render::nat(&view.tokens_owed0)),
        ("tokens_owed1", render::nat(&view.tokens_owed1)),
        ("amount0", render::nat(&view.amount0)),
        ("amount1", render::nat(&view.amount1)),
    ]
}

fn purpose(purpose: Purpose) -> String {
    match purpose {
        Purpose::Deposit => "Deposit",
        Purpose::Withdraw => "Withdraw",
        Purpose::Swap => "Swap",
        Purpose::AddLiquidity => "AddLiquidity",
        Purpose::RemoveLiquidity => "RemoveLiquidity",
        Purpose::CollectFees => "CollectFees",
        Purpose::Refund => "Refund",
        Purpose::ProtocolFees => "ProtocolFees",
    }
    .to_owned()
}

fn wire_purpose(purpose: &TransferPurpose) -> String {
    match purpose {
        TransferPurpose::Deposit => "Deposit",
        TransferPurpose::Withdraw => "Withdraw",
        TransferPurpose::Swap => "Swap",
        TransferPurpose::AddLiquidity => "AddLiquidity",
        TransferPurpose::RemoveLiquidity => "RemoveLiquidity",
        TransferPurpose::CollectFees => "CollectFees",
        TransferPurpose::Refund => "Refund",
        TransferPurpose::ProtocolFees => "ProtocolFees",
    }
    .to_owned()
}

/// A record's state as `get_transfer` names it: a lost answer shows as Pending.
fn status(state: TransferState) -> String {
    match state {
        TransferState::InFlight { since } => format!("InFlight since {since}"),
        TransferState::Unknown { since } => format!("Pending since {since}"),
        TransferState::Stuck { since } => format!("Stuck since {since}"),
    }
}

fn wire_status(status: &OpenTransferStatus) -> String {
    match status {
        OpenTransferStatus::InFlight { since } => format!("InFlight since {since}"),
        OpenTransferStatus::Pending { since } => format!("Pending since {since}"),
        OpenTransferStatus::Stuck { since } => format!("Stuck since {since}"),
    }
}

/// The fields of an open transfer record whose token's ledger is `ledger` (as text: a
/// record whose token has no row shows that instead).
pub fn transfer_rebuilt(record: &TransferRecord, ledger: Option<Principal>) -> Fields {
    vec![
        ("token", render::option(ledger, |ledger| ledger.to_text())),
        (
            "kind",
            match &record.kind {
                TransferKind::Deposit { from } => {
                    format!("deposit from {}", render::core_account(from))
                }
                TransferKind::Withdrawal { to } => {
                    format!("withdrawal to {}", render::core_account(to))
                }
            },
        ),
        (
            "owner",
            match &record.owner {
                Owner::Account(account) => render::core_account(account),
                Owner::Protocol => "protocol".to_owned(),
            },
        ),
        ("amount", record.amount.to_string()),
        ("fee", render::option(record.fee, |fee| fee.to_string())),
        ("memo", hex::encode(record.memo)),
        ("created_at_time", record.created_at_time.to_string()),
        ("purpose", purpose(record.purpose)),
        ("event_id", record.event.0.to_string()),
        ("status", status(record.state)),
        ("attempts", record.attempts.to_string()),
        (
            "last_error",
            render::option(record.last_error.as_ref(), |text| {
                render::text(text.as_str())
            }),
        ),
    ]
}

pub fn transfer_live(view: &TransferView) -> Fields {
    vec![
        ("token", view.token.to_text()),
        (
            "kind",
            match &view.kind {
                WireTransferKind::Deposit { from } => {
                    format!("deposit from {}", render::wire_account(from))
                }
                WireTransferKind::Withdrawal { to } => {
                    format!("withdrawal to {}", render::wire_account(to))
                }
            },
        ),
        (
            "owner",
            match &view.owner {
                TransferOwner::Account(account) => render::wire_account(account),
                TransferOwner::Protocol => "protocol".to_owned(),
            },
        ),
        ("amount", render::nat(&view.amount)),
        ("fee", render::option(view.fee.as_ref(), render::nat)),
        ("memo", hex::encode(&view.memo)),
        ("created_at_time", view.created_at_time.to_string()),
        ("purpose", wire_purpose(&view.purpose)),
        ("event_id", view.event_id.to_string()),
        ("status", wire_status(&view.status)),
        ("attempts", view.attempts.to_string()),
        (
            "last_error",
            render::option(view.last_error.as_deref(), render::text),
        ),
    ]
}
