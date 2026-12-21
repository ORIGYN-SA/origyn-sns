//! The actions of one proposal as checked steps and the text voters read.
//!
//! `plan` applies every action, in the order of its list, to one scratch overlay of the
//! state, so each action is checked against the state plus the actions before it. Before
//! the ledger reads it runs on the values the proposal states (`Read::Unread`), so every
//! check that needs no ledger refuses before the DEX calls one. A step is one state change
//! with one event; the executor commits each step again on the stored state.
//!
//! An action that would change nothing, because the DEX already has its target state, is
//! refused by a validator. An executor skips it instead (`already_done`): a guardian key or
//! another proposal may have reached that state during the vote, and the proposal's other
//! actions must still run. The plan after the reads checks every action again, also one the
//! plan before them skipped: the state may change while the DEX waits for the ledgers.

use candid::Principal;
use swapic_dex_api_canister::{LimitsUpdate, SafetyAction, SettingsAction, TreasuryAction};
use swapic_dex_core::events::{EventKind, PauseBy, TokenFeeBy};
use swapic_dex_core::governance::{
    already_done, apply_change, approved_token, is_hidden, take_protocol_fees, ActionError,
    Approval, Change, LedgerFacts, PauseUpdate, MAX_SYMBOL_BYTES, REQUIRED_STANDARDS,
};
use swapic_dex_core::journal::{Owner, Purpose, RecipientError, TransferRecord, WithdrawalAmounts};
use swapic_dex_core::store::{Overlay, OverlayError, Store};
use swapic_dex_core::types::{
    Account, AccountError, EventId, Limits, TokenId, TokenInfo, TokenPauseBy,
};

use super::reads::ReadError;
use super::text;
use crate::custody::{add_withdrawal, NewWithdrawal, SaveError};
use crate::state::config::{
    check_guardians, check_limits, GuardianListError, LimitError, MAX_FEE_TIERS, MAX_GUARDIANS,
};
use crate::wire::{
    account_from_wire, fee_tier_from_wire, ledger_kind_from_wire, u128_from_nat, FeeTierError,
};

/// The most controllers a canister has, so the most an ApproveToken proposal pins.
pub const MAX_LEDGER_CONTROLLERS: usize = 10;

/// One action of a proposal, of any of the three groups.
#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    Settings(&'a SettingsAction),
    Safety(&'a SafetyAction),
    Treasury(&'a TreasuryAction),
}

/// What an action reads from a ledger before it can be checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Everything an approval checks.
    Facts(Principal),
    /// The ledger's fee.
    Fee(Principal),
}

/// What the DEX read for one action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// Nothing yet: the action takes the values its proposal states, or the fee the DEX holds.
    Unread,
    Facts(Result<LedgerFacts, ReadError>),
    /// The fee the ledger answered, and the fee the DEX held for the token when the read
    /// began (`None` without a token).
    Fee {
        fee: Result<u128, ReadError>,
        held: Option<u128>,
    },
    /// Nothing: the executor's plan before the reads found the action done, so its ledger was
    /// not read. Still done, the action stays skipped. No longer done, it is planned when it
    /// needs no read, and refused (`ChangedDuringReads`) when it needs the read it skipped.
    Skip,
}

/// One state change of a proposal, committed with one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Change(Change),
    /// A withdrawal from the protocol fees of `token` to `to`: `amount`, or with no amount all
    /// of them less the ledger fee.
    Collect {
        token: TokenId,
        amount: Option<u128>,
        to: Account,
    },
}

/// The checked steps of one action, and the text voters read for it. An action the executor
/// skips has no steps; every other action has at least one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub steps: Vec<Step>,
    pub text: String,
}

impl Planned {
    /// An action the executor skips: the DEX already has its target state.
    fn skipped() -> Self {
        Self {
            steps: Vec::new(),
            text: "Already done.".to_owned(),
        }
    }

    pub fn is_skipped(&self) -> bool {
        self.steps.is_empty()
    }
}

/// What a step wrote: its event, and the withdrawal record of a collection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub kind: EventKind,
    pub record: Option<TransferRecord>,
}

/// Who plans a list: a validator, which refuses an action whose target state the DEX already
/// has, or an executor, which skips it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Validation,
    Execution,
}

/// The DEX, the moment and the stage a plan is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context {
    pub dex: Principal,
    /// The number the event of the first step gets.
    pub first_event: EventId,
    pub now: u64,
    pub stage: Stage,
}

/// Why an action cannot be planned. Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A rule of the DEX refuses the change.
    Rule(ActionError),
    /// A ledger read failed, or the ledger answered what no ICRC ledger answers.
    Read(ReadError),
    /// The action needs a ledger read that was not made.
    NotRead,
    /// The proposal's fee does not fit 128 bits.
    FeeTooLarge,
    /// The proposal's symbol is longer than `MAX_SYMBOL_BYTES`.
    SymbolTooLong {
        bytes: usize,
    },
    /// The proposal's symbol holds `character`, which `is_hidden`.
    SymbolHiddenCharacter {
        character: char,
    },
    /// The module hash the proposal pins is not 32 bytes.
    ModuleHashLength {
        len: usize,
    },
    /// The proposal pins more than `MAX_LEDGER_CONTROLLERS` controllers.
    TooManyControllers {
        count: usize,
    },
    /// The management canister reports another module hash for the ledger, or none, than
    /// the one the proposal pins: the ledger runs other code than voters reviewed.
    ModuleHashMismatch {
        expected: [u8; 32],
        found: Option<[u8; 32]>,
    },
    /// The management canister reports other controllers for the ledger than the proposal
    /// pins.
    ControllersMismatch {
        expected: Vec<Principal>,
        found: Vec<Principal>,
    },
    /// The plan before the reads found the action done and skipped its ledger read; the state
    /// changed while the DEX waited for the other ledgers, and the action now needs that read.
    ChangedDuringReads,
    FeeTier(FeeTierError),
    /// The DEX has `MAX_FEE_TIERS` tiers already.
    TooManyTiers,
    /// A SetLimits action that sets no limit.
    NoLimitSet,
    Limit(LimitError),
    Guardians(GuardianListError),
    /// The DEX cannot be its own guardian.
    GuardianIsDex,
    /// The recipient's subaccount is not 32 bytes.
    Account(AccountError),
    /// The withdrawal record could not be written.
    Save(SaveError),
}

/// The action at `index` of the list cannot be planned. The problem is boxed: it is large,
/// and a refusal travels as the error of every planning call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub index: usize,
    pub name: &'static str,
    pub problem: Box<Problem>,
}

impl Action<'_> {
    /// The name of the action's variant.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Settings(SettingsAction::ApproveToken { .. }) => "ApproveToken",
            Self::Settings(SettingsAction::AddFeeTier(_)) => "AddFeeTier",
            Self::Settings(SettingsAction::RefreshTokenFee { .. }) => "RefreshTokenFee",
            Self::Settings(SettingsAction::SetLimits(_)) => "SetLimits",
            Self::Settings(SettingsAction::SetProtocolFee { .. }) => "SetProtocolFee",
            Self::Safety(SafetyAction::SetPaused { .. }) => "SetPaused",
            Self::Safety(SafetyAction::SetGuardians { .. }) => "SetGuardians",
            Self::Safety(SafetyAction::SetTokenPaused { .. }) => "SetTokenPaused",
            Self::Treasury(TreasuryAction::CollectProtocolFees { .. }) => "CollectProtocolFees",
        }
    }

    /// What the action reads from a ledger: an approval reads everything it checks, a fee
    /// refresh and an unpause read the fee.
    pub fn target(&self) -> Option<Target> {
        match self {
            Self::Settings(SettingsAction::ApproveToken { ledger, .. }) => {
                Some(Target::Facts(*ledger))
            }
            Self::Settings(SettingsAction::RefreshTokenFee { ledger })
            | Self::Safety(SafetyAction::SetTokenPaused {
                ledger,
                paused: false,
            }) => Some(Target::Fee(*ledger)),
            _ => None,
        }
    }
}

/// Plans each action with what was read for it, in order, on one scratch overlay of `store`.
pub fn plan<S: Store>(
    store: &S,
    context: Context,
    actions: &[(Action<'_>, Read)],
) -> Result<Vec<Planned>, Refused> {
    let mut planner = Planner {
        store,
        overlay: Overlay::new(store),
        context,
        next_event: context.first_event,
    };
    actions
        .iter()
        .enumerate()
        .map(|(index, (action, read))| {
            planner.action(action, read).map_err(|problem| Refused {
                index,
                name: action.name(),
                problem: Box::new(problem),
            })
        })
        .collect()
}

/// Applies `step` to `overlay` as event `event` at `now`, after checking it.
pub fn apply_step<S: Store>(
    overlay: &mut Overlay<S>,
    step: &Step,
    event: EventId,
    now: u64,
    dex: Principal,
) -> Result<Applied, Problem> {
    match step {
        Step::Change(change) => Ok(Applied {
            kind: apply_change(overlay, change, event).map_err(Problem::Rule)?,
            record: None,
        }),
        Step::Collect { token, amount, to } => {
            let collected = collect(overlay, *token, *amount, *to, (event, now, dex))?;
            Ok(Applied {
                kind: collected.kind,
                record: Some(collected.record),
            })
        }
    }
}

/// A collection written into an overlay.
struct Collected {
    kind: EventKind,
    record: TransferRecord,
    amounts: WithdrawalAmounts,
}

/// Takes `amount + fee` from the protocol fees of `token` and writes the withdrawal record
/// that sends `amount` to `to`, for the event `event` at `now`.
fn collect<S: Store>(
    overlay: &mut Overlay<S>,
    token: TokenId,
    amount: Option<u128>,
    to: Account,
    (event, now, dex): (EventId, u64, Principal),
) -> Result<Collected, Problem> {
    let amounts = take_protocol_fees(overlay, token, amount, &to, &dex).map_err(Problem::Rule)?;
    let withdrawal = NewWithdrawal {
        token,
        to,
        owner: Owner::Protocol,
        amounts,
        purpose: Purpose::ProtocolFees,
    };
    let record = add_withdrawal(overlay, &withdrawal, event, now).map_err(Problem::Save)?;
    let kind = EventKind::ProtocolFeesCollected {
        token,
        amount: amounts.amount,
        to,
        transfer: record.id,
        fee: amounts.fee,
    };
    Ok(Collected {
        kind,
        record,
        amounts,
    })
}

/// The code and the controllers an ApproveToken proposal pins, so that voters approve the
/// ledger they reviewed: the management canister must report exactly this module hash and
/// these controllers, in any order, when the proposal executes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pins {
    module_hash: [u8; 32],
    controllers: Vec<Principal>,
}

impl Pins {
    fn from_wire(module_hash: &[u8], controllers: &[Principal]) -> Result<Self, Problem> {
        let module_hash =
            <[u8; 32]>::try_from(module_hash).map_err(|_| Problem::ModuleHashLength {
                len: module_hash.len(),
            })?;
        if controllers.len() > MAX_LEDGER_CONTROLLERS {
            return Err(Problem::TooManyControllers {
                count: controllers.len(),
            });
        }
        Ok(Self {
            module_hash,
            controllers: controllers.to_vec(),
        })
    }

    /// Refuses `facts` unless the ledger has the pinned module hash and controllers. The
    /// controllers are compared in any order, each as often as it is named.
    fn check(&self, facts: &LedgerFacts) -> Result<(), Problem> {
        if facts.module_hash != Some(self.module_hash) {
            return Err(Problem::ModuleHashMismatch {
                expected: self.module_hash,
                found: facts.module_hash,
            });
        }
        let sorted = |list: &[Principal]| {
            let mut list = list.to_vec();
            list.sort();
            list
        };
        if sorted(&facts.controllers) != sorted(&self.controllers) {
            return Err(Problem::ControllersMismatch {
                expected: self.controllers.clone(),
                found: facts.controllers.clone(),
            });
        }
        Ok(())
    }
}

/// The values the proposal states and pins, as if the ledger had answered them, for the
/// checks before the reads.
fn expected_facts(approval: &Approval, pins: &Pins) -> LedgerFacts {
    LedgerFacts {
        symbol: approval.symbol.clone(),
        decimals: approval.decimals,
        fee: approval.fee,
        minting_account: None,
        standards: REQUIRED_STANDARDS.map(str::to_owned).to_vec(),
        controllers: pins.controllers.clone(),
        module_hash: Some(pins.module_hash),
    }
}

/// What a SetLimits action gives each limit, in the order of `limit_ranges`.
fn limit_values(update: &LimitsUpdate) -> [Option<u32>; 11] {
    [
        update.max_swap_steps,
        update.max_quote_routes,
        update.max_quote_steps,
        update.max_page_size,
        update.max_events_per_page,
        update.max_in_flight_per_caller,
        update.max_in_flight_total,
        update.max_open_transfers_per_token,
        update.ledger_call_timeout_seconds,
        update.settle_interval_seconds,
        update.settle_batch,
    ]
}

/// `limits` with every value `update` sets.
fn updated_limits(limits: Limits, update: &LimitsUpdate) -> Limits {
    Limits {
        max_swap_steps: update.max_swap_steps.unwrap_or(limits.max_swap_steps),
        max_quote_routes: update.max_quote_routes.unwrap_or(limits.max_quote_routes),
        max_quote_steps: update.max_quote_steps.unwrap_or(limits.max_quote_steps),
        max_page_size: update.max_page_size.unwrap_or(limits.max_page_size),
        max_events_per_page: update
            .max_events_per_page
            .unwrap_or(limits.max_events_per_page),
        max_in_flight_per_caller: update
            .max_in_flight_per_caller
            .unwrap_or(limits.max_in_flight_per_caller),
        max_in_flight_total: update
            .max_in_flight_total
            .unwrap_or(limits.max_in_flight_total),
        max_open_transfers_per_token: update
            .max_open_transfers_per_token
            .unwrap_or(limits.max_open_transfers_per_token),
        ledger_call_timeout_seconds: update
            .ledger_call_timeout_seconds
            .unwrap_or(limits.ledger_call_timeout_seconds),
        settle_interval_seconds: update
            .settle_interval_seconds
            .unwrap_or(limits.settle_interval_seconds),
        settle_batch: update.settle_batch.unwrap_or(limits.settle_batch),
    }
}

struct Planner<'a, S: Store> {
    /// The state the plan starts from, without the changes of the actions before.
    store: &'a S,
    overlay: Overlay<'a, S>,
    context: Context,
    next_event: EventId,
}

impl<S: Store> Planner<'_, S> {
    fn take_event(&mut self) -> EventId {
        let event = self.next_event;
        self.next_event = EventId(event.0.saturating_add(1));
        event
    }

    /// Applies `steps` in order and plans them with `text`.
    fn steps(&mut self, steps: Vec<Step>, text: String) -> Result<Planned, Problem> {
        for step in &steps {
            let event = self.take_event();
            let context = self.context;
            apply_step(&mut self.overlay, step, event, context.now, context.dex)?;
        }
        Ok(Planned { steps, text })
    }

    fn change(&mut self, change: Change, text: String) -> Result<Planned, Problem> {
        self.steps(vec![Step::Change(change)], text)
    }

    /// `change` with `text`, or nothing when the plan skips it.
    fn change_unless_done(&mut self, change: Change, text: String) -> Result<Planned, Problem> {
        if self.skips(&change) {
            return Ok(Planned::skipped());
        }
        self.change(change, text)
    }

    fn token(&self, ledger: &Principal) -> Result<(TokenId, TokenInfo), Problem> {
        approved_token(&self.overlay, ledger).map_err(Problem::Rule)
    }

    /// The fee to store for `token`: the fee read, or before the reads `current`, the fee the
    /// DEX holds. `None` when the DEX stored another fee for the token while its ledger was
    /// read: custody learned that fee from the ledger meanwhile, and the read may be the
    /// older of the two. An executor then keeps the stored fee. Only executors read; a plan of
    /// another stage that holds a read refuses it.
    fn fee_to_store(
        &self,
        read: &Read,
        token: TokenId,
        current: u128,
    ) -> Result<Option<u128>, Problem> {
        match read {
            Read::Unread => Ok(Some(current)),
            Read::Fee { fee, held } => {
                let fee = fee.clone().map_err(Problem::Read)?;
                if self.store.token(token).map(|row| row.fee) == *held {
                    Ok(Some(fee))
                } else if self.context.stage == Stage::Execution {
                    Ok(None)
                } else {
                    Err(Problem::ChangedDuringReads)
                }
            }
            Read::Facts(_) => Err(Problem::NotRead),
            Read::Skip => Err(Problem::ChangedDuringReads),
        }
    }

    /// Whether the plan skips `change`: an executor's plan, and the DEX already has what
    /// `change` would write.
    fn skips(&self, change: &Change) -> bool {
        self.context.stage == Stage::Execution && already_done(&self.overlay, change)
    }

    fn action(&mut self, action: &Action<'_>, read: &Read) -> Result<Planned, Problem> {
        match action {
            Action::Settings(action) => self.settings(action, read),
            Action::Safety(action) => self.safety(action, read),
            Action::Treasury(TreasuryAction::CollectProtocolFees { token, amount, to }) => {
                let amount = amount
                    .as_ref()
                    .map(|amount| {
                        u128_from_nat(amount).ok_or(Problem::Rule(ActionError::AmountTooLarge))
                    })
                    .transpose()?;
                let to = account_from_wire(to).map_err(Problem::Account)?;
                self.collect_protocol_fees(token, amount, to)
            }
        }
    }

    fn settings(&mut self, action: &SettingsAction, read: &Read) -> Result<Planned, Problem> {
        match action {
            SettingsAction::ApproveToken {
                ledger,
                symbol,
                decimals,
                fee,
                ledger_kind,
                ledger_module_hash,
                ledger_controllers,
            } => {
                if symbol.len() > MAX_SYMBOL_BYTES {
                    return Err(Problem::SymbolTooLong {
                        bytes: symbol.len(),
                    });
                }
                if let Some(character) = symbol.chars().find(|character| is_hidden(*character)) {
                    return Err(Problem::SymbolHiddenCharacter { character });
                }
                let approval = Approval {
                    ledger: *ledger,
                    symbol: symbol.clone(),
                    decimals: *decimals,
                    fee: u128_from_nat(fee).ok_or(Problem::FeeTooLarge)?,
                    ledger_kind: ledger_kind_from_wire(*ledger_kind),
                };
                let pins = Pins::from_wire(ledger_module_hash, ledger_controllers)?;
                self.approve_token(approval, &pins, read)
            }
            SettingsAction::AddFeeTier(tier) => {
                let tier = fee_tier_from_wire(tier).map_err(Problem::FeeTier)?;
                let change = Change::AddFeeTier(tier);
                if self.skips(&change) {
                    return Ok(Planned::skipped());
                }
                if self.overlay.config().fee_tiers.len() >= MAX_FEE_TIERS {
                    return Err(Problem::TooManyTiers);
                }
                self.change(change, text::add_fee_tier(tier))
            }
            SettingsAction::RefreshTokenFee { ledger } => {
                let (token, info) = self.token(ledger)?;
                let Some(fee) = self.fee_to_store(read, token, info.fee)? else {
                    return Ok(Planned::skipped());
                };
                let change = Change::UpdateTokenFee {
                    token,
                    fee,
                    by: TokenFeeBy::Sns,
                };
                self.change(change, text::refresh_token_fee(&info))
            }
            SettingsAction::SetLimits(update) => self.set_limits(update),
            SettingsAction::SetProtocolFee { divisor } => {
                let old = self.overlay.config().protocol_fee_divisor;
                let text = text::set_protocol_fee(old, *divisor);
                self.change_unless_done(Change::SetProtocolFee { divisor: *divisor }, text)
            }
        }
    }

    /// An approval of the ledger the proposal pins: the ledger's answers must match what the
    /// proposal states, and its module hash and controllers what it pins.
    fn approve_token(
        &mut self,
        approval: Approval,
        pins: &Pins,
        read: &Read,
    ) -> Result<Planned, Problem> {
        let stated = Change::ApproveToken {
            approval: approval.clone(),
            facts: Box::new(expected_facts(&approval, pins)),
        };
        if self.skips(&stated) {
            return Ok(Planned::skipped());
        }
        let facts = match read {
            Read::Unread => expected_facts(&approval, pins),
            Read::Facts(facts) => facts.clone().map_err(Problem::Read)?,
            Read::Fee { .. } => return Err(Problem::NotRead),
            Read::Skip => return Err(Problem::ChangedDuringReads),
        };
        pins.check(&facts)?;
        let text = text::approve_token(&approval, &pins.module_hash, &pins.controllers);
        let facts = Box::new(facts);
        self.change(Change::ApproveToken { approval, facts }, text)
    }

    fn set_limits(&mut self, update: &LimitsUpdate) -> Result<Planned, Problem> {
        let set = limit_values(update);
        if set.iter().all(Option::is_none) {
            return Err(Problem::NoLimitSet);
        }
        let old = self.overlay.config().limits;
        let new = updated_limits(old, update);
        check_limits(&new).map_err(Problem::Limit)?;
        self.change_unless_done(Change::SetLimits(new), text::set_limits(&old, &new, &set))
    }

    fn safety(&mut self, action: &SafetyAction, read: &Read) -> Result<Planned, Problem> {
        match action {
            SafetyAction::SetPaused {
                swaps,
                add_liquidity,
                remove_liquidity,
                deposits,
                withdrawals,
            } => {
                let update = PauseUpdate {
                    swaps: *swaps,
                    add_liquidity: *add_liquidity,
                    remove_liquidity: *remove_liquidity,
                    deposits: *deposits,
                    withdrawals: *withdrawals,
                };
                let old = self.overlay.config().paused;
                let paused = update.apply(old).map_err(Problem::Rule)?;
                let change = Change::SetPaused {
                    paused,
                    by: PauseBy::Sns,
                };
                self.change_unless_done(change, text::set_paused(old, &update))
            }
            SafetyAction::SetGuardians { guardians } => {
                check_guardians(guardians).map_err(Problem::Guardians)?;
                if guardians.contains(&self.context.dex) {
                    return Err(Problem::GuardianIsDex);
                }
                let old = self.overlay.config().guardians;
                let text = text::set_guardians(&old, guardians);
                self.change_unless_done(Change::SetGuardians(guardians.clone()), text)
            }
            SafetyAction::SetTokenPaused { ledger, paused } => {
                self.set_token_paused(ledger, *paused, read)
            }
        }
    }

    /// A pause, or an unpause that first stores the fee the ledger has now. A validator plans
    /// the unpause on the fee the DEX holds and reads nothing. An executor skips either when
    /// the token is already in that state, and then reads no fee.
    fn set_token_paused(
        &mut self,
        ledger: &Principal,
        paused: bool,
        read: &Read,
    ) -> Result<Planned, Problem> {
        let (token, info) = self.token(ledger)?;
        let by = TokenPauseBy::Sns;
        let change = Change::SetTokenPaused { token, paused, by };
        if paused {
            return self.change_unless_done(change, text::pause_token(&info));
        }
        if self.skips(&change) {
            return Ok(Planned::skipped());
        }
        let fee = self.fee_to_store(read, token, info.fee)?;
        let refresh = fee
            .filter(|fee| *fee != info.fee)
            .map(|fee| Change::UpdateTokenFee {
                token,
                fee,
                by: TokenFeeBy::Sns,
            });
        let steps = refresh
            .into_iter()
            .chain([change])
            .map(Step::Change)
            .collect();
        self.steps(steps, text::unpause_token(&info))
    }

    fn collect_protocol_fees(
        &mut self,
        ledger: &Principal,
        amount: Option<u128>,
        to: Account,
    ) -> Result<Planned, Problem> {
        let (token, info) = self.token(ledger)?;
        let event = self.take_event();
        let context = (event, self.context.now, self.context.dex);
        let collected = collect(&mut self.overlay, token, amount, to, context)?;
        let text = text::collect_protocol_fees(&info, collected.amounts, &to, amount.is_none());
        Ok(Planned {
            steps: vec![Step::Collect { token, amount, to }],
            text,
        })
    }
}

impl Problem {
    /// The refusal as voters and the SNS read it.
    pub fn text(&self) -> String {
        match self {
            Self::Rule(error) => rule_text(error),
            Self::Read(error) => error.text(),
            Self::NotRead => "the ledger was not read".to_owned(),
            Self::FeeTooLarge => "the fee is larger than 128 bits".to_owned(),
            Self::SymbolTooLong { bytes } => {
                format!("the symbol has {bytes} bytes; at most {MAX_SYMBOL_BYTES} are allowed")
            }
            Self::SymbolHiddenCharacter { character } => format!(
                "the proposal's symbol holds the hidden character {}",
                code_point(*character)
            ),
            Self::ModuleHashLength { len } => {
                format!("ledger_module_hash has {len} bytes, not 32")
            }
            Self::TooManyControllers { count } => format!(
                "ledger_controllers names {count} principals; a canister has at most \
                 {MAX_LEDGER_CONTROLLERS} controllers"
            ),
            Self::ModuleHashMismatch { expected, found } => format!(
                "the ledger's module hash is {}, not {}",
                found.map_or_else(|| "none".to_owned(), |hash| text::hex(&hash)),
                text::hex(expected)
            ),
            Self::ControllersMismatch { expected, found } => format!(
                "the ledger's controllers are {}, not {}",
                text::principals(found),
                text::principals(expected)
            ),
            Self::ChangedDuringReads => {
                "the token changed while the DEX waited for a ledger; propose again".to_owned()
            }
            Self::FeeTier(FeeTierError::Fee { pips }) => {
                format!("a tier fee must be below 1000000 pips, not {pips}")
            }
            Self::FeeTier(FeeTierError::TickSpacing { spacing }) => {
                format!("a tick spacing must be 1 to 16383, not {spacing}")
            }
            Self::TooManyTiers => format!("the DEX has {MAX_FEE_TIERS} fee tiers, the most"),
            Self::NoLimitSet => "SetLimits sets no limit".to_owned(),
            Self::Limit(LimitError { range, value }) => format!(
                "{} must be {} to {}, not {value}",
                range.name, range.min, range.max
            ),
            Self::Guardians(GuardianListError::TooMany { count }) => {
                format!("{count} guardians; at most {MAX_GUARDIANS} are allowed")
            }
            Self::Guardians(GuardianListError::Anonymous) => {
                "the anonymous principal cannot be a guardian".to_owned()
            }
            Self::Guardians(GuardianListError::Repeated(guardian)) => {
                format!("the guardian {guardian} is named twice")
            }
            Self::GuardianIsDex => "the DEX cannot be its own guardian".to_owned(),
            Self::Account(AccountError::InvalidSubaccount { len }) => {
                format!("the recipient's subaccount has {len} bytes, not 32")
            }
            Self::Save(error) => format!("the withdrawal could not be written: {error:?}"),
        }
    }
}

/// A character as its code point: U+000A for a newline.
fn code_point(character: char) -> String {
    format!("U+{:04X}", u32::from(character))
}

fn rule_text(error: &ActionError) -> String {
    match error {
        ActionError::AlreadyApproved { ledger } => format!("the ledger {ledger} is approved"),
        ActionError::NotApproved { ledger } => format!("the ledger {ledger} is not approved"),
        ActionError::MissingStandard { name } => {
            format!("the ledger does not list {name} in icrc1_supported_standards")
        }
        ActionError::SymbolTooLong { bytes } => {
            format!("the ledger's symbol has {bytes} bytes; at most {MAX_SYMBOL_BYTES} are allowed")
        }
        ActionError::SymbolHiddenCharacter { character } => format!(
            "the ledger's symbol holds the hidden character {}",
            code_point(*character)
        ),
        ActionError::SymbolMismatch { expected, found } => format!(
            "the ledger's symbol is {}, not {}",
            text::plain_symbol(found),
            text::plain_symbol(expected)
        ),
        ActionError::DecimalsMismatch { expected, found } => {
            format!("the ledger has {found} decimals, not {expected}")
        }
        ActionError::FeeMismatch { expected, found } => {
            format!("the ledger's fee is {found}, not {expected}")
        }
        ActionError::TierFeeOutOfRange { pips } => {
            format!("a new tier's fee must be 1 to 100000 pips, not {pips}")
        }
        ActionError::TierExists { pips } => format!("the tier of {pips} pips exists"),
        ActionError::ProtocolFeeDivisor { divisor } => {
            format!("the protocol fee divisor must be 0 (off) or 4 to 10, not {divisor}")
        }
        ActionError::NoSwitchSet => "SetPaused sets no switch".to_owned(),
        ActionError::ChangesNothing => {
            "it changes nothing: the DEX already has every value it sets".to_owned()
        }
        ActionError::TokenPauseUnchanged { paused: true } => {
            "the token is already paused".to_owned()
        }
        ActionError::TokenPauseUnchanged { paused: false } => {
            "the token is already running".to_owned()
        }
        ActionError::WithdrawalsPaused => "withdrawals are paused".to_owned(),
        ActionError::TokenPaused => "the token is paused".to_owned(),
        ActionError::RecipientNotAllowed(RecipientError::Anonymous) => {
            "the recipient is the anonymous principal".to_owned()
        }
        ActionError::RecipientNotAllowed(RecipientError::Dex) => {
            "the recipient is an account of the DEX".to_owned()
        }
        ActionError::RecipientNotAllowed(RecipientError::MintingAccount) => {
            "the recipient is the token's minting account".to_owned()
        }
        ActionError::AmountZero => "the amount is 0".to_owned(),
        ActionError::AmountTooLarge => "the amount is too large".to_owned(),
        ActionError::NothingToCollect { fees, fee } => {
            format!("the protocol fees are {fees}, not more than the ledger fee {fee}")
        }
        ActionError::Overlay(OverlayError::InsufficientProtocolFees { fees, required, .. }) => {
            format!("the protocol fees are {fees}; the amount and the ledger fee need {required}")
        }
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests;
