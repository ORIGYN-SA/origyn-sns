//! `ledgers`: each approved ledger's code and controllers, read from one certificate of the
//! state tree, against the pair its approval recorded and the pair a person reviewed.
//!
//! The approved pairs come from the token rows the log builds, so every token the books hold
//! is checked; each `TokenApproved` event must agree with the row it writes, each ledger is
//! approved once, and no later event changes an approved pair.
//!
//! A changed ledger is normal: DFINITY and the SNSes upgrade their ledgers every few months.
//! A ledger passes when its code and controllers are exactly the approved pair; when only
//! its code changed, to a ledger wasm that comes after the approved one on SNS-W's upgrade
//! path for its SNS; or when its code and controllers are exactly the pair a person reviewed
//! (`--ack`). Anything else fails the check: it is a reason to pause the token.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::events::{Event, EventKind};
use swapic_dex_core::replay;
use swapic_dex_core::store::StoreScan;
use swapic_dex_core::types::{TokenId, TokenInfo};

use crate::command::{stand, token_name, CommandError, EXIT_ERROR, EXIT_FAILED, EXIT_OK};
use crate::hash::Hash256;
use crate::log;
use crate::pins::{self, LogReport, Pins};
use crate::reviewed::Reviewed;
use crate::source::{DeployedSns, SnsVersion, Source, SourceError};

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
    /// Only the code changed, to a ledger wasm that comes after the approved one on SNS-W's
    /// upgrade path for the ledger's SNS.
    ChangedBlessed,
    /// The code and the controllers are exactly the pair a person reviewed.
    ChangedReviewed,
    ChangedNotExplained {
        reason: String,
    },
    /// The tool could not read what it needs to decide: the ledger's state tree, or SNS-W
    /// for a code change. The reason holds read errors as they print, escaped.
    NotChecked {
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
    #[serde(flatten)]
    pub log: LogReport,
    /// The values `--ack` recorded as reviewed.
    pub acked: Option<(Principal, LedgerValues)>,
    pub ledgers: Vec<LedgerCheck>,
}

/// How the approvals in the log disagree with the token rows its events write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalFailure {
    /// A `TokenApproved` event whose `field` differs from the token row its changes write.
    Differs {
        event: u64,
        token: TokenId,
        field: &'static str,
    },
    /// A `TokenApproved` event whose changes write no row for its token.
    NoRow { event: u64, token: TokenId },
    /// Two `TokenApproved` events for one ledger.
    Twice {
        ledger: Principal,
        first: u64,
        second: u64,
    },
    /// An event that changes the ledger code or controllers a token row was written with.
    Rewritten {
        event: u64,
        token: TokenId,
        field: &'static str,
    },
}

impl fmt::Display for ApprovalFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Differs {
                event,
                token,
                field,
            } => write!(
                f,
                "event {event} approves token {} with another {field} than the token row its changes write",
                token.0
            ),
            Self::NoRow { event, token } => write!(
                f,
                "event {event} approves token {} but its changes write no row for it",
                token.0
            ),
            Self::Twice {
                ledger,
                first,
                second,
            } => write!(
                f,
                "the ledger {ledger} is approved twice, by events {first} and {second}"
            ),
            Self::Rewritten {
                event,
                token,
                field,
            } => write!(
                f,
                "event {event} changes the {field} that token {} was written with",
                token.0
            ),
        }
    }
}

/// A token's approval: its symbol and its ledger's values then.
struct Approved {
    symbol: String,
    values: LedgerValues,
}

/// Runs `ledgers` on a log of at most `max_events` events. With `ack`, first records the
/// pair it names in `reviewed`, after checking that the ledger has exactly that pair. A
/// ledger whose state tree cannot be read is named and not checked; the others keep their
/// verdicts. Last, the DEX's code and controllers are read again.
pub async fn ledgers<S: Source>(
    source: &S,
    reviewed: &mut Reviewed,
    ack: Option<Ack>,
    max_events: u64,
    pins: &Pins,
) -> Result<LedgersOutcome, CommandError> {
    let log = log::download(source, None, max_events, pins.read_at).await?;
    let report = LogReport::new(source.root_key(), &log, pins.code.clone(), pins.tip);
    let mut failed = report.history_failures();
    let approved = approvals(&log.events).map_err(|error| stand(&failed, error))?;
    let acked = match ack {
        Some(ack) => Some(
            record_ack(source, &approved, reviewed, ack)
                .await
                .map_err(|error| stand(&failed, error))?,
        ),
        None => None,
    };
    let mut sns = SnsW::new(source);
    let mut checks = Vec::new();
    for (ledger, approval) in &approved {
        let check = check_ledger(source, &mut sns, reviewed, *ledger, approval)
            .await
            .map_err(|error| stand(&failed, error.into()))?;
        if matches!(check.verdict, Verdict::ChangedNotExplained { .. }) {
            failed.push(check.line());
        }
        checks.push(check);
    }
    let code = pins::read_code_again(source, &pins.code, log.certified_at)
        .await
        .map_err(|error| stand(&failed, error))?;
    Ok(LedgersOutcome {
        log: LogReport::new(source.root_key(), &log, code, pins.tip),
        acked,
        ledgers: checks,
    })
}

/// The check of one approved ledger. A state tree read or an SNS-W call that fails is a
/// verdict, not checked; an answer that does not verify, from the state tree or from SNS-W,
/// stops the command.
async fn check_ledger<S: Source>(
    source: &S,
    sns: &mut SnsW<'_, S>,
    reviewed: &Reviewed,
    ledger: Principal,
    approval: &Approved,
) -> Result<LedgerCheck, SourceError> {
    let (current, verdict) = match source.canister_info(ledger).await {
        Ok(info) => {
            let current = info
                .value
                .map(|info| LedgerValues::new(info.module_hash, info.controllers));
            let verdict = verdict(
                sns,
                ledger,
                &approval.values,
                reviewed.ledgers.get(&ledger),
                current.as_ref(),
            )
            .await?;
            (current, verdict)
        }
        Err(error @ SourceError::Untrusted { .. }) => return Err(error),
        Err(error) => (
            None,
            Verdict::NotChecked {
                reason: error.to_string(),
            },
        ),
    };
    Ok(LedgerCheck {
        ledger,
        symbol: approval.symbol.clone(),
        approved: approval.values.clone(),
        current,
        verdict,
    })
}

/// The approved tokens, by ledger, with their ledgers' values as the rebuilt token rows hold
/// them: every token the books hold, whatever event wrote its row. The approvals in the log
/// must agree with those rows.
fn approvals(events: &[Event]) -> Result<BTreeMap<Principal, Approved>, CommandError> {
    let rebuilt = replay::rebuild(events.iter().cloned())?;
    check_approvals(events).map_err(CommandError::Approvals)?;
    // Applying the changes refuses a second row for a ledger, so each ledger has one row.
    Ok(rebuilt
        .scan_tokens()
        .into_iter()
        .map(|(_, token)| {
            let values = LedgerValues::new(
                token.ledger_module_hash.map(Hash256),
                token.ledger_controllers,
            );
            (
                token.ledger,
                Approved {
                    symbol: token.symbol,
                    values,
                },
            )
        })
        .collect())
}

/// Checks that every `TokenApproved` event names exactly the token row its changes write,
/// that no ledger is approved twice, and that no event changes the ledger code or
/// controllers of a token row after its first write.
fn check_approvals(events: &[Event]) -> Result<(), ApprovalFailure> {
    let mut approved_by: BTreeMap<Principal, u64> = BTreeMap::new();
    let mut written: BTreeMap<TokenId, &TokenInfo> = BTreeMap::new();
    for (event, number) in events.iter().zip(0u64..) {
        if let EventKind::TokenApproved {
            token,
            ledger,
            symbol,
            decimals,
            fee,
            minting_account,
            ledger_kind,
            ledger_controllers,
            ledger_module_hash,
        } = &event.kind
        {
            if let Some(first) = approved_by.insert(*ledger, number) {
                return Err(ApprovalFailure::Twice {
                    ledger: *ledger,
                    first,
                    second: number,
                });
            }
            let Some((_, row)) = event
                .changes
                .tokens
                .iter()
                .rev()
                .find(|(id, _)| id == token)
            else {
                return Err(ApprovalFailure::NoRow {
                    event: number,
                    token: *token,
                });
            };
            let differs = [
                ("ledger", *ledger == row.ledger),
                ("symbol", *symbol == row.symbol),
                ("decimals", *decimals == row.decimals),
                ("fee", *fee == row.fee),
                ("minting_account", *minting_account == row.minting_account),
                ("ledger_kind", *ledger_kind == row.ledger_kind),
                (
                    "ledger_controllers",
                    *ledger_controllers == row.ledger_controllers,
                ),
                (
                    "ledger_module_hash",
                    *ledger_module_hash == row.ledger_module_hash,
                ),
                ("approved_event", row.approved_event.0 == number),
            ]
            .into_iter()
            .find(|(_, same)| !same);
            if let Some((field, _)) = differs {
                return Err(ApprovalFailure::Differs {
                    event: number,
                    token: *token,
                    field,
                });
            }
        }
        for (token, row) in &event.changes.tokens {
            let Some(first) = written.get(token) else {
                written.insert(*token, row);
                continue;
            };
            let field = if row.ledger_module_hash != first.ledger_module_hash {
                "ledger_module_hash"
            } else if row.ledger_controllers != first.ledger_controllers {
                "ledger_controllers"
            } else {
                continue;
            };
            return Err(ApprovalFailure::Rewritten {
                event: number,
                token: *token,
                field,
            });
        }
    }
    Ok(())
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
        .value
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
/// does the approved controllers with new code that comes after the approved code on SNS-W's
/// upgrade path for the ledger's SNS, and the reviewed pair. SNS-W is asked only when the
/// code alone changed. An SNS-W answer that does not verify is the error.
async fn verdict<S: Source>(
    sns: &mut SnsW<'_, S>,
    ledger: Principal,
    approved: &LedgerValues,
    reviewed: Option<&LedgerValues>,
    current: Option<&LedgerValues>,
) -> Result<Verdict, SourceError> {
    let not_explained = |reason: String| Ok(Verdict::ChangedNotExplained { reason });
    let Some(current) = current else {
        return not_explained("the canister does not exist".to_owned());
    };
    if current == approved {
        return Ok(Verdict::Unchanged);
    }
    if reviewed == Some(current) {
        return Ok(Verdict::ChangedReviewed);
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
        match sns.blesses(ledger, approved.module_hash, hash).await {
            Ok(()) => return Ok(Verdict::ChangedBlessed),
            Err(Unblessed::NotAnswered(reason)) => {
                return Ok(Verdict::NotChecked {
                    reason: format!(
                        "the code changed to {hash} and {reason}, so the change is not checked; run ledgers again later"
                    ),
                });
            }
            Err(Unblessed::Untrusted(error)) => return Err(error),
            Err(Unblessed::Reason(reason)) => reasons.push(reason),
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

/// Why SNS-W does not bless a code change.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Unblessed {
    /// The change is not an upgrade SNS-W knows.
    Reason(String),
    /// SNS-W did not answer, so the change is not checked.
    NotAnswered(String),
    /// SNS-W's answer does not verify: the command stops.
    Untrusted(SourceError),
}

/// SNS-W, asked at most once for its SNSes and once for each upgrade path.
struct SnsW<'a, S> {
    source: &'a S,
    snses: Option<Result<Vec<DeployedSns>, SourceError>>,
    /// The ledger wasm of each version on the upgrade path of each SNS, in path order, by
    /// governance canister.
    paths: BTreeMap<Principal, Result<Vec<Hash256>, SnsWError>>,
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

    async fn ledger_path(&mut self, governance: Principal) -> Result<Vec<Hash256>, SnsWError> {
        if let Some(answer) = self.paths.get(&governance) {
            return answer.clone();
        }
        let answer = walk(self.source, governance).await;
        self.paths.insert(governance, answer.clone());
        answer
    }

    /// Whether `hash` comes after the `approved` code on SNS-W's upgrade path for the SNS
    /// of `ledger`: an upgrade the SNS could make. The reason when not.
    async fn blesses(
        &mut self,
        ledger: Principal,
        approved: Option<Hash256>,
        hash: Hash256,
    ) -> Result<(), Unblessed> {
        let not_answered = |error: SnsWError| match error {
            SnsWError::Source(error @ SourceError::Untrusted { .. }) => Unblessed::Untrusted(error),
            error => Unblessed::NotAnswered(error.to_string()),
        };
        let snses = self
            .snses()
            .await
            .map_err(|error| not_answered(SnsWError::Source(error)))?;
        let Some(sns) = snses.iter().find(|sns| sns.ledger == Some(ledger)) else {
            return Err(Unblessed::Reason(format!(
                "the code changed to {hash} and this is not an SNS ledger: compare it with DFINITY's ledger releases"
            )));
        };
        let Some(governance) = sns.governance else {
            return Err(Unblessed::Reason(format!(
                "the code changed to {hash} and SNS-W names no governance canister for this ledger's SNS, so its upgrade path is not known"
            )));
        };
        let path = self.ledger_path(governance).await.map_err(not_answered)?;
        // The path runs forward from the last version with the approved code.
        let from = approved.and_then(|approved| path.iter().rposition(|step| *step == approved));
        let Some((before, after)) = from.and_then(|from| path.split_at_checked(from)) else {
            return Err(Unblessed::Reason(format!(
                "the code changed to {hash}, and the approved code {} is not a ledger wasm on SNS-W's upgrade path for this SNS, so the change cannot be placed on it",
                describe_hash(approved)
            )));
        };
        if after.iter().skip(1).any(|step| *step == hash) {
            return Ok(());
        }
        if before.contains(&hash) {
            return Err(Unblessed::Reason(format!(
                "the code changed to {hash}, which comes before the approved code on SNS-W's upgrade path for this SNS: a downgrade"
            )));
        }
        Err(Unblessed::Reason(format!(
            "the code changed to {hash}, which is not a ledger wasm on SNS-W's upgrade path for this SNS"
        )))
    }
}

/// The ledger wasm of every version on the upgrade path of the SNS whose governance canister
/// is `governance`, in path order, walked from the first version, `STEPS_PER_CALL` steps per
/// call. Each call starts at the last new version of the one before, and the walk ends when
/// a call brings no new version.
async fn walk<S: Source>(source: &S, governance: Principal) -> Result<Vec<Hash256>, SnsWError> {
    let mut seen: BTreeSet<SnsVersion> = BTreeSet::new();
    let mut hashes = Vec::new();
    let mut starting_at = None;
    for _ in 0..MAX_STEP_CALLS {
        let steps = source
            .upgrade_steps(governance, starting_at.take(), STEPS_PER_CALL)
            .await
            .map_err(SnsWError::Source)?;
        for version in steps {
            if seen.insert(version.clone()) {
                if let Ok(hash) = Hash256::from_slice(&version.ledger_wasm_hash) {
                    hashes.push(hash);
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
                "{name}: changed and blessed: the code {} comes after the approved code {} on SNS-W's upgrade path for this SNS",
                describe_hash(self.current.as_ref().and_then(|current| current.module_hash)),
                describe_hash(self.approved.module_hash)
            ),
            Verdict::ChangedReviewed => format!("{name}: changed and reviewed: {now}"),
            Verdict::ChangedNotExplained { reason } => format!(
                "{name}: changed and NOT explained: {reason} (approved {}; now {now})",
                self.approved.describe(),
            ),
            Verdict::NotChecked { reason } => format!(
                "{name}: NOT CHECKED: {reason} (approved {})",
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

    fn not_checked(&self) -> usize {
        self.ledgers
            .iter()
            .filter(|check| matches!(check.verdict, Verdict::NotChecked { .. }))
            .count()
    }

    /// The lines of the checks that failed.
    pub fn failures(&self) -> Vec<String> {
        let mut failed = self.log.module_hash.failures();
        failed.extend(self.log.history_failures());
        failed.extend(
            self.ledgers
                .iter()
                .filter(|check| matches!(check.verdict, Verdict::ChangedNotExplained { .. }))
                .map(LedgerCheck::line),
        );
        failed
    }

    /// 1 when a check failed, 2 when none failed but a ledger was not checked, 0 otherwise.
    pub fn exit_code(&self) -> u8 {
        if !self.log.passed() || self.unexplained() > 0 {
            EXIT_FAILED
        } else if self.not_checked() > 0 {
            EXIT_ERROR
        } else {
            EXIT_OK
        }
    }

    pub fn passed(&self) -> bool {
        self.exit_code() == EXIT_OK
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.log.lines();
        if let Some((ledger, values)) = &self.acked {
            lines.push(format!(
                "recorded as reviewed: {ledger}: {}",
                values.describe()
            ));
        }
        lines.extend(self.ledgers.iter().map(LedgerCheck::line));
        let not_checked = match self.not_checked() {
            0 => String::new(),
            1 => ", 1 ledger not checked".to_owned(),
            count => format!(", {count} ledgers not checked"),
        };
        lines.push(match (self.exit_code(), self.unexplained()) {
            (EXIT_OK, _) => "result: ok".to_owned(),
            (EXIT_FAILED, 0) => format!("result: FAILED{not_checked}"),
            (EXIT_FAILED, count) => {
                format!("result: FAILED, {count} ledgers changed and not explained{not_checked}")
            }
            _ => format!("result: NOT COMPLETE{not_checked}"),
        });
        lines
    }
}
