use candid::CandidType;
use serde::Deserialize;

/// Caps on the work one call may do. The SNS changes them within ceilings fixed in code.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Swap loop passes for one swap call, all hops together.
    pub max_swap_steps: u32,
    /// Routes in one `quote_many` call.
    pub max_quote_routes: u32,
    /// Swap loop passes shared by one `quote_many` call.
    pub max_quote_steps: u32,
    pub max_page_size: u32,
    pub max_events_per_page: u32,
    pub max_in_flight_per_caller: u32,
    pub max_in_flight_total: u32,
    /// Open journal records of one token before new transfers of it are refused.
    pub max_open_transfers_per_token: u32,
    pub ledger_call_timeout_seconds: u32,
    pub settle_interval_seconds: u32,
    pub settle_batch: u32,
}

/// A change of limits: each field that is set replaces the current value.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LimitsUpdate {
    pub max_swap_steps: Option<u32>,
    pub max_quote_routes: Option<u32>,
    pub max_quote_steps: Option<u32>,
    pub max_page_size: Option<u32>,
    pub max_events_per_page: Option<u32>,
    pub max_in_flight_per_caller: Option<u32>,
    pub max_in_flight_total: Option<u32>,
    pub max_open_transfers_per_token: Option<u32>,
    pub ledger_call_timeout_seconds: Option<u32>,
    pub settle_interval_seconds: Option<u32>,
    pub settle_batch: Option<u32>,
}
