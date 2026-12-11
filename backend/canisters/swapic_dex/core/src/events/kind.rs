use alloy_primitives::U256;
use candid::Principal;
use minicbor::{Decode, Encode};

use crate::journal::{ErrorText, FailCause, LedgerReply, Purpose, RetryReason};
use crate::route::SwapMode;
use crate::types::{
    cbor, Account, BuildVersion, Config, Fee, LedgerKind, Limits, PauseState, PoolId, PositionId,
    TickSpacing, TokenId, TokenPauseBy, TransferId,
};

/// What happened. The variant numbers are permanent and never reused. Until v1.0.0 is
/// installed, fields may change freely, as no event log exists yet; after that, a new field
/// is always an `Option`, so old events still decode. Number 11 is retired: it was written
/// by no released version. Amounts are in the token's base units.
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
    /// A deposit whose ledger answer was lost (`reply`), saved as the journal record
    /// `transfer` so the settle timer can send the identical call again. A refused deposit
    /// saves nothing, and a landed one is part of its operation's commit.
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
        #[n(4)]
        purpose: Purpose,
        #[cbor(n(5), with = "minicbor::bytes")]
        memo: [u8; 16],
        #[n(6)]
        created_at_time: u64,
        #[n(7)]
        reply: LedgerReply,
    },
    /// `amount + fee` left the balance of `from`; `to` receives `amount`.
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
        amount: u128,
        #[cbor(n(5), with = "cbor::uint128")]
        fee: u128,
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
    TransferPending {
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
    /// The token's fee as the DEX holds it now: read from its ledger again, or the fee the
    /// ledger named when it refused a deposit on a DFINITY ledger with BadFee.
    #[n(22)]
    TokenFeeUpdated {
        #[n(0)]
        token: TokenId,
        #[cbor(n(1), with = "cbor::uint128")]
        old_fee: u128,
        #[cbor(n(2), with = "cbor::uint128")]
        new_fee: u128,
        #[n(3)]
        by: TokenFeeBy,
    },
    /// `amount` goes to `to`; the token's protocol fees paid `amount + fee`.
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
        #[cbor(n(4), with = "cbor::uint128")]
        fee: u128,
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
    /// Deposited tokens went back to the wallet, or stayed in the DEX balance when they could
    /// not go back, because the call they paid for (`purpose`: a swap or a liquidity call)
    /// could not use them. `deposits` are the deposits of the call that landed and are
    /// credited by this event; a deposit that settled late is the journal record the reason
    /// names instead.
    #[n(25)]
    DepositRefunded {
        #[n(0)]
        purpose: Purpose,
        #[n(1)]
        reason: RefundReason,
        #[n(2)]
        refunds: Vec<Delivery>,
        #[n(3)]
        deposits: Vec<DepositReceipt>,
    },
    /// A `deposit` call landed at ledger block `block_index`: `from`'s DEX balance got
    /// `amount`.
    #[n(26)]
    Deposited {
        #[n(0)]
        token: TokenId,
        #[n(1)]
        from: Account,
        #[cbor(n(2), with = "cbor::uint128")]
        amount: u128,
        #[cbor(n(3), with = "minicbor::bytes")]
        memo: [u8; 16],
        #[cbor(n(4), with = "cbor::uint128")]
        block_index: u128,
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
            Self::Swapped(_) => 12,
            Self::LiquidityAdded(_) => 13,
            Self::LiquidityRemoved(_) => 14,
            Self::FeesCollected(_) => 15,
            Self::TransferSettled { .. } => 16,
            Self::TransferFailed { .. } => 17,
            Self::TransferPending { .. } => 18,
            Self::TransferRetried { .. } => 19,
            Self::TransferStuck { .. } => 20,
            Self::TransferResolved { .. } => 21,
            Self::TokenFeeUpdated { .. } => 22,
            Self::ProtocolFeesCollected { .. } => 23,
            Self::TokenPauseChanged { .. } => 24,
            Self::DepositRefunded { .. } => 25,
            Self::Deposited { .. } => 26,
        }
    }
}

/// Who changed the pause switches. The DEX never does: it pauses only one token at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum PauseBy {
    #[n(0)]
    Sns,
    /// One of the guardian keys; the event's caller says which.
    #[n(1)]
    Guardian,
}

/// Who stored a token's new fee.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TokenFeeBy {
    /// The DEX: after a withdrawal of the token was refused with BadFee it reads the fee from
    /// the ledger again; after a deposit on a DFINITY ledger was refused with BadFee it stores
    /// the fee the ledger named.
    #[n(0)]
    Dex,
    /// An SNS proposal: RefreshTokenFee, or the unpause of the token.
    #[n(1)]
    Sns,
}

/// Why deposited tokens went back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum RefundReason {
    /// The call could not run after its deposits landed.
    #[n(0)]
    OperationFailed {
        #[n(0)]
        error: ErrorText,
    },
    /// The deposit of the call's other token did not land: refused, not callable, or its
    /// answer was lost (`transfer` is then its journal record).
    #[n(1)]
    OtherDepositFailed {
        #[n(0)]
        token: TokenId,
        #[n(1)]
        transfer: Option<TransferId>,
    },
    /// The deposit `transfer`, whose answer was lost, landed at `block_index` after its call
    /// had ended.
    #[n(2)]
    LateSettle {
        #[n(0)]
        transfer: TransferId,
        #[cbor(n(1), with = "cbor::uint128")]
        block_index: u128,
        #[n(2)]
        duplicate: bool,
    },
}

/// A deposit the ledger executed at `block_index`: `amount` from the wallet account `from`,
/// sent with `memo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct DepositReceipt {
    #[n(0)]
    pub token: TokenId,
    #[n(1)]
    pub from: Account,
    #[cbor(n(2), with = "cbor::uint128")]
    pub amount: u128,
    #[cbor(n(3), with = "minicbor::bytes")]
    pub memo: [u8; 16],
    #[cbor(n(4), with = "cbor::uint128")]
    pub block_index: u128,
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
    /// Withdrawn by the journal transfer `transfer`: `to` receives `amount` and the books
    /// paid `amount + fee`.
    #[n(1)]
    Wallet {
        #[n(0)]
        transfer: TransferId,
        #[n(1)]
        to: Account,
        #[n(2)]
        token: TokenId,
        #[cbor(n(3), with = "cbor::uint128")]
        amount: u128,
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

/// The most of each token an add was allowed to take: Uniswap's `amount0Desired` and
/// `amount1Desired`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct DesiredAmounts {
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
    /// The unused input of an exact output swap paid from the wallet.
    #[n(10)]
    pub leftover: Option<Delivery>,
    /// The wallet deposit that paid, credited to `from` by this event: the swap's input
    /// (exact input) or its maximum input (exact output). `None` for a DEX balance source.
    #[n(11)]
    pub deposit: Option<DepositReceipt>,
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
    /// The wallet deposits that paid, credited to `from` by this event: one per token with a
    /// desired amount, of exactly that amount, in token order. Empty for a DEX balance source.
    #[n(16)]
    pub deposits: Vec<DepositReceipt>,
    /// With `minimums`, the request: `replay::rerun` computes the liquidity again from it.
    #[n(17)]
    pub desired: DesiredAmounts,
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
