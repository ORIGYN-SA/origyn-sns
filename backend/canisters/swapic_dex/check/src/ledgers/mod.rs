//! `ledgers`: each approved ledger's code and controllers, read from the certified state
//! tree, against the values its approval recorded and the values a person reviewed.
//!
//! A changed ledger is normal: DFINITY and the SNSes upgrade their ledgers every few months.
//! A change is explained when SNS-W blesses the new code of an SNS ledger, or when a person
//! reviewed exactly the values the ledger has now (`--ack`). Only an unexplained change fails
//! the check: it is a reason to pause the token.

use std::collections::{BTreeMap, BTreeSet};

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::events::EventKind;

use crate::command::{token_name, CommandError};
use crate::hash::Hash256;
use crate::log;
use crate::reviewed::Reviewed;
use crate::source::{Source, SourceError, SNS_LEDGER_TYPE};

#[cfg(test)]
mod tests;

/// A ledger's code and controllers. The controllers are a set: sorted, each once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LedgerValues {
    pub module_hash: Option<Hash256>,
    pub controllers: Vec<Principal>,
}

impl LedgerValues {
    pub fn new(module_hash: Option<Hash256>, controllers: Vec<Principal>) -> Self {
        let controllers: BTreeSet<Principal> = controllers.into_iter().collect();
        Self {
            module_hash,
            controllers: controllers.into_iter().collect(),
        }
    }

    fn describe(&self) -> String {
        format!(
            "module hash {}, controllers {}",
            describe_hash(self.module_hash),
            crate::render::principals(&self.controllers)
        )
    }
}

fn describe_hash(hash: Option<Hash256>) -> String {
    hash.map_or_else(|| "none (no code)".to_owned(), |hash| hash.to_string())
}

/// `--ack <ledger> <hash>`: the person reviewed this code and the ledger's current
/// controllers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ack {
    pub ledger: Principal,
    pub hash: Hash256,
}

/// One token's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Unchanged,
    /// The code changed to a wasm SNS-W blesses as an SNS ledger, with known controllers.
    ChangedBlessed,
    /// The code and the controllers are ones a person reviewed or the approval recorded.
    ChangedReviewed,
    ChangedNotExplained {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LedgerCheck {
    pub ledger: Principal,
    pub symbol: String,
    pub approved: LedgerValues,
    pub current: LedgerValues,
    #[serde(flatten)]
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LedgersOutcome {
    pub events: u64,
    pub tip: Hash256,
    /// The values `--ack` recorded as reviewed.
    pub acked: Option<(Principal, LedgerValues)>,
    pub ledgers: Vec<LedgerCheck>,
}

/// A token's approval: its symbol and its ledger's values then.
struct Approved {
    symbol: String,
    values: LedgerValues,
}

/// Runs `ledgers`. With `ack`, first records that ledger's current values in `reviewed`,
/// after checking that it runs the code the person names.
pub async fn ledgers<S: Source>(
    source: &S,
    reviewed: &mut Reviewed,
    ack: Option<Ack>,
) -> Result<LedgersOutcome, CommandError> {
    let log = log::download(source, Vec::new()).await?;
    let approved = approvals(&log.events);
    let acked = match ack {
        Some(ack) => Some(record_ack(source, &approved, reviewed, ack).await?),
        None => None,
    };
    let mut sns = SnsW::new(source);
    let mut checks = Vec::new();
    for (ledger, approval) in &approved {
        let info = source.canister_info(*ledger).await?;
        let current = LedgerValues::new(info.module_hash, info.controllers);
        let verdict = verdict(
            &mut sns,
            *ledger,
            &approval.values,
            reviewed.ledgers.get(ledger),
            &current,
        )
        .await;
        checks.push(LedgerCheck {
            ledger: *ledger,
            symbol: approval.symbol.clone(),
            approved: approval.values.clone(),
            current,
            verdict,
        });
    }
    Ok(LedgersOutcome {
        events: log.event_count(),
        tip: log.tip,
        acked,
        ledgers: checks,
    })
}

/// The approved tokens, by ledger, with the values their `TokenApproved` events recorded.
fn approvals(events: &[swapic_dex_core::events::Event]) -> BTreeMap<Principal, Approved> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::TokenApproved {
                ledger,
                symbol,
                ledger_controllers,
                ledger_module_hash,
                ..
            } => Some((
                *ledger,
                Approved {
                    symbol: symbol.clone(),
                    values: LedgerValues::new(
                        ledger_module_hash.map(Hash256),
                        ledger_controllers.clone(),
                    ),
                },
            )),
            _ => None,
        })
        .collect()
}

async fn record_ack<S: Source>(
    source: &S,
    approved: &BTreeMap<Principal, Approved>,
    reviewed: &mut Reviewed,
    ack: Ack,
) -> Result<(Principal, LedgerValues), CommandError> {
    if !approved.contains_key(&ack.ledger) {
        return Err(CommandError::NotApproved { ledger: ack.ledger });
    }
    let info = source.canister_info(ack.ledger).await?;
    if info.module_hash != Some(ack.hash) {
        return Err(CommandError::AckMismatch {
            ledger: ack.ledger,
            given: ack.hash,
            running: info.module_hash,
        });
    }
    let values = LedgerValues::new(info.module_hash, info.controllers);
    reviewed.ledgers.insert(ack.ledger, values.clone());
    Ok((ack.ledger, values))
}

/// Decides one ledger. The controllers are known when the approval or the review recorded
/// them; the code is known when the approval or the review recorded it, or when SNS-W
/// blesses it for an SNS ledger. SNS-W is asked only about code that is not known otherwise.
async fn verdict<S: Source>(
    sns: &mut SnsW<'_, S>,
    ledger: Principal,
    approved: &LedgerValues,
    reviewed: Option<&LedgerValues>,
    current: &LedgerValues,
) -> Verdict {
    if current == approved {
        return Verdict::Unchanged;
    }
    let mut reasons = Vec::new();
    let controllers_known = current.controllers == approved.controllers
        || reviewed.is_some_and(|reviewed| reviewed.controllers == current.controllers);
    if !controllers_known {
        reasons.push(format!(
            "the controllers changed from {} to {}",
            crate::render::principals(&approved.controllers),
            crate::render::principals(&current.controllers)
        ));
    }
    let code_known = current.module_hash == approved.module_hash
        || reviewed.is_some_and(|reviewed| reviewed.module_hash == current.module_hash);
    let mut blessed = false;
    if !code_known {
        match sns.blesses(ledger, current.module_hash).await {
            Ok(()) => blessed = true,
            Err(reason) => reasons.push(reason),
        }
    }
    if !reasons.is_empty() {
        let next = match current.module_hash {
            Some(hash) => format!(
                "; check the ledger, then record it as reviewed with: ledgers --ack {ledger} {hash}"
            ),
            None => String::new(),
        };
        return Verdict::ChangedNotExplained {
            reason: format!("{}{next}", reasons.join("; ")),
        };
    }
    if blessed {
        Verdict::ChangedBlessed
    } else {
        Verdict::ChangedReviewed
    }
}

/// SNS-W, asked at most once for the list of SNS ledgers.
struct SnsW<'a, S> {
    source: &'a S,
    ledgers: Option<Result<BTreeSet<Principal>, SourceError>>,
}

impl<'a, S: Source> SnsW<'a, S> {
    fn new(source: &'a S) -> Self {
        Self {
            source,
            ledgers: None,
        }
    }

    async fn sns_ledgers(&mut self) -> Result<BTreeSet<Principal>, SourceError> {
        if let Some(answer) = &self.ledgers {
            return answer.clone();
        }
        let answer = self
            .source
            .sns_ledgers()
            .await
            .map(|ledgers| ledgers.into_iter().collect::<BTreeSet<_>>());
        self.ledgers = Some(answer.clone());
        answer
    }

    /// Whether `hash` is code SNS-W blesses for the SNS ledger `ledger`; the reason when not.
    async fn blesses(&mut self, ledger: Principal, hash: Option<Hash256>) -> Result<(), String> {
        let Some(hash) = hash else {
            return Err("the ledger has no code".to_owned());
        };
        let not_answered = |error: SourceError| {
            format!("SNS-W did not answer ({error}), so the new code {hash} is not explained")
        };
        if !self
            .sns_ledgers()
            .await
            .map_err(not_answered)?
            .contains(&ledger)
        {
            return Err(format!(
                "the code changed to {hash} and this is not an SNS ledger: compare it with DFINITY's ledger releases"
            ));
        }
        match self
            .source
            .sns_wasm_type(hash)
            .await
            .map_err(not_answered)?
        {
            Some(SNS_LEDGER_TYPE) => Ok(()),
            _ => Err(format!(
                "the code changed to {hash}, which SNS-W does not bless as an SNS ledger wasm"
            )),
        }
    }
}

impl LedgerCheck {
    pub fn line(&self) -> String {
        let name = token_name(&self.symbol, self.ledger);
        match &self.verdict {
            Verdict::Unchanged => format!("{name}: unchanged"),
            Verdict::ChangedBlessed => format!(
                "{name}: changed and blessed: SNS-W blesses the code {} as an SNS ledger wasm (approved {})",
                describe_hash(self.current.module_hash),
                describe_hash(self.approved.module_hash)
            ),
            Verdict::ChangedReviewed => format!(
                "{name}: changed and reviewed: {}",
                self.current.describe()
            ),
            Verdict::ChangedNotExplained { reason } => format!(
                "{name}: changed and NOT explained: {reason} (approved {}; now {})",
                self.approved.describe(),
                self.current.describe()
            ),
        }
    }
}

impl LedgersOutcome {
    fn unexplained(&self) -> usize {
        self.ledgers
            .iter()
            .filter(|check| matches!(check.verdict, Verdict::ChangedNotExplained { .. }))
            .count()
    }

    pub fn passed(&self) -> bool {
        self.unexplained() == 0
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "event log: {} events, tip {}, certified by the IC and chained from the first event",
            self.events, self.tip
        )];
        if let Some((ledger, values)) = &self.acked {
            lines.push(format!(
                "recorded as reviewed: {ledger}: {}",
                values.describe()
            ));
        }
        lines.extend(self.ledgers.iter().map(LedgerCheck::line));
        lines.push(match self.unexplained() {
            0 => "result: ok".to_owned(),
            count => format!("result: FAILED, {count} ledgers changed and not explained"),
        });
        lines
    }
}
