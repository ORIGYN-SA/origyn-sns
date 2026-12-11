use bity_ic_types::BuildVersion;
use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, FeeTier, LedgerKind, Limits, PauseState, PoolKey, TransferPurpose};

/// A page of the event log: `length` events from `start`.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetEventsArgs {
    pub start: u64,
    /// At most `max_events_per_page`; a page also stops at about 1.5 MB.
    pub length: u32,
}

/// One event. `kind` is `None` when this version cannot decode it: a kind added by a later
/// version, or a damaged one.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EventView {
    pub id: u64,
    /// Nanoseconds since the Unix epoch.
    pub time: u64,
    pub caller: Principal,
    pub kind: Option<EventKindView>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GetEventsResult {
    pub events: Vec<EventView>,
    pub log_length: u64,
}

/// Stored events exactly as the log holds them, with the certified hash of the last event.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GetEventBytesResult {
    pub start: u64,
    pub blocks: Vec<Vec<u8>>,
    pub log_length: u64,
    /// SHA-256 of the last event's stored bytes; zeros for an empty log.
    pub tip_hash: Vec<u8>,
    /// The IC certificate over `tip_hash`, in query calls.
    pub certificate: Option<Vec<u8>>,
}

/// The configuration an install wrote.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConfigRecord {
    pub layout_version: u32,
    pub version: BuildVersion,
    pub commit_hash: String,
    pub test_mode: bool,
    pub sns_governance: Principal,
    pub guardians: Vec<Principal>,
    pub paused: PauseState,
    pub protocol_fee_divisor: u8,
    pub fee_tiers: Vec<FeeTier>,
    pub limits: Limits,
}

/// Who changed the pause switches.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseBy {
    Sns,
    /// The event's caller is the guardian key.
    Guardian,
}

/// Who stored a token's new fee.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenFeeBy {
    /// The DEX: after a withdrawal of the token was refused with BadFee it reads the fee from
    /// the ledger again; after a deposit on a DFINITY ledger was refused with BadFee it stores
    /// the fee the ledger named.
    Dex,
    /// An SNS proposal: RefreshTokenFee, or the unpause of the token.
    Sns,
}

/// Who paused or resumed a token.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenPauseBy {
    Sns,
    /// The event's caller is the guardian key.
    Guardian,
    /// The DEX itself, because this withdrawal of the token was refused for lack of funds.
    Dex {
        transfer: u64,
    },
}

/// Where an operation's input came from; the account is in the event.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    DexBalance,
    Wallet,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapMode {
    ExactInput,
    ExactOutput,
}

/// Tokens handed over at the end of an operation.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum DeliveryRecord {
    DexBalance {
        account: Account,
        token: Principal,
        amount: Nat,
    },
    /// `to` receives `amount`; the books paid `amount + fee`.
    Wallet {
        transfer: u64,
        to: Account,
        token: Principal,
        amount: Nat,
        fee: Nat,
    },
}

/// A deposit the ledger executed at `block_index`, sent with `memo`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DepositReceiptRecord {
    pub token: Principal,
    pub from: Account,
    pub amount: Nat,
    pub memo: Vec<u8>,
    pub block_index: Nat,
}

/// The smallest principal amounts the caller accepted.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Minimums {
    pub amount0: Nat,
    pub amount1: Nat,
}

/// The most of each token an add was allowed to take: Uniswap's `amount0Desired` and
/// `amount1Desired`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DesiredAmounts {
    pub amount0: Nat,
    pub amount1: Nat,
}

/// One hop of a swap as it ran.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HopRecord {
    pub pool: PoolKey,
    pub zero_for_one: bool,
    pub amount_in: Nat,
    pub amount_out: Nat,
    pub lp_fee: Nat,
    pub protocol_fee: Nat,
    pub sqrt_price_after: Nat,
    pub tick_after: i32,
    pub liquidity_after: Nat,
    pub steps: u32,
    /// The initialized ticks the hop crossed, as Uniswap's QuoterV2 counts them.
    pub initialized_ticks_crossed: u32,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwappedRecord {
    pub from: Account,
    pub source: SourceKind,
    pub mode: SwapMode,
    pub token_in: Principal,
    pub token_out: Principal,
    pub amount_in: Nat,
    pub amount_out: Nat,
    /// The minimum out for exact input, the maximum in for exact output.
    pub amount_limit: Nat,
    pub hops: Vec<HopRecord>,
    pub delivery: DeliveryRecord,
    pub leftover: Option<DeliveryRecord>,
    /// The wallet deposit that paid, credited by this event; none for a DEX balance source.
    pub deposit: Option<DepositReceiptRecord>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LiquidityAddedRecord {
    pub position: u64,
    pub opened: bool,
    pub owner: Account,
    pub from: Account,
    pub source: SourceKind,
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub liquidity_added: Nat,
    pub liquidity_after: Nat,
    pub amount0: Nat,
    pub amount1: Nat,
    pub fees_owed0: Nat,
    pub fees_owed1: Nat,
    pub minimums: Minimums,
    pub returned: Vec<DeliveryRecord>,
    /// The wallet deposits that paid, credited by this event; none for a DEX balance source.
    pub deposits: Vec<DepositReceiptRecord>,
    /// With `minimums`, the request the liquidity was computed from.
    pub desired: DesiredAmounts,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LiquidityRemovedRecord {
    pub position: u64,
    pub owner: Account,
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub liquidity_removed: Nat,
    pub liquidity_after: Nat,
    pub closed: bool,
    pub amount0: Nat,
    pub amount1: Nat,
    pub fees0: Nat,
    pub fees1: Nat,
    pub minimums: Minimums,
    pub deliveries: Vec<DeliveryRecord>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FeesCollectedRecord {
    pub position: u64,
    pub owner: Account,
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub fees0: Nat,
    pub fees1: Nat,
    pub deliveries: Vec<DeliveryRecord>,
}

/// A ledger's own refusal.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum LedgerErrorRecord {
    BadFee { expected_fee: Nat },
    BadBurn { min_burn_amount: Nat },
    InsufficientFunds { balance: Nat },
    InsufficientAllowance { allowance: Nat },
    TooOld,
    CreatedInFuture { ledger_time: u64 },
    Duplicate { duplicate_of: Nat },
    TemporarilyUnavailable,
    GenericError { error_code: Nat, message: String },
}

/// One ledger call's result, as the DEX classified it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum LedgerReplyRecord {
    Executed {
        block_index: Nat,
    },
    Refused(LedgerErrorRecord),
    /// Rejected before the ledger's logic ran: this attempt did not execute.
    Rejected {
        message: String,
    },
    /// No definite answer.
    Unknown {
        message: String,
    },
}

/// Why a transfer failed for sure.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum FailCauseRecord {
    Reply(LedgerReplyRecord),
    /// The ledger refused a withdrawal's fee. It is never sent again with another fee;
    /// `new_fee` is the fee read back from the ledger, `None` when it could not be read.
    FeeChanged {
        old_fee: Nat,
        new_fee: Option<Nat>,
    },
}

/// Why a transfer was sent once more with a new time.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryReasonRecord {
    TooOld,
    CreatedInFuture,
}

/// Why deposited tokens went back.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum RefundReasonRecord {
    /// The call could not run after its deposits landed.
    OperationFailed { error: String },
    /// The deposit of the call's other token did not land; `transfer` is its journal
    /// record when its answer was lost.
    OtherDepositFailed {
        token: Principal,
        transfer: Option<u64>,
    },
    /// The deposit `transfer`, whose answer was lost, landed after its call had ended.
    LateSettle {
        transfer: u64,
        block_index: Nat,
        duplicate: bool,
    },
}

/// What an event did. It mirrors the stored kind field by field, with token ids shown as
/// ledger principals, pool ids as pool keys, and amounts as `nat`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum EventKindView {
    Installed {
        config: ConfigRecord,
    },
    Upgraded {
        version: BuildVersion,
        commit_hash: String,
    },
    TokenApproved {
        ledger: Principal,
        symbol: String,
        decimals: u8,
        fee: Nat,
        minting_account: Option<Account>,
        ledger_kind: LedgerKind,
        ledger_controllers: Vec<Principal>,
        ledger_module_hash: Option<Vec<u8>>,
    },
    FeeTierAdded(FeeTier),
    LimitsSet {
        limits: Limits,
    },
    PauseChanged {
        by: PauseBy,
        paused: PauseState,
    },
    GuardiansChanged {
        guardians: Vec<Principal>,
    },
    ProtocolFeeSet {
        divisor: u8,
    },
    PoolCreated {
        pool_id: u32,
        pool: PoolKey,
        tick_spacing: i32,
        sqrt_price_x96: Nat,
        tick: i32,
    },
    /// A deposit whose ledger answer (`reply`) was lost, kept as the journal record
    /// `transfer` until it settles.
    DepositStarted {
        transfer: u64,
        token: Principal,
        from: Account,
        amount: Nat,
        purpose: TransferPurpose,
        memo: Vec<u8>,
        created_at_time: u64,
        reply: LedgerReplyRecord,
    },
    /// `amount + fee` left the balance of `from`; `to` receives `amount`.
    WithdrawStarted {
        transfer: u64,
        token: Principal,
        from: Account,
        to: Account,
        amount: Nat,
        fee: Nat,
    },
    /// Boxed, as the largest record; candid sees the record itself.
    Swapped(Box<SwappedRecord>),
    LiquidityAdded(LiquidityAddedRecord),
    LiquidityRemoved(LiquidityRemovedRecord),
    FeesCollected(FeesCollectedRecord),
    TransferSettled {
        transfer: u64,
        block_index: Nat,
        duplicate: bool,
    },
    TransferFailed {
        transfer: u64,
        cause: FailCauseRecord,
    },
    /// The ledger's answer was lost; the settle timer checks until it knows.
    TransferPending {
        transfer: u64,
        attempt: u32,
        reply: LedgerReplyRecord,
    },
    TransferRetried {
        transfer: u64,
        reason: RetryReasonRecord,
        created_at_time: u64,
    },
    TransferStuck {
        transfer: u64,
    },
    TransferResolved {
        transfer: u64,
        executed: bool,
        block_index: Option<Nat>,
        version: BuildVersion,
    },
    TokenFeeUpdated {
        token: Principal,
        old_fee: Nat,
        new_fee: Nat,
        by: TokenFeeBy,
    },
    /// `to` receives `amount`; the token's protocol fees paid `amount + fee`.
    ProtocolFeesCollected {
        token: Principal,
        amount: Nat,
        to: Account,
        transfer: u64,
        fee: Nat,
    },
    TokenPauseChanged {
        token: Principal,
        paused: bool,
        by: TokenPauseBy,
    },
    /// Deposited tokens went back because the call they paid for (`purpose`) could not use
    /// them; an amount at or below the ledger fee stays in the DEX balance. `deposits` are the
    /// call's deposits that landed and are credited by this event.
    DepositRefunded {
        purpose: TransferPurpose,
        reason: RefundReasonRecord,
        refunds: Vec<DeliveryRecord>,
        deposits: Vec<DepositReceiptRecord>,
    },
    /// A `deposit` call landed at ledger block `block_index`.
    Deposited {
        token: Principal,
        from: Account,
        amount: Nat,
        memo: Vec<u8>,
        block_index: Nat,
    },
}
