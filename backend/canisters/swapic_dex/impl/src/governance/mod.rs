//! The SNS action groups (settings, safety, treasury) and the guardian pause.
//!
//! Only SNS governance calls the validators and the executors. A validator changes nothing:
//! it plans the whole list and returns the text voters read. An executor plans the list
//! again on the state at execution, and only when every action passes commits each step with
//! its event, in one synchronous block. A refused executor rejects its call before anything
//! is written, so SNS governance shows the proposal as failed.
//!
//! The settings validator calls no ledger: anyone can submit a proposal, and its actions may
//! name any principal. It plans the list on the values the proposal states and pins, and its
//! text says what the executor will read and check. An executor plans an action that reads a
//! ledger twice: once on the values its proposal states, so every check that needs no ledger
//! refuses before the DEX calls one, and once more after the last read, on the state the
//! commit then writes to. The safety and treasury validators read as their executors do.
//!
//! An action that would change nothing, because the DEX already has its target state, is
//! refused by a validator. An executor skips it, with no event and no ledger read: a guardian
//! key or another proposal may have reached that state during the vote, and SNS never retries
//! a failed proposal. A real conflict, such as a fee tier that now exists with another tick
//! spacing, still fails the proposal.

mod plan;
mod reads;
mod text;

use candid::Principal;
use futures::future::join_all;
use swapic_dex_api_canister::{
    CommonError, GuardianError, PauseState as WirePauseState, PauseTarget as WirePauseTarget,
    SafetyAction, SettingsAction, TreasuryAction,
};
use swapic_dex_core::governance::{guardian_changes, PauseTarget, UnapprovedLedger};
use swapic_dex_core::journal::TransferRecord;
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{TokenId, TokenInfo};

use crate::custody::{Custody, IcLedgerClient};
use crate::env::{Env, IcEnv};
use crate::guards::{check_guardian, check_sns_governance, InFlightGuard};
use crate::ledger::{CallTimeout, LedgerClient};
use crate::state::{read_state, CommitError};
use crate::wire::{pause_state_to_wire, pause_switch_from_wire};
use plan::{apply_step, Action, Context, Planned, Problem, Read, Refused, Stage, Step, Target};
use reads::Reader;

/// The most actions one proposal may list.
pub const MAX_ACTIONS: usize = 20;

/// The candid reply of a method that returns nothing.
const EMPTY_REPLY: &[u8] = b"DIDL\x00\x00";

/// Governance over one IC: custody for its commits and withdrawals, and the ledgers.
#[derive(Clone)]
pub struct Governance<E, L> {
    custody: Custody<E, L>,
    ledger: L,
}

/// Governance of the canister on the IC.
pub fn ic() -> Governance<IcEnv, IcLedgerClient> {
    Governance::new(IcEnv, IcLedgerClient::default())
}

/// Why a proposal is refused. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The caller is not SNS governance.
    Caller(String),
    NoActions,
    TooManyActions {
        count: usize,
    },
    Action {
        count: usize,
        refused: Refused,
    },
    /// The withdrawals of a collection cannot start now.
    Busy(CommonError),
    /// The first step could not be saved.
    Unsaved(Unsaved),
}

/// Why a step that passed its plan could not be saved. The problem is boxed for the size of
/// the error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsaved {
    Step(Box<Problem>),
    Commit(CommitError),
}

impl Refusal {
    /// The refusal as the SNS shows it.
    pub fn text(&self) -> String {
        match self {
            Self::Caller(text) => text.clone(),
            Self::NoActions => "the proposal lists no action".to_owned(),
            Self::TooManyActions { count } => {
                format!("the proposal lists {count} actions; at most {MAX_ACTIONS} are allowed")
            }
            Self::Action { count, refused } => format!(
                "action {} of {count} ({}): {}",
                refused.index.saturating_add(1),
                refused.name,
                refused.problem.text()
            ),
            Self::Busy(error) => format!("the withdrawals cannot start now: {error:?}"),
            Self::Unsaved(unsaved) => format!("nothing was saved: {unsaved:?}"),
        }
    }
}

/// Answers an executor's call: `()` when it ran, a reject with the refusal's text when it was
/// refused. SNS governance counts any reply as executed and a reject as failed.
pub fn reply(result: Result<(), String>) {
    match result {
        Ok(()) => ic_cdk::api::msg_reply(EMPTY_REPLY),
        Err(text) => ic_cdk::api::msg_reject(text),
    }
}

/// The texts of the planned actions, as voters read them.
fn proposal_text(planned: &[Planned]) -> String {
    text::proposal(planned.iter().map(|planned| planned.text.as_str()))
}

fn pause_target_from_wire(target: &WirePauseTarget) -> PauseTarget {
    match target {
        WirePauseTarget::Switch(switch) => PauseTarget::Switch(pause_switch_from_wire(*switch)),
        WirePauseTarget::Token(ledger) => PauseTarget::Token(*ledger),
    }
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Governance<E, L> {
    pub fn new(env: E, ledger: L) -> Self {
        Self {
            custody: Custody::new(env, ledger.clone()),
            ledger,
        }
    }

    fn env(&self) -> &E {
        self.custody.env()
    }

    /// The text voters read, or why the proposal cannot pass, with no ledger call: the list is
    /// planned on the values the proposal states and pins (`Read::Unread`).
    pub async fn validate_settings(&self, actions: Vec<SettingsAction>) -> Result<String, String> {
        let actions: Vec<Action<'_>> = actions.iter().map(Action::Settings).collect();
        let planned = self
            .plan_stated(&actions, Stage::Validation)
            .map_err(|refusal| refusal.text())?;
        Ok(proposal_text(&planned))
    }

    pub async fn execute_settings(&self, actions: Vec<SettingsAction>) -> Result<(), String> {
        self.execute(&actions.iter().map(Action::Settings).collect::<Vec<_>>())
            .await
    }

    pub async fn validate_safety(&self, actions: Vec<SafetyAction>) -> Result<String, String> {
        self.validate(&actions.iter().map(Action::Safety).collect::<Vec<_>>())
            .await
    }

    pub async fn execute_safety(&self, actions: Vec<SafetyAction>) -> Result<(), String> {
        self.execute(&actions.iter().map(Action::Safety).collect::<Vec<_>>())
            .await
    }

    pub async fn validate_treasury(&self, actions: Vec<TreasuryAction>) -> Result<String, String> {
        self.validate(&actions.iter().map(Action::Treasury).collect::<Vec<_>>())
            .await
    }

    pub async fn execute_treasury(&self, actions: Vec<TreasuryAction>) -> Result<(), String> {
        self.execute(&actions.iter().map(Action::Treasury).collect::<Vec<_>>())
            .await
    }

    /// The text voters read, or why the proposal cannot pass. Changes nothing.
    async fn validate(&self, actions: &[Action<'_>]) -> Result<String, String> {
        let planned = self
            .prepare(actions, Stage::Validation)
            .await
            .map_err(|refusal| refusal.text())?;
        Ok(proposal_text(&planned))
    }

    /// Plans the list on the state now and commits every step, then sends the withdrawals
    /// the steps opened. A withdrawal the ledger refuses goes back into the protocol fees
    /// and its event says so; the proposal still ran.
    async fn execute(&self, actions: &[Action<'_>]) -> Result<(), String> {
        let refused = |refusal: Refusal| refusal.text();
        let planned = self
            .prepare(actions, Stage::Execution)
            .await
            .map_err(refused)?;
        let steps: Vec<Step> = planned
            .into_iter()
            .flat_map(|planned| planned.steps)
            .collect();
        let guard = self.admit(&steps).map_err(refused)?;
        let records = self.commit_steps(&steps).map_err(refused)?;
        self.custody.send_withdrawals(records).await;
        drop(guard);
        Ok(())
    }

    /// Checks the caller and the list, plans it on the values the proposal states, reads the
    /// ledgers the actions need, and plans it again with what they answered. An action the
    /// executor skips before the reads reads nothing. The plan after the reads checks every
    /// action again, since the state may change while the DEX waits for the ledgers: one still
    /// done stays skipped, one done only now is skipped, and one no longer done is planned
    /// when it needs no read and fails the proposal when it needs the read it skipped.
    async fn prepare(&self, actions: &[Action<'_>], stage: Stage) -> Result<Vec<Planned>, Refusal> {
        let planned = self.plan_stated(actions, stage)?;
        let skipped: Vec<bool> = planned.iter().map(Planned::is_skipped).collect();
        if actions
            .iter()
            .zip(&skipped)
            .all(|(action, skipped)| *skipped || action.target().is_none())
        {
            return Ok(planned);
        }
        let reads = join_all(
            actions
                .iter()
                .zip(skipped)
                .map(|(action, skipped)| async move {
                    let read = match (skipped, action.target()) {
                        (true, _) => Read::Skip,
                        (false, None) => Read::Unread,
                        (false, Some(target)) => self.read(target).await,
                    };
                    (*action, read)
                }),
        )
        .await;
        self.plan(&reads, stage)
    }

    /// Checks the caller and the list, and plans it on the values the proposal states, with no
    /// ledger read.
    fn plan_stated(&self, actions: &[Action<'_>], stage: Stage) -> Result<Vec<Planned>, Refusal> {
        let caller = self.env().caller();
        read_state(|state| check_sns_governance(caller, &state.store.config()))
            .map_err(Refusal::Caller)?;
        let count = actions.len();
        if count == 0 {
            return Err(Refusal::NoActions);
        }
        if count > MAX_ACTIONS {
            return Err(Refusal::TooManyActions { count });
        }
        let unread: Vec<(Action<'_>, Read)> = actions
            .iter()
            .map(|action| (*action, Read::Unread))
            .collect();
        self.plan(&unread, stage)
    }

    fn plan(&self, actions: &[(Action<'_>, Read)], stage: Stage) -> Result<Vec<Planned>, Refusal> {
        let context = Context {
            dex: self.env().canister_id(),
            first_event: self.custody.next_event(),
            now: self.env().now(),
            stage,
        };
        read_state(|state| plan::plan(&state.store, context, actions)).map_err(|refused| {
            Refusal::Action {
                count: actions.len(),
                refused,
            }
        })
    }

    fn reader(&self) -> Reader<'_, L> {
        let seconds = read_state(|state| state.store.config().limits.ledger_call_timeout_seconds);
        Reader {
            ledger: &self.ledger,
            timeout: CallTimeout { seconds },
            dex: self.env().canister_id(),
        }
    }

    async fn read(&self, target: Target) -> Read {
        match target {
            Target::Facts(ledger) => Read::Facts(self.reader().facts(ledger).await),
            Target::Fee(ledger) => {
                let held = read_state(|state| {
                    let token = state.store.token_by_ledger(&ledger)?;
                    state.store.token(token).map(|row| row.fee)
                });
                Read::Fee {
                    fee: self.reader().fee(ledger).await,
                    held,
                }
            }
        }
    }

    /// The in-flight count of the withdrawals the steps open, when they open any: each
    /// token's open transfers must leave room for all of the withdrawals of that token. The
    /// caps on calls in flight never refuse SNS governance, though the call is counted: SNS
    /// does not retry a failed proposal.
    fn admit(&self, steps: &[Step]) -> Result<Option<InFlightGuard>, Refusal> {
        let tokens: Vec<(TokenId, Principal)> = read_state(|state| {
            steps
                .iter()
                .filter_map(|step| match step {
                    Step::Collect { token, .. } => Some(*token),
                    Step::Change(_) => None,
                })
                .filter_map(|token| Some((token, state.store.token(token)?.ledger)))
                .collect()
        });
        if tokens.is_empty() {
            return Ok(None);
        }
        let caller = self.env().caller();
        self.custody
            .admit_sns(caller, &tokens)
            .map(Some)
            .map_err(Refusal::Busy)
    }

    /// Commits every step with its event, in one synchronous block. When the first step
    /// cannot be saved nothing was written and the call is refused. A later step that cannot
    /// be saved traps, which rolls back the steps before it: the block is saved whole or not
    /// at all.
    fn commit_steps(&self, steps: &[Step]) -> Result<Vec<(TransferRecord, TokenInfo)>, Refusal> {
        let mut records = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            match self.commit_step(step) {
                Ok(record) => records.extend(record),
                Err(unsaved) if index == 0 => return Err(Refusal::Unsaved(unsaved)),
                Err(unsaved) => ic_cdk::trap(format!(
                    "step {} of {} could not be saved, so none is: {unsaved:?}",
                    index.saturating_add(1),
                    steps.len()
                )),
            }
        }
        Ok(records)
    }

    fn commit_step(&self, step: &Step) -> Result<Option<(TransferRecord, TokenInfo)>, Unsaved> {
        let event = self.custody.next_event();
        let (now, dex) = (self.env().now(), self.env().canister_id());
        let (applied, changes, token) = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            let applied = apply_step(&mut overlay, step, event, now, dex)
                .map_err(|problem| Unsaved::Step(Box::new(problem)))?;
            let token = applied
                .record
                .as_ref()
                .and_then(|record| overlay.token(record.token));
            Ok((applied, overlay.into_changes(), token))
        })?;
        self.custody
            .commit(applied.kind, changes)
            .map_err(Unsaved::Commit)?;
        Ok(applied.record.zip(token))
    }

    /// A guardian key pauses switches and tokens. Targets already paused are left as they
    /// are; a guardian can never unpause. Returns the switches after the pause.
    pub fn guardian_pause(
        &self,
        targets: Vec<WirePauseTarget>,
    ) -> Result<WirePauseState, GuardianError> {
        let caller = self.env().caller();
        read_state(|state| check_guardian(caller, &state.store.config()))?;
        if targets.is_empty() {
            return Err(GuardianError::EmptyRequest);
        }
        let targets: Vec<PauseTarget> = targets.iter().map(pause_target_from_wire).collect();
        let changes = read_state(|state| guardian_changes(&state.store, &targets))
            .map_err(|UnapprovedLedger(token)| GuardianError::TokenNotApproved { token })?;
        let steps: Vec<Step> = changes.into_iter().map(Step::Change).collect();
        if let Err(refusal) = self.commit_steps(&steps) {
            ic_cdk::trap(format!(
                "the guardian pause could not be saved: {refusal:?}"
            ));
        }
        Ok(pause_state_to_wire(read_state(|state| {
            state.store.config().paused
        })))
    }
}

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;
