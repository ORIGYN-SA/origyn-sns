use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, FeeTier, LimitsUpdate};

/// One of the five pause switches.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseSwitch {
    Swaps,
    /// Also covers `create_pool`.
    AddLiquidity,
    /// Also covers `collect_fees`.
    RemoveLiquidity,
    /// Every deposit, including those of swaps and liquidity calls paid from a wallet.
    Deposits,
    /// Every withdrawal, including wallet deliveries, refunds and protocol fee collection.
    Withdrawals,
}

/// The five pause switches; `true` means paused.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseState {
    pub swaps: bool,
    pub add_liquidity: bool,
    pub remove_liquidity: bool,
    pub deposits: bool,
    pub withdrawals: bool,
}

/// Which ledger code a token runs, as the approval proposal states it.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerKind {
    /// DFINITY's ICRC or ICP ledger code: a transfer whose reply was lost is sent again.
    Dfinity,
    /// Any other ICRC-2 ledger: a transfer whose reply was lost waits for an SNS upgrade.
    Other,
}

/// Actions of the normal settings vote.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// Approves a ledger. Symbol, decimals and fee are the values the ledger must report. The
    /// symbol has at most 32 bytes and no control or format character, no line or paragraph
    /// separator, and no default ignorable code point such as U+3164 HANGUL FILLER.
    ///
    /// `ledger_module_hash` (32 bytes) and `ledger_controllers` (at most 10, in any order) are
    /// the code and the controllers voters review: the management canister must report exactly
    /// these for the ledger when the proposal is made and again when it executes.
    ApproveToken {
        ledger: Principal,
        symbol: String,
        decimals: u8,
        fee: Nat,
        ledger_kind: LedgerKind,
        ledger_module_hash: Vec<u8>,
        ledger_controllers: Vec<Principal>,
    },
    AddFeeTier(FeeTier),
    /// Reads the token's fee from its ledger again and stores it.
    RefreshTokenFee {
        ledger: Principal,
    },
    SetLimits(LimitsUpdate),
    /// 0 turns the protocol fee off; 4 to 10 takes 1/divisor of every swap fee.
    SetProtocolFee {
        divisor: u8,
    },
}

/// Actions of the safety vote.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SafetyAction {
    /// Each switch that is set changes; the others stay as they are.
    SetPaused {
        swaps: Option<bool>,
        add_liquidity: Option<bool>,
        remove_liquidity: Option<bool>,
        deposits: Option<bool>,
        withdrawals: Option<bool>,
    },
    /// Zero to three keys.
    SetGuardians {
        guardians: Vec<Principal>,
    },
    SetTokenPaused {
        ledger: Principal,
        paused: bool,
    },
}

/// Actions of the treasury vote.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TreasuryAction {
    /// `amount` lands at `to`; the token's protocol fees pay `amount` plus the ledger fee. A
    /// missing amount takes all of the token's protocol fees, so what lands is that less the fee.
    CollectProtocolFees {
        token: Principal,
        amount: Option<Nat>,
        to: Account,
    },
}

/// What a guardian key can pause.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PauseTarget {
    Switch(PauseSwitch),
    Token(Principal),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum GuardianError {
    NotGuardian,
    EmptyRequest,
    TokenNotApproved { token: Principal },
}
