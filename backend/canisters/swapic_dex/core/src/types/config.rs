use candid::Principal;
use minicbor::{Decode, Encode};

use super::{cbor, Fee, TickSpacing};

/// The version of the canister build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct BuildVersion {
    #[n(0)]
    pub major: u32,
    #[n(1)]
    pub minor: u32,
    #[n(2)]
    pub patch: u32,
}

/// A fee tier pools can be created on: the fee and the tick spacing that goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct FeeTier {
    #[n(0)]
    pub fee: Fee,
    #[n(1)]
    pub tick_spacing: TickSpacing,
}

/// Caps on the work one call may do. The SNS sets them; the canister checks their ceilings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Limits {
    /// Swap loop passes for one swap call, all hops together.
    #[n(0)]
    pub max_swap_steps: u32,
    /// Routes in one `quote_many` call.
    #[n(1)]
    pub max_quote_routes: u32,
    /// Swap loop passes shared by one `quote_many` call.
    #[n(2)]
    pub max_quote_steps: u32,
    #[n(3)]
    pub max_page_size: u32,
    #[n(4)]
    pub max_events_per_page: u32,
    #[n(5)]
    pub max_in_flight_per_caller: u32,
    #[n(6)]
    pub max_in_flight_total: u32,
    /// Open journal records of one token before new transfers of it are refused.
    #[n(7)]
    pub max_open_transfers_per_token: u32,
    #[n(8)]
    pub ledger_call_timeout_seconds: u32,
    #[n(9)]
    pub settle_interval_seconds: u32,
    #[n(10)]
    pub settle_batch: u32,
}

/// The five pause switches; `true` means paused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct PauseState {
    #[n(0)]
    pub swaps: bool,
    /// Also covers `create_pool`.
    #[n(1)]
    pub add_liquidity: bool,
    /// Also covers `collect_fees`.
    #[n(2)]
    pub remove_liquidity: bool,
    /// Every deposit, including those of swaps and liquidity calls paid from a wallet.
    #[n(3)]
    pub deposits: bool,
    /// Every withdrawal, including wallet deliveries, refunds and protocol fee collection.
    #[n(4)]
    pub withdrawals: bool,
}

/// One of the five pause switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PauseSwitch {
    Swaps,
    AddLiquidity,
    RemoveLiquidity,
    Deposits,
    Withdrawals,
}

impl PauseState {
    /// Whether `switch` is paused.
    pub fn is_paused(&self, switch: PauseSwitch) -> bool {
        *self.switch(switch)
    }

    /// Pauses or resumes `switch`.
    pub fn set(&mut self, switch: PauseSwitch, paused: bool) {
        *self.switch_mut(switch) = paused;
    }

    fn switch(&self, switch: PauseSwitch) -> &bool {
        match switch {
            PauseSwitch::Swaps => &self.swaps,
            PauseSwitch::AddLiquidity => &self.add_liquidity,
            PauseSwitch::RemoveLiquidity => &self.remove_liquidity,
            PauseSwitch::Deposits => &self.deposits,
            PauseSwitch::Withdrawals => &self.withdrawals,
        }
    }

    fn switch_mut(&mut self, switch: PauseSwitch) -> &mut bool {
        match switch {
            PauseSwitch::Swaps => &mut self.swaps,
            PauseSwitch::AddLiquidity => &mut self.add_liquidity,
            PauseSwitch::RemoveLiquidity => &mut self.remove_liquidity,
            PauseSwitch::Deposits => &mut self.deposits,
            PauseSwitch::Withdrawals => &mut self.withdrawals,
        }
    }
}

/// The canister's settings. Stored as CBOR; a later layout adds fields only as `Option`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Config {
    /// Layout of the stored state; an upgrade migrates forward and refuses unknown values.
    #[n(0)]
    pub layout_version: u32,
    #[n(1)]
    pub version: BuildVersion,
    #[n(2)]
    pub commit_hash: String,
    /// Only relaxes the governance id check at install.
    #[n(3)]
    pub test_mode: bool,
    #[cbor(n(4), with = "cbor::principal")]
    pub sns_governance: Principal,
    /// Zero to three keys; any one of them can pause.
    #[cbor(n(5), with = "cbor::principals")]
    pub guardians: Vec<Principal>,
    #[n(6)]
    pub paused: PauseState,
    /// 0 is off; otherwise the protocol takes 1/divisor of every swap fee.
    #[n(7)]
    pub protocol_fee_divisor: u8,
    /// Append-only.
    #[n(8)]
    pub fee_tiers: Vec<FeeTier>,
    #[n(9)]
    pub limits: Limits,
}

impl Default for Config {
    /// The configuration of a store that was never installed: no tiers, no guardians, zero
    /// limits, nothing paused. Installing writes the real one.
    fn default() -> Self {
        Self {
            layout_version: 0,
            version: BuildVersion::default(),
            commit_hash: String::new(),
            test_mode: false,
            sns_governance: Principal::management_canister(),
            guardians: Vec::new(),
            paused: PauseState::default(),
            protocol_fee_divisor: 0,
            fee_tiers: Vec::new(),
            limits: Limits::default(),
        }
    }
}

impl Config {
    /// The fee tier with this fee in pips, if there is one.
    pub fn fee_tier(&self, pips: u32) -> Option<FeeTier> {
        self.fee_tiers
            .iter()
            .find(|tier| tier.fee.pips() == pips)
            .copied()
    }
}
