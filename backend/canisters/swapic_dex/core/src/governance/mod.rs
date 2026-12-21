//! The rules of the SNS actions and of the guardian pause, with no IC: each change is checked
//! against the state an overlay shows, written there, and recorded by one event.
//!
//! The canister's validators apply the changes of a whole proposal to one scratch overlay, in
//! the order of its list, so every change sees the ones before it. Its executors apply them
//! again at execution time, each on the stored state, and commit each event with the rows it
//! wrote. The canister checks what depends on its own settings (the limit ranges, the number
//! of guardians and of fee tiers) and reads the ledgers; everything else is here.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use candid::Principal;

use crate::events::{EventKind, PauseBy, TokenFeeBy};
use crate::journal::{check_recipient, RecipientError, WithdrawalAmounts};
use crate::store::{Overlay, OverlayError, Store};
use crate::types::{
    Account, Config, EventId, FeeTier, LedgerKind, Limits, PauseState, PauseSwitch, TokenId,
    TokenInfo, TokenPauseBy,
};

/// The longest token symbol an approval accepts, in bytes. Events and voter texts repeat the
/// symbol, so it stays short.
pub const MAX_SYMBOL_BYTES: usize = 32;

/// The highest fee a new fee tier may charge: 100_000 pips, 10% of every swap.
pub const MAX_TIER_FEE_PIPS: u32 = 100_000;

/// The protocol fee divisors besides 0 (off): the protocol takes 1/4 to 1/10 of every swap
/// fee.
pub const PROTOCOL_FEE_DIVISORS: RangeInclusive<u8> = 4..=10;

/// The standards a ledger must list to be approved.
pub const REQUIRED_STANDARDS: [&str; 2] = ["ICRC-1", "ICRC-2"];

/// The format characters, General_Category Cf of Unicode 17.0: 170 code points. They are
/// invisible, and some turn the text around them (the bidi overrides and isolates).
const FORMAT_CHARACTERS: [RangeInclusive<char>; 21] = [
    '\u{00AD}'..='\u{00AD}',
    '\u{0600}'..='\u{0605}',
    '\u{061C}'..='\u{061C}',
    '\u{06DD}'..='\u{06DD}',
    '\u{070F}'..='\u{070F}',
    '\u{0890}'..='\u{0891}',
    '\u{08E2}'..='\u{08E2}',
    '\u{180E}'..='\u{180E}',
    '\u{200B}'..='\u{200F}',
    '\u{202A}'..='\u{202E}',
    '\u{2060}'..='\u{2064}',
    '\u{2066}'..='\u{206F}',
    '\u{FEFF}'..='\u{FEFF}',
    '\u{FFF9}'..='\u{FFFB}',
    '\u{110BD}'..='\u{110BD}',
    '\u{110CD}'..='\u{110CD}',
    '\u{13430}'..='\u{1343F}',
    '\u{1BCA0}'..='\u{1BCA3}',
    '\u{1D173}'..='\u{1D17A}',
    '\u{E0001}'..='\u{E0001}',
    '\u{E0020}'..='\u{E007F}',
];

/// The default ignorable code points, Default_Ignorable_Code_Point of DerivedCoreProperties in
/// Unicode 17.0, line by line: 4174 code points that a text shows as nothing, such as the
/// Hangul fillers, the variation selectors and the tags.
const DEFAULT_IGNORABLE: [RangeInclusive<char>; 27] = [
    '\u{00AD}'..='\u{00AD}',
    '\u{034F}'..='\u{034F}',
    '\u{061C}'..='\u{061C}',
    '\u{115F}'..='\u{1160}',
    '\u{17B4}'..='\u{17B5}',
    '\u{180B}'..='\u{180D}',
    '\u{180E}'..='\u{180E}',
    '\u{180F}'..='\u{180F}',
    '\u{200B}'..='\u{200F}',
    '\u{202A}'..='\u{202E}',
    '\u{2060}'..='\u{2064}',
    '\u{2065}'..='\u{2065}',
    '\u{2066}'..='\u{206F}',
    '\u{3164}'..='\u{3164}',
    '\u{FE00}'..='\u{FE0F}',
    '\u{FEFF}'..='\u{FEFF}',
    '\u{FFA0}'..='\u{FFA0}',
    '\u{FFF0}'..='\u{FFF8}',
    '\u{1BCA0}'..='\u{1BCA3}',
    '\u{1D173}'..='\u{1D17A}',
    '\u{E0000}'..='\u{E0000}',
    '\u{E0001}'..='\u{E0001}',
    '\u{E0002}'..='\u{E001F}',
    '\u{E0020}'..='\u{E007F}',
    '\u{E0080}'..='\u{E00FF}',
    '\u{E0100}'..='\u{E01EF}',
    '\u{E01F0}'..='\u{E0FFF}',
];

/// Whether `character` is hidden from a reader or changes how the text around it reads.
/// Exactly these, as of Unicode 17.0:
/// - the control characters, General_Category Cc (U+0000 to U+001F and U+007F to U+009F, the
///   newline among them);
/// - the format characters, General_Category Cf (`FORMAT_CHARACTERS`, the bidi overrides and
///   isolates and the zero width characters among them);
/// - the line separator U+2028 and the paragraph separator U+2029;
/// - the default ignorable code points, Default_Ignorable_Code_Point (`DEFAULT_IGNORABLE`, the
///   Hangul fillers such as U+3164, the variation selectors such as U+FE0F, and the tags among
///   them).
///
/// In a token symbol one could add a fake line to the text voters read, turn it around, or
/// make one symbol look like another: "ckBTC\u{3164}" shows as "ckBTC".
pub fn is_hidden(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{2028}' | '\u{2029}')
        || FORMAT_CHARACTERS
            .iter()
            .chain(&DEFAULT_IGNORABLE)
            .any(|range| range.contains(&character))
}

/// The values an ApproveToken proposal states. The ledger must report the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub ledger: Principal,
    pub symbol: String,
    pub decimals: u8,
    pub fee: u128,
    pub ledger_kind: LedgerKind,
}

/// What a ledger answered when the DEX read it for an approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerFacts {
    pub symbol: String,
    pub decimals: u8,
    pub fee: u128,
    pub minting_account: Option<Account>,
    /// The names `icrc1_supported_standards` lists.
    pub standards: Vec<String>,
    /// The ledger's controllers and module hash, from the management canister.
    pub controllers: Vec<Principal>,
    pub module_hash: Option<[u8; 32]>,
}

/// What a SetPaused action sets: each switch given a value takes it, the others stay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseUpdate {
    pub swaps: Option<bool>,
    pub add_liquidity: Option<bool>,
    pub remove_liquidity: Option<bool>,
    pub deposits: Option<bool>,
    pub withdrawals: Option<bool>,
}

impl PauseUpdate {
    /// Every switch with the value this update gives it, in the order of `PauseState`.
    pub fn switches(&self) -> [(PauseSwitch, Option<bool>); 5] {
        [
            (PauseSwitch::Swaps, self.swaps),
            (PauseSwitch::AddLiquidity, self.add_liquidity),
            (PauseSwitch::RemoveLiquidity, self.remove_liquidity),
            (PauseSwitch::Deposits, self.deposits),
            (PauseSwitch::Withdrawals, self.withdrawals),
        ]
    }

    /// The switches after this update of `paused`. Refuses an update that sets no switch.
    pub fn apply(&self, mut paused: PauseState) -> Result<PauseState, ActionError> {
        let set: Vec<(PauseSwitch, bool)> = self
            .switches()
            .into_iter()
            .filter_map(|(switch, value)| Some((switch, value?)))
            .collect();
        if set.is_empty() {
            return Err(ActionError::NoSwitchSet);
        }
        for (switch, value) in set {
            paused.set(switch, value);
        }
        Ok(paused)
    }
}

/// What a guardian key asks to pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseTarget {
    Switch(PauseSwitch),
    /// The token whose ledger this is.
    Token(Principal),
}

/// One change of the DEX's settings, recorded by one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The facts are boxed: they are far larger than every other change.
    ApproveToken {
        approval: Approval,
        facts: Box<LedgerFacts>,
    },
    AddFeeTier(FeeTier),
    /// The canister checked the ranges.
    SetLimits(Limits),
    SetProtocolFee {
        divisor: u8,
    },
    SetPaused {
        paused: PauseState,
        by: PauseBy,
    },
    /// The canister checked the list.
    SetGuardians(Vec<Principal>),
    SetTokenPaused {
        token: TokenId,
        paused: bool,
        by: TokenPauseBy,
    },
    /// Stores `fee`, read from the token's ledger, even when it is the fee the DEX has.
    UpdateTokenFee {
        token: TokenId,
        fee: u128,
        by: TokenFeeBy,
    },
}

/// Why a governance change is refused. Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    AlreadyApproved {
        ledger: Principal,
    },
    NotApproved {
        ledger: Principal,
    },
    /// A change names a token that has no row.
    UnknownToken(TokenId),
    /// The ledger does not list a standard of `REQUIRED_STANDARDS`.
    MissingStandard {
        name: &'static str,
    },
    /// The ledger's symbol is longer than `MAX_SYMBOL_BYTES`.
    SymbolTooLong {
        bytes: usize,
    },
    /// The ledger's symbol holds `character`, which `is_hidden`.
    SymbolHiddenCharacter {
        character: char,
    },
    /// The ledger's symbol is not the one the proposal states.
    SymbolMismatch {
        expected: String,
        found: String,
    },
    DecimalsMismatch {
        expected: u8,
        found: u8,
    },
    FeeMismatch {
        expected: u128,
        found: u128,
    },
    /// A new tier's fee must be 1 to `MAX_TIER_FEE_PIPS` pips.
    TierFeeOutOfRange {
        pips: u32,
    },
    TierExists {
        pips: u32,
    },
    /// The protocol fee divisor must be 0 or in `PROTOCOL_FEE_DIVISORS`.
    ProtocolFeeDivisor {
        divisor: u8,
    },
    /// A SetPaused action that sets no switch.
    NoSwitchSet,
    /// The change writes only what the config holds: the same limits, protocol fee divisor or
    /// pause switches, or the same guardians in any order.
    ChangesNothing,
    /// The token is already paused (`paused` true) or already running.
    TokenPauseUnchanged {
        paused: bool,
    },
    WithdrawalsPaused,
    TokenPaused,
    RecipientNotAllowed(RecipientError),
    AmountZero,
    AmountTooLarge,
    /// All of the protocol fees would not even pay the ledger fee.
    NothingToCollect {
        fees: u128,
        fee: u128,
    },
    Overlay(OverlayError),
}

/// The approved token whose ledger is `ledger`.
pub fn approved_token(
    store: &impl Store,
    ledger: &Principal,
) -> Result<(TokenId, TokenInfo), ActionError> {
    store
        .token_by_ledger(ledger)
        .and_then(|id| Some((id, store.token(id)?)))
        .ok_or(ActionError::NotApproved { ledger: *ledger })
}

/// Checks a ledger's answers against an approval: ICRC-1 and ICRC-2 listed, a symbol of at
/// most `MAX_SYMBOL_BYTES` with no hidden character, and exactly the symbol, decimals and fee
/// the proposal states.
pub fn check_ledger_facts(approval: &Approval, facts: &LedgerFacts) -> Result<(), ActionError> {
    if let Some(name) = REQUIRED_STANDARDS
        .into_iter()
        .find(|name| !facts.standards.iter().any(|listed| listed == name))
    {
        return Err(ActionError::MissingStandard { name });
    }
    if facts.symbol.len() > MAX_SYMBOL_BYTES {
        return Err(ActionError::SymbolTooLong {
            bytes: facts.symbol.len(),
        });
    }
    if let Some(character) = facts.symbol.chars().find(|character| is_hidden(*character)) {
        return Err(ActionError::SymbolHiddenCharacter { character });
    }
    if facts.symbol != approval.symbol {
        return Err(ActionError::SymbolMismatch {
            expected: approval.symbol.clone(),
            found: facts.symbol.clone(),
        });
    }
    if facts.decimals != approval.decimals {
        return Err(ActionError::DecimalsMismatch {
            expected: approval.decimals,
            found: facts.decimals,
        });
    }
    if facts.fee != approval.fee {
        return Err(ActionError::FeeMismatch {
            expected: approval.fee,
            found: facts.fee,
        });
    }
    Ok(())
}

/// Whether the state `store` shows already has what `change` would write, so the change would
/// do nothing: an approval of a ledger approved with the symbol, decimals, fee and kind it
/// states, a fee tier that exists with its tick spacing, a token pause or unpause of a token
/// already in that state, or limits, a protocol fee divisor, pause switches or guardians (in
/// any order) the config holds. An update of a token's fee is never done: it is written even
/// when the fee is the same.
///
/// `apply_change` refuses every change that is done. An executor skips it instead: another
/// proposal or a guardian key may have reached the state between submission and execution,
/// and that must not fail the proposal.
pub fn already_done(store: &impl Store, change: &Change) -> bool {
    match change {
        Change::ApproveToken { approval, .. } => {
            approved_token(store, &approval.ledger).is_ok_and(|(_, row)| {
                row.symbol == approval.symbol
                    && row.decimals == approval.decimals
                    && row.fee == approval.fee
                    && row.ledger_kind == approval.ledger_kind
            })
        }
        Change::AddFeeTier(tier) => store.config().fee_tier(tier.fee.pips()) == Some(*tier),
        Change::SetTokenPaused { token, paused, .. } => {
            store.token(*token).is_some_and(|row| row.paused == *paused)
        }
        Change::SetLimits(_)
        | Change::SetProtocolFee { .. }
        | Change::SetPaused { .. }
        | Change::SetGuardians(_) => config_unchanged(store, change),
        Change::UpdateTokenFee { .. } => false,
    }
}

/// Whether `change` sets the config to what it holds: the same limits, protocol fee divisor
/// or pause switches, or the same guardians in any order. A change of anything else is not a
/// change of the config.
fn config_unchanged(store: &impl Store, change: &Change) -> bool {
    match change {
        Change::SetLimits(limits) => store.config().limits == *limits,
        Change::SetProtocolFee { divisor } => store.config().protocol_fee_divisor == *divisor,
        Change::SetPaused { paused, .. } => store.config().paused == *paused,
        Change::SetGuardians(guardians) => {
            let held: BTreeSet<Principal> = store.config().guardians.into_iter().collect();
            held == guardians.iter().copied().collect()
        }
        Change::ApproveToken { .. }
        | Change::AddFeeTier(_)
        | Change::SetTokenPaused { .. }
        | Change::UpdateTokenFee { .. } => false,
    }
}

/// Writes `change` into `overlay` after checking it against the state the overlay shows, and
/// returns the event that records it; `event` is that event's number. A change of the config
/// that would write only what it holds is refused.
pub fn apply_change<S: Store>(
    overlay: &mut Overlay<S>,
    change: &Change,
    event: EventId,
) -> Result<EventKind, ActionError> {
    if config_unchanged(overlay, change) {
        return Err(ActionError::ChangesNothing);
    }
    match change {
        Change::ApproveToken { approval, facts } => approve_token(overlay, approval, facts, event),
        Change::AddFeeTier(tier) => add_fee_tier(overlay, *tier),
        Change::SetLimits(limits) => {
            let limits = *limits;
            update_config(overlay, |config| config.limits = limits);
            Ok(EventKind::LimitsSet { limits })
        }
        Change::SetProtocolFee { divisor } => set_protocol_fee(overlay, *divisor),
        Change::SetPaused { paused, by } => {
            let paused = *paused;
            update_config(overlay, |config| config.paused = paused);
            Ok(EventKind::PauseChanged { by: *by, paused })
        }
        Change::SetGuardians(guardians) => {
            update_config(overlay, |config| config.guardians.clone_from(guardians));
            Ok(EventKind::GuardiansChanged {
                guardians: guardians.clone(),
            })
        }
        Change::SetTokenPaused { token, paused, by } => {
            set_token_paused(overlay, *token, *paused, *by)
        }
        Change::UpdateTokenFee { token, fee, by } => update_token_fee(overlay, *token, *fee, *by),
    }
}

fn update_config<S: Store>(overlay: &mut Overlay<S>, change: impl FnOnce(&mut Config)) {
    let mut config = overlay.config();
    change(&mut config);
    overlay.set_config(config);
}

fn approve_token<S: Store>(
    overlay: &mut Overlay<S>,
    approval: &Approval,
    facts: &LedgerFacts,
    event: EventId,
) -> Result<EventKind, ActionError> {
    let ledger = approval.ledger;
    if overlay.token_by_ledger(&ledger).is_some() {
        return Err(ActionError::AlreadyApproved { ledger });
    }
    check_ledger_facts(approval, facts)?;
    let token = overlay.alloc_token_id().map_err(ActionError::Overlay)?;
    overlay.set_token(
        token,
        TokenInfo {
            ledger,
            symbol: facts.symbol.clone(),
            decimals: facts.decimals,
            fee: facts.fee,
            minting_account: facts.minting_account,
            approved_event: event,
            paused: false,
            ledger_kind: approval.ledger_kind,
            ledger_module_hash: facts.module_hash,
            ledger_controllers: facts.controllers.clone(),
            paused_by: None,
        },
    );
    Ok(EventKind::TokenApproved {
        token,
        ledger,
        symbol: facts.symbol.clone(),
        decimals: facts.decimals,
        fee: facts.fee,
        minting_account: facts.minting_account,
        ledger_kind: approval.ledger_kind,
        ledger_controllers: facts.controllers.clone(),
        ledger_module_hash: facts.module_hash,
    })
}

/// Checks a tier's fee as AddFeeTier does: 1 to `MAX_TIER_FEE_PIPS` pips. The install checks
/// its tiers with it too.
pub fn check_tier_fee(tier: FeeTier) -> Result<(), ActionError> {
    let pips = tier.fee.pips();
    if (1..=MAX_TIER_FEE_PIPS).contains(&pips) {
        Ok(())
    } else {
        Err(ActionError::TierFeeOutOfRange { pips })
    }
}

fn add_fee_tier<S: Store>(
    overlay: &mut Overlay<S>,
    tier: FeeTier,
) -> Result<EventKind, ActionError> {
    check_tier_fee(tier)?;
    let pips = tier.fee.pips();
    let mut config = overlay.config();
    if config.fee_tier(pips).is_some() {
        return Err(ActionError::TierExists { pips });
    }
    config.fee_tiers.push(tier);
    overlay.set_config(config);
    Ok(EventKind::FeeTierAdded {
        fee: tier.fee,
        tick_spacing: tier.tick_spacing,
    })
}

fn set_protocol_fee<S: Store>(
    overlay: &mut Overlay<S>,
    divisor: u8,
) -> Result<EventKind, ActionError> {
    if divisor != 0 && !PROTOCOL_FEE_DIVISORS.contains(&divisor) {
        return Err(ActionError::ProtocolFeeDivisor { divisor });
    }
    update_config(overlay, |config| config.protocol_fee_divisor = divisor);
    Ok(EventKind::ProtocolFeeSet { divisor })
}

fn token_row<S: Store>(overlay: &Overlay<S>, token: TokenId) -> Result<TokenInfo, ActionError> {
    overlay.token(token).ok_or(ActionError::UnknownToken(token))
}

fn set_token_paused<S: Store>(
    overlay: &mut Overlay<S>,
    token: TokenId,
    paused: bool,
    by: TokenPauseBy,
) -> Result<EventKind, ActionError> {
    let row = token_row(overlay, token)?;
    if row.paused == paused {
        return Err(ActionError::TokenPauseUnchanged { paused });
    }
    overlay.set_token(token, row.with_pause(paused.then_some(by)));
    Ok(EventKind::TokenPauseChanged { token, paused, by })
}

fn update_token_fee<S: Store>(
    overlay: &mut Overlay<S>,
    token: TokenId,
    fee: u128,
    by: TokenFeeBy,
) -> Result<EventKind, ActionError> {
    let row = token_row(overlay, token)?;
    let old_fee = row.fee;
    overlay.set_token(token, TokenInfo { fee, ..row });
    Ok(EventKind::TokenFeeUpdated {
        token,
        old_fee,
        new_fee: fee,
        by,
    })
}

/// A guardian pause names a ledger that no approved token has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnapprovedLedger(pub Principal);

/// The changes of a guardian key's pause: the switches it names that still run, in one
/// change, then each token it names that still runs, once. Targets already paused change
/// nothing. Refuses a ledger no approved token has.
pub fn guardian_changes(
    store: &impl Store,
    targets: &[PauseTarget],
) -> Result<Vec<Change>, UnapprovedLedger> {
    let before = store.config().paused;
    let mut paused = before;
    let mut tokens = Vec::new();
    let mut seen = BTreeSet::new();
    for target in targets {
        match target {
            PauseTarget::Switch(switch) => paused.set(*switch, true),
            PauseTarget::Token(ledger) => {
                let (token, info) =
                    approved_token(store, ledger).map_err(|_| UnapprovedLedger(*ledger))?;
                if !info.paused && seen.insert(token) {
                    tokens.push(Change::SetTokenPaused {
                        token,
                        paused: true,
                        by: TokenPauseBy::Guardian,
                    });
                }
            }
        }
    }
    let switches = (paused != before).then_some(Change::SetPaused {
        paused,
        by: PauseBy::Guardian,
    });
    Ok(switches.into_iter().chain(tokens).collect())
}

/// Takes the withdrawal that collects protocol fees of `token` for `to` from those fees in
/// `overlay`: `amount` lands, and the fees pay `amount + fee`. No amount means all of them, so
/// what lands is the fees less the ledger fee. Refused while withdrawals or the token are
/// paused, for a recipient no withdrawal may have, and when the fees cannot pay. The caller
/// writes the withdrawal's record in the same overlay.
pub fn take_protocol_fees<S: Store>(
    overlay: &mut Overlay<S>,
    token: TokenId,
    amount: Option<u128>,
    to: &Account,
    dex: &Principal,
) -> Result<WithdrawalAmounts, ActionError> {
    let info = token_row(overlay, token)?;
    if overlay.config().paused.withdrawals {
        return Err(ActionError::WithdrawalsPaused);
    }
    if info.paused {
        return Err(ActionError::TokenPaused);
    }
    check_recipient(to, dex, info.minting_account.as_ref())
        .map_err(ActionError::RecipientNotAllowed)?;
    let fees = overlay.protocol_fees(token);
    let fee = info.fee;
    let amount = match amount {
        Some(0) => return Err(ActionError::AmountZero),
        Some(amount) => amount,
        None => fees
            .checked_sub(fee)
            .filter(|rest| *rest > 0)
            .ok_or(ActionError::NothingToCollect { fees, fee })?,
    };
    let amounts = WithdrawalAmounts { amount, fee };
    let total = amounts.total().ok_or(ActionError::AmountTooLarge)?;
    overlay
        .sub_protocol_fees(token, total)
        .map_err(ActionError::Overlay)?;
    Ok(amounts)
}

#[cfg(test)]
mod tests;
