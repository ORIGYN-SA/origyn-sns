//! `ledgers`: each approved ledger's code and controllers, read from one certificate of the
//! state tree, against the pair its approval recorded and the pair a person reviewed.
//!
//! A changed ledger is normal: DFINITY and the SNSes upgrade their ledgers every few months.
//! A ledger passes when its code and controllers are exactly the approved pair; when only
//! its code changed, to a ledger wasm on SNS-W's upgrade path for its SNS; or when its code
//! and controllers are exactly the pair a person reviewed (`--ack`). Anything else fails the
//! check: it is a reason to pause the token.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::events::EventKind;

use crate::command::{token_name, CommandError};
use crate::hash::Hash256;
use crate::log;
use crate::reviewed::Reviewed;
use crate::source::{DeployedSns, RootKey, SnsVersion, Source, SourceError};

#[cfg(test)]
mod tests;

/// The steps one `list_upgrade_steps` call asks for: SNS-W's own default.
pub const STEPS_PER_CALL: u32 = 200;

/// The most `list_upgrade_steps` calls one walk of an upgrade path makes. Mainnet's path has
/// a few hundred versions, a handful of calls; the cap only stops a path that never ends.
pub const MAX_STEP_CALLS: usize = 50;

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

    pub fn describe(&self) -> String {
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

/// The controllers as `--controllers` takes them: comma separated, or `none`.
pub fn controllers_arg(controllers: &[Principal]) -> String {
    if controllers.is_empty() {
        return "none".to_owned();
    }
    controllers
        .iter()
        .map(Principal::to_text)
        .collect::<Vec<_>>()
        .join(",")
}

/// `--ack <ledger> <hash> --controllers <list>`: the person reviewed exactly this pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ack {
    pub ledger: Principal,
    pub hash: Hash256,
    pub controllers: Vec<Principal>,
}

/// One token's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Unchanged,
    /// Only the code changed, to a ledger wasm on SNS-W's upgrade path for the ledger's SNS.
    ChangedBlessed,
    /// The code and the controllers are exactly the pair a person reviewed.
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
    /// `None` when the canister does not exist.
    pub current: Option<LedgerValues>,
    #[serde(flatten)]
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LedgersOutcome {
    pub root_key: RootKey,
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

/// Runs `ledgers` on a log of at most `max_events` events. With `ack`, first records the
/// pair it names in `reviewed`, after checking that the ledger has exactly that pair.
pub async fn ledgers<S: Source>(
    source: &S,
    reviewed: &mut Reviewed,
    ack: Option<Ack>,
    max_events: u64,
) -> Result<LedgersOutcome, CommandError> {
    let log = log::download(source, Vec::new(), max_events).await?;
    let approved = approvals(&log.events);
    let acked = match ack {
        Some(ack) => Some(record_ack(source, &approved, reviewed, ack).await?),
        None => None,
    };
    let mut sns = SnsW::new(source);
    let mut checks = Vec::new();
    for (ledger, approval) in &approved {
        let current = source
            .canister_info(*ledger)
            .await?
            .map(|info| LedgerValues::new(info.module_hash, info.controllers));
        let verdict = verdict(
            &mut sns,
            *ledger,
            &approval.values,
            reviewed.ledgers.get(ledger),
            current.as_ref(),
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
        root_key: source.root_key(),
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
    let named = LedgerValues::new(Some(ack.hash), ack.controllers);
    let running = source
        .canister_info(ack.ledger)
        .await?
        .map(|info| LedgerValues::new(info.module_hash, info.controllers));
    if running.as_ref() != Some(&named) {
        return Err(CommandError::AckMismatch {
            ledger: ack.ledger,
            named: Box::new(named),
            running: running.map(Box::new),
        });
    }
    reviewed.ledgers.insert(ack.ledger, named.clone());
    Ok((ack.ledger, named))
}

/// Decides one ledger by exact pairs of code and controllers: the approved pair passes; so
/// does the approved controllers with new code on SNS-W's upgrade path for the ledger's SNS,
/// and the reviewed pair. SNS-W is asked only when the code alone changed.
async fn verdict<S: Source>(
    sns: &mut SnsW<'_, S>,
    ledger: Principal,
    approved: &LedgerValues,
    reviewed: Option<&LedgerValues>,
    current: Option<&LedgerValues>,
) -> Verdict {
    let not_explained = |reason: String| Verdict::ChangedNotExplained { reason };
    let Some(current) = current else {
        return not_explained("the canister does not exist".to_owned());
    };
    if current == approved {
        return Verdict::Unchanged;
    }
    if reviewed == Some(current) {
        return Verdict::ChangedReviewed;
    }
    let mut reasons = Vec::new();
    if current.controllers != approved.controllers {
        reasons.push(format!(
            "the controllers changed from {} to {}",
            crate::render::principals(&approved.controllers),
            crate::render::principals(&current.controllers)
        ));
    }
    let Some(hash) = current.module_hash else {
        reasons.push("the ledger has no code".to_owned());
        return not_explained(reasons.join("; "));
    };
    if reasons.is_empty() {
        match sns.blesses(ledger, hash).await {
            Ok(()) => return Verdict::ChangedBlessed,
            Err(reason) => reasons.push(reason),
        }
    } else if current.module_hash != approved.module_hash {
        reasons.push(format!("the code changed to {hash}"));
    }
    not_explained(format!(
        "{}; check the ledger, then record it as reviewed with: ledgers --ack {ledger} {hash} --controllers {}",
        reasons.join("; "),
        controllers_arg(&current.controllers)
    ))
}

/// Why SNS-W gave no list of blessed ledger wasms.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SnsWError {
    Source(SourceError),
    /// The upgrade path did not end within `MAX_STEP_CALLS` calls.
    PathTooLong,
}

impl fmt::Display for SnsWError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => write!(f, "SNS-W did not answer ({error})"),
            Self::PathTooLong => write!(
                f,
                "SNS-W's upgrade path did not end within {MAX_STEP_CALLS} calls of {STEPS_PER_CALL} steps"
            ),
        }
    }
}

/// SNS-W, asked at most once for its SNSes and once for each upgrade path.
struct SnsW<'a, S> {
    source: &'a S,
    snses: Option<Result<Vec<DeployedSns>, SourceError>>,
    /// The ledger wasms on the upgrade path of each SNS, by governance canister.
    paths: BTreeMap<Option<Principal>, Result<BTreeSet<Hash256>, SnsWError>>,
}

impl<'a, S: Source> SnsW<'a, S> {
    fn new(source: &'a S) -> Self {
        Self {
            source,
            snses: None,
            paths: BTreeMap::new(),
        }
    }

    async fn snses(&mut self) -> Result<Vec<DeployedSns>, SourceError> {
        if let Some(answer) = &self.snses {
            return answer.clone();
        }
        let answer = self.source.deployed_snses().await;
        self.snses = Some(answer.clone());
        answer
    }

    async fn ledger_wasms(
        &mut self,
        governance: Option<Principal>,
    ) -> Result<BTreeSet<Hash256>, SnsWError> {
        if let Some(answer) = self.paths.get(&governance) {
            return answer.clone();
        }
        let answer = walk(self.source, governance).await;
        self.paths.insert(governance, answer.clone());
        answer
    }

    /// Whether `hash` is a ledger wasm on SNS-W's upgrade path for the SNS of `ledger`; the
    /// reason when not.
    async fn blesses(&mut self, ledger: Principal, hash: Hash256) -> Result<(), String> {
        let not_answered =
            |error: SnsWError| format!("{error}, so the new code {hash} is not explained");
        let snses = self
            .snses()
            .await
            .map_err(|error| not_answered(SnsWError::Source(error)))?;
        let Some(sns) = snses.iter().find(|sns| sns.ledger == Some(ledger)) else {
            return Err(format!(
                "the code changed to {hash} and this is not an SNS ledger: compare it with DFINITY's ledger releases"
            ));
        };
        if self
            .ledger_wasms(sns.governance)
            .await
            .map_err(not_answered)?
            .contains(&hash)
        {
            return Ok(());
        }
        Err(format!(
            "the code changed to {hash}, which is not a ledger wasm on SNS-W's upgrade path for this SNS"
        ))
    }
}

/// Every ledger wasm hash on the upgrade path of the SNS whose governance canister is
/// `governance`, walked from the first version, `STEPS_PER_CALL` steps per call. Each call
/// starts at the last new version of the one before, and the walk ends when a call brings
/// no new version.
async fn walk<S: Source>(
    source: &S,
    governance: Option<Principal>,
) -> Result<BTreeSet<Hash256>, SnsWError> {
    let mut seen: BTreeSet<SnsVersion> = BTreeSet::new();
    let mut hashes = BTreeSet::new();
    let mut starting_at = None;
    for _ in 0..MAX_STEP_CALLS {
        let steps = source
            .upgrade_steps(governance, starting_at.take(), STEPS_PER_CALL)
            .await
            .map_err(SnsWError::Source)?;
        for version in steps {
            if seen.insert(version.clone()) {
                if let Ok(hash) = Hash256::from_slice(&version.ledger_wasm_hash) {
                    hashes.insert(hash);
                }
                starting_at = Some(version);
            }
        }
        if starting_at.is_none() {
            return Ok(hashes);
        }
    }
    Err(SnsWError::PathTooLong)
}

impl LedgerCheck {
    pub fn line(&self) -> String {
        let name = token_name(&self.symbol, self.ledger);
        let now = self.current.as_ref().map_or_else(
            || "the canister does not exist".to_owned(),
            LedgerValues::describe,
        );
        match &self.verdict {
            Verdict::Unchanged => format!("{name}: unchanged"),
            Verdict::ChangedBlessed => format!(
                "{name}: changed and blessed: the code {} is a ledger wasm on SNS-W's upgrade path for this SNS (approved {})",
                describe_hash(self.current.as_ref().and_then(|current| current.module_hash)),
                describe_hash(self.approved.module_hash)
            ),
            Verdict::ChangedReviewed => format!("{name}: changed and reviewed: {now}"),
            Verdict::ChangedNotExplained { reason } => format!(
                "{name}: changed and NOT explained: {reason} (approved {}; now {now})",
                self.approved.describe(),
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
            "event log: {} events, tip {}, {} and chained from the first event",
            self.events, self.tip, self.root_key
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
