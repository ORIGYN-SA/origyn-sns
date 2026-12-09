use alloy_primitives::U256;
use candid::Principal;
use minicbor::{Decode, Encode};

use crate::journal::{ErrorText, FailCause, LedgerReply, RetryReason};
use crate::route::SwapMode;
use crate::types::{
    cbor, Account, BuildVersion, Config, EventId, Fee, LedgerKind, Limits, PauseState, PoolId,
    PositionId, TickSpacing, TokenId, TransferId,
};

/// What happened. The variant numbers are permanent: a removed kind keeps its number and
/// stays decodable, and a field added later is always an `Option`, so old events still
/// decode. Amounts are in the token's base units.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum EventKind {
    /// The canister was installed with this configuration.
    #[n(0)]
    Installed {
        #[n(0)]
        config: Config,
    },
    #[n(1)]
    Upgraded {
        #[n(0)]
        version: BuildVersion,
        #[n(1)]
        commit_hash: String,
    },
    /// A token was approved with the ledger's own answers.
    #[n(2)]
    TokenApproved {
        #[n(0)]
        token: TokenId,
        #[cbor(n(1), with = "cbor::principal")]
        ledger: Principal,
        #[n(2)]
        symbol: String,
        #[n(3)]
        decimals: u8,
        #[cbor(n(4), with = "cbor::uint128")]
        fee: u128,
        #[n(5)]
        minting_account: Option<Account>,
        #[n(6)]
        ledger_kind: LedgerKind,
        #[cbor(n(7), with = "cbor::principals")]
        ledger_controllers: Vec<Principal>,
        #[cbor(n(8), with = "minicbor::bytes")]
        ledger_module_hash: Option<[u8; 32]>,
    },
    #[n(3)]
    FeeTierAdded {
        #[n(0)]
        fee: Fee,
        #[n(1)]
        tick_spacing: TickSpacing,
    },
    #[n(4)]
    LimitsSet {
        #[n(0)]
        limits: Limits,
    },
    /// The pause switches changed; `paused` is the state after.
    #[n(5)]
    PauseChanged {
        #[n(0)]
        by: PauseBy,
        #[n(1)]
        paused: PauseState,
        #[n(2)]
        reason: Option<ErrorText>,
    },
    #[n(6)]
    GuardiansChanged {
        #[cbor(n(0), with = "cbor::principals")]
        guardians: Vec<Principal>,
    },
    #[n(7)]
    ProtocolFeeSet {
        #[n(0)]
        divisor: u8,
    },
    /// The event's caller created the pool.
    #[n(8)]
    PoolCreated {
        #[n(0)]
        pool: PoolId,
        #[n(1)]
        token0: TokenId,
        #[n(2)]
        token1: TokenId,
        #[n(3)]
        fee: Fee,
        #[n(4)]
        tick_spacing: TickSpacing,
        #[cbor(n(5), with = "cbor::uint256")]
        sqrt_price_x96: U256,
        #[n(6)]
        tick: i32,
    },
    #[n(9)]
    DepositStarted {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        token: TokenId,
        #[n(2)]
        from: Account,
        #[cbor(n(3), with = "cbor::uint128")]
        amount: u128,
    },
    /// `gross` left the balance of `from`; `to` receives `gross - fee`.
    #[n(10)]
    WithdrawStarted {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        token: TokenId,
        #[n(2)]
        from: Account,
        #[n(3)]
        to: Account,
        #[cbor(n(4), with = "cbor::uint128")]
        gross: u128,
        #[cbor(n(5), with = "cbor::uint128")]
        fee: u128,
    },
    /// Wallet pulls that fund one swap or liquidity call.
    #[n(11)]
    PullStarted {
        #[n(0)]
        transfers: Vec<TransferId>,
        #[n(1)]
        funding_of: FundingOf,
    },
    #[n(12)]
    Swapped(#[n(0)] Box<Swapped>),
    #[n(13)]
    LiquidityAdded(#[n(0)] Box<LiquidityAdded>),
    #[n(14)]
    LiquidityRemoved(#[n(0)] Box<LiquidityRemoved>),
    #[n(15)]
    FeesCollected(#[n(0)] Box<FeesCollected>),
    #[n(16)]
    TransferSettled {
        #[n(0)]
        transfer: TransferId,
        #[cbor(n(1), with = "cbor::uint128")]
        block_index: u128,
        /// The ledger answered that an earlier identical attempt had executed.
        #[n(2)]
        duplicate: bool,
    },
    #[n(17)]
    TransferFailed {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        cause: FailCause,
    },
    /// An attempt got no definite answer (`reply`) and the record waits for the settle timer.
    #[n(18)]
    TransferUnknown {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        attempt: u32,
        #[n(2)]
        reply: LedgerReply,
    },
    #[n(19)]
    TransferRetried {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        reason: RetryReason,
        #[n(2)]
        created_at_time: u64,
    },
    #[n(20)]
    TransferStuck {
        #[n(0)]
        transfer: TransferId,
    },
    /// Written only by an upgrade that names a Stuck transfer and its outcome.
    #[n(21)]
    TransferResolved {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        executed: bool,
        #[cbor(n(2), with = "cbor::opt_uint128")]
        block_index: Option<u128>,
        #[n(3)]
        version: BuildVersion,
    },
    #[n(22)]
    TokenFeeUpdated {
        #[n(0)]
        token: TokenId,
        #[cbor(n(1), with = "cbor::uint128")]
        old_fee: u128,
        #[cbor(n(2), with = "cbor::uint128")]
        new_fee: u128,
    },
    #[n(23)]
    ProtocolFeesCollected {
        #[n(0)]
        token: TokenId,
        #[cbor(n(1), with = "cbor::uint128")]
        amount: u128,
        #[n(2)]
        to: Account,
        #[n(3)]
        transfer: TransferId,
    },
    #[n(24)]
    TokenPauseChanged {
        #[n(0)]
        token: TokenId,
        #[n(1)]
        paused: bool,
        #[n(2)]
        by: TokenPauseBy,
    },
    /// Pulled tokens went back after their call could not use them.
    #[n(25)]
    FundingRefunded {
        /// The `PullStarted` event of the call.
        #[n(0)]
        pull_event: EventId,
        #[n(1)]
        funding_of: FundingOf,
        #[n(2)]
        reason: RefundReason,
        #[n(3)]
        refunds: Vec<Delivery>,
    },
}

impl EventKind {
    /// The permanent number of this kind.
    pub fn number(&self) -> u8 {
        match self {
            Self::Installed { .. } => 0,
            Self::Upgraded { .. } => 1,
            Self::TokenApproved { .. } => 2,
            Self::FeeTierAdded { .. } => 3,
            Self::LimitsSet { .. } => 4,
            Self::PauseChanged { .. } => 5,
            Self::GuardiansChanged { .. } => 6,
            Self::ProtocolFeeSet { .. } => 7,
            Self::PoolCreated { .. } => 8,
            Self::DepositStarted { .. } => 9,
            Self::WithdrawStarted { .. } => 10,
            Self::PullStarted { .. } => 11,
            Self::Swapped(_) => 12,
            Self::LiquidityAdded(_) => 13,
            Self::LiquidityRemoved(_) => 14,
            Self::FeesCollected(_) => 15,
            Self::TransferSettled { .. } => 16,
            Self::TransferFailed { .. } => 17,
            Self::TransferUnknown { .. } => 18,
            Self::TransferRetried { .. } => 19,
            Self::TransferStuck { .. } => 20,
            Self::TransferResolved { .. } => 21,
            Self::TokenFeeUpdated { .. } => 22,
            Self::ProtocolFeesCollected { .. } => 23,
            Self::TokenPauseChanged { .. } => 24,
            Self::FundingRefunded { .. } => 25,
        }
    }
}

/// Who changed the pause switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum PauseBy {
    #[n(0)]
    Sns,
    /// One of the guardian keys; the event's caller says which.
    #[n(1)]
    Guardian,
    /// The DEX itself, because a push to `transfer` was refused for lack of funds.
    #[n(2)]
    Dex {
        #[n(0)]
        transfer: TransferId,
    },
}

/// Who paused or resumed one token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TokenPauseBy {
    #[n(0)]
    Sns,
    #[n(1)]
    Guardian,
}

/// The call that wallet pulls fund.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum FundingOf {
    #[n(0)]
    Swap,
    /// A new position in `pool`; its number is allocated when the liquidity is added.
    #[n(1)]
    OpenPosition {
        #[n(0)]
        pool: PoolId,
    },
    #[n(2)]
    AddLiquidity {
        #[n(0)]
        position: PositionId,
    },
}

/// Why pulled tokens went back to the wallet.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum RefundReason {
    /// The call failed after its pulls settled.
    #[n(0)]
    FailedAfterPull {
        #[n(0)]
        error: ErrorText,
    },
    /// Another pull of the same call was refused or its answer was lost.
    #[n(1)]
    CompanionPull {
        #[n(0)]
        transfer: TransferId,
    },
    /// The pull settled after its call had ended.
    #[n(2)]
    LateSettle {
        #[n(0)]
        transfer: TransferId,
    },
}

/// Where an operation's input came from. The account is in the event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum Source {
    #[n(0)]
    DexBalance,
    #[n(1)]
    Wallet,
}

/// Tokens handed over at the end of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum Delivery {
    /// Credited to a DEX balance.
    #[n(0)]
    DexBalance {
        #[n(0)]
        account: Account,
        #[n(1)]
        token: TokenId,
        #[cbor(n(2), with = "cbor::uint128")]
        amount: u128,
    },
    /// Pushed by the journal transfer `transfer`: `gross` left the books and `to` receives
    /// `gross - fee`.
    #[n(1)]
    Wallet {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        to: Account,
        #[n(2)]
        token: TokenId,
        #[cbor(n(3), with = "cbor::uint128")]
        gross: u128,
        #[cbor(n(4), with = "cbor::uint128")]
        fee: u128,
    },
}

/// The smallest principal amounts the caller accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Minimums {
    #[cbor(n(0), with = "cbor::uint128")]
    pub amount0: u128,
    #[cbor(n(1), with = "cbor::uint128")]
    pub amount1: u128,
}

/// One hop of a swap as it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct HopRecord {
    #[n(0)]
    pub pool: PoolId,
    #[n(1)]
    pub zero_for_one: bool,
    /// Includes the fees.
    #[cbor(n(2), with = "cbor::uint128")]
    pub amount_in: u128,
    #[cbor(n(3), with = "cbor::uint128")]
    pub amount_out: u128,
    #[cbor(n(4), with = "cbor::uint128")]
    pub lp_fee: u128,
    #[cbor(n(5), with = "cbor::uint128")]
    pub protocol_fee: u128,
    #[cbor(n(6), with = "cbor::uint256")]
    pub sqrt_price_after: U256,
    #[n(7)]
    pub tick_after: i32,
    #[cbor(n(8), with = "cbor::uint128")]
    pub liquidity_after: u128,
    /// Loop passes the hop used from the step budget.
    #[n(9)]
    pub steps: u32,
    /// The initialized ticks the hop crossed, as Uniswap's QuoterV2 counts them.
    #[n(10)]
    pub initialized_ticks_crossed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Swapped {
    /// The account whose balance or wallet paid.
    #[n(0)]
    pub from: Account,
    #[n(1)]
    pub source: Source,
    #[n(2)]
    pub mode: SwapMode,
    #[n(3)]
    pub token_in: TokenId,
    #[n(4)]
    pub token_out: TokenId,
    #[cbor(n(5), with = "cbor::uint128")]
    pub amount_in: u128,
    #[cbor(n(6), with = "cbor::uint128")]
    pub amount_out: u128,
    /// The minimum out for exact input, the maximum in for exact output.
    #[cbor(n(7), with = "cbor::uint128")]
    pub amount_limit: u128,
    #[n(8)]
    pub hops: Vec<HopRecord>,
    #[n(9)]
    pub delivery: Delivery,
    /// The unused input of a wallet-funded exact output swap.
    #[n(10)]
    pub leftover: Option<Delivery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct LiquidityAdded {
    #[n(0)]
    pub position: PositionId,
    /// True for a new position.
    #[n(1)]
    pub opened: bool,
    #[n(2)]
    pub owner: Account,
    /// The account that paid: one of the owner principal's accounts.
    #[n(3)]
    pub from: Account,
    #[n(4)]
    pub source: Source,
    #[n(5)]
    pub pool: PoolId,
    #[n(6)]
    pub tick_lower: i32,
    #[n(7)]
    pub tick_upper: i32,
    #[cbor(n(8), with = "cbor::uint128")]
    pub liquidity_added: u128,
    #[cbor(n(9), with = "cbor::uint128")]
    pub liquidity_after: u128,
    #[cbor(n(10), with = "cbor::uint128")]
    pub amount0: u128,
    #[cbor(n(11), with = "cbor::uint128")]
    pub amount1: u128,
    /// Unclaimed fees on the position after the call.
    #[cbor(n(12), with = "cbor::uint128")]
    pub fees_owed0: u128,
    #[cbor(n(13), with = "cbor::uint128")]
    pub fees_owed1: u128,
    #[n(14)]
    pub minimums: Minimums,
    /// The unused amounts, back to the source.
    #[n(15)]
    pub returned: Vec<Delivery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct LiquidityRemoved {
    #[n(0)]
    pub position: PositionId,
    #[n(1)]
    pub owner: Account,
    #[n(2)]
    pub pool: PoolId,
    #[n(3)]
    pub tick_lower: i32,
    #[n(4)]
    pub tick_upper: i32,
    #[cbor(n(5), with = "cbor::uint128")]
    pub liquidity_removed: u128,
    #[cbor(n(6), with = "cbor::uint128")]
    pub liquidity_after: u128,
    /// The position reached zero liquidity and was deleted.
    #[n(7)]
    pub closed: bool,
    #[cbor(n(8), with = "cbor::uint128")]
    pub amount0: u128,
    #[cbor(n(9), with = "cbor::uint128")]
    pub amount1: u128,
    #[cbor(n(10), with = "cbor::uint128")]
    pub fees0: u128,
    #[cbor(n(11), with = "cbor::uint128")]
    pub fees1: u128,
    #[n(12)]
    pub minimums: Minimums,
    #[n(13)]
    pub deliveries: Vec<Delivery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct FeesCollected {
    #[n(0)]
    pub position: PositionId,
    #[n(1)]
    pub owner: Account,
    #[n(2)]
    pub pool: PoolId,
    #[n(3)]
    pub tick_lower: i32,
    #[n(4)]
    pub tick_upper: i32,
    #[cbor(n(5), with = "cbor::uint128")]
    pub fees0: u128,
    #[cbor(n(6), with = "cbor::uint128")]
    pub fees1: u128,
    #[n(7)]
    pub deliveries: Vec<Delivery>,
}
