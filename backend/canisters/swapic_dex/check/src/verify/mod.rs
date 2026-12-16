//! `verify`: the whole event log against the certified tip, the state it rebuilds, every
//! event run again with the authority of its recorded caller (pool creations, swaps,
//! liquidity, collected fees and deposits through the engine, every other kind by the rule
//! of the code that wrote it), and the rebuilt state against every live query.

use std::collections::BTreeSet;

use candid::Principal;
use serde::Serialize;
use swapic_dex_api_canister::InitArgs;
use swapic_dex_core::events::{Event, EventKind};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{Owner, TransferKind};
use swapic_dex_core::replay::{self, Divergence};
use swapic_dex_core::store::{MemStore, StoreScan};
use swapic_dex_core::types::Account;

use crate::command::{stand, CommandError, ATTEMPTS, EXIT_FAILED, EXIT_OK};
use crate::init_arg::{self, InitCheck};
use crate::log::{self, DEFAULT_MAX_EVENTS};
use crate::pins::{self, LogReport, Pins};
use crate::source::Source;

pub mod compare;
pub mod fields;

pub use compare::{Asked, Compared, Difference};

#[cfg(test)]
mod tests;

/// What `verify` checks besides the log and the live queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyOptions {
    /// The Init argument the DEX was installed with: the config of its install event must
    /// equal it.
    pub expect_init: Option<InitArgs>,
    /// The longest log the tool reads.
    pub max_events: u64,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            expect_init: None,
            max_events: DEFAULT_MAX_EVENTS,
        }
    }
}

/// The re-run of every event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RerunSummary {
    /// Events applied.
    pub events: usize,
    /// Events run again through the engine: pool creations, swaps, liquidity, collected
    /// fees and deposits.
    pub rerun: usize,
    /// Events of every other kind run again by the rule of the code that wrote them: the
    /// install, upgrades, settings, token rows, protocol fee collections, withdrawals and
    /// the steps of a transfer's record.
    pub checked: usize,
    /// One line per event whose re-run does not match its record.
    pub divergences: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VerifyOutcome {
    #[serde(flatten)]
    pub log: LogReport,
    pub rerun: RerunSummary,
    /// Invariants the rebuilt state breaks.
    pub broken_invariants: Vec<String>,
    pub compared: Compared,
    pub differences: Vec<Difference>,
    pub init: Option<InitCheck>,
}

/// What the log alone shows, before any live query.
struct LogChecks {
    rerun: RerunSummary,
    broken_invariants: Vec<String>,
    init: Option<InitCheck>,
    /// The lines of the checks above that failed, with the history's.
    failed: Vec<String>,
}

/// Runs `verify`. The log alone gives the re-run, the invariants and the install check;
/// then the rebuilt state is compared with the live queries. When the DEX wrote events while
/// they were compared, the comparison could mix two states, so it starts again with the new
/// events, at most `ATTEMPTS` times. The DEX's code is read once the comparison ends, and a
/// page certified no earlier than that read decides that the log did not change: a node
/// that is behind, or a reply from the query cache, cannot confirm a log older than the live
/// queries. The code and controllers are read again after that page. A difference found
/// the same on every attempt stands as a failure when the DEX kept writing, and an invariant
/// that any attempt found broken stands whatever later attempts find.
pub async fn verify<S: Source>(
    source: &S,
    options: &VerifyOptions,
    pins: &Pins,
) -> Result<VerifyOutcome, CommandError> {
    let mut log = log::download(source, None, options.max_events, pins.read_at).await?;
    let mut failed = Vec::new();
    // The differences every attempt so far found, the same each time.
    let mut every_attempt: Option<Vec<Difference>> = None;
    // The invariants any attempt so far found broken.
    let mut broken = Vec::new();
    for _ in 0..ATTEMPTS {
        // A later attempt's log holds the earlier one, so its failures stand if it stops.
        let rebuilt = replay::rebuild(log.events.iter().cloned())
            .map_err(|error| stand(&failed, error.into()))?;
        let checks = log_checks(source, &log, &rebuilt, &broken, options, pins)
            .map_err(|error| stand(&failed, error))?;
        failed.clone_from(&checks.failed);
        broken.clone_from(&checks.broken_invariants);
        let asked = Asked {
            owners: &owners(&rebuilt, &log.events),
            position_owners: &position_owners(&rebuilt, &log.events),
        };
        let events = log.event_count();
        let (compared, differences) = compare::live_state(source, &rebuilt, events, &asked)
            .await
            .map_err(|error| stand(&failed, error.into()))?;
        every_attempt = Some(match every_attempt {
            None => differences.clone(),
            Some(kept) => kept
                .into_iter()
                .filter(|difference| differences.contains(difference))
                .collect(),
        });
        // A certified time the IC reached after every live query answered.
        let compared_by = pins::read_code_after(source, &pins.code, log.certified_at)
            .await
            .map_err(|error| stand(&failed, error))?
            .time;
        let last = log::download(source, Some(log), options.max_events, compared_by)
            .await
            .map_err(|error| stand(&failed, error.into()))?;
        if last.event_count() != events {
            log = last;
            continue;
        }
        // The log did not change while the queries were compared: each difference fails.
        failed.extend(differences.iter().map(difference_line));
        let code = pins::read_code_again(source, &pins.code, last.certified_at)
            .await
            .map_err(|error| stand(&failed, error))?;
        return Ok(VerifyOutcome {
            log: LogReport::new(source.root_key(), &last, code, pins.tip),
            rerun: checks.rerun,
            broken_invariants: checks.broken_invariants,
            compared,
            differences,
            init: checks.init,
        });
    }
    // A difference the same on every attempt is no event the comparison caught midway.
    failed.extend(every_attempt.iter().flatten().map(difference_line));
    Err(stand(
        &failed,
        CommandError::KeptChanging { attempts: ATTEMPTS },
    ))
}

/// The line of `difference`, as the outcome and a failure that stands print it.
fn difference_line(difference: &Difference) -> String {
    format!("difference: {difference}")
}

/// The checks of the log alone: the re-run of every event, the invariants of the rebuilt
/// state, and the install against `--expect-init`. An invariant an earlier attempt found
/// broken (`broken_before`) stands too: a later state that keeps it proves nothing about the
/// state that broke it. A divergence stands by itself, since a later log holds every earlier
/// event.
fn log_checks<S: Source>(
    source: &S,
    log: &log::CheckedLog,
    rebuilt: &MemStore,
    broken_before: &[String],
    options: &VerifyOptions,
    pins: &Pins,
) -> Result<LogChecks, CommandError> {
    let report = replay::rerun_all(&log.events, &source.dex())?;
    let rerun = RerunSummary {
        events: report.events,
        rerun: report.rerun,
        checked: report.checked,
        divergences: report.divergences.iter().map(divergence).collect(),
    };
    let mut broken_invariants = broken_invariants(rebuilt);
    for before in broken_before {
        if !broken_invariants.contains(before) {
            broken_invariants.push(before.clone());
        }
    }
    let init = options
        .expect_init
        .as_ref()
        .map(|args| install_check(args, &log.events));
    let mut failed =
        LogReport::new(source.root_key(), log, pins.code.clone(), pins.tip).history_failures();
    failed.extend(
        rerun
            .divergences
            .iter()
            .map(|text| format!("divergence: {text}")),
    );
    failed.extend(
        broken_invariants
            .iter()
            .map(|text| format!("broken invariant: {text}")),
    );
    if let Some(init) = init.as_ref().filter(|init| !init.passed()) {
        failed.extend(init.lines());
    }
    Ok(LogChecks {
        rerun,
        broken_invariants,
        init,
        failed,
    })
}

/// The install against `args`: the config the `Installed` event that opens the log wrote,
/// which is the config the DEX ran with, and the payload that event states, which must be
/// that config too. Upgrades and governance change the config later, so the config now
/// proves nothing about the install.
fn install_check(args: &InitArgs, events: &[Event]) -> InitCheck {
    let Some(event) = events.first() else {
        return InitCheck::no_install_event();
    };
    let EventKind::Installed { config: payload } = &event.kind else {
        return InitCheck::no_install_event();
    };
    let Some(written) = &event.changes.config else {
        return InitCheck::no_config_written();
    };
    let mut check = init_arg::check(args, written);
    if payload != written {
        check.mismatches.push(init_arg::payload_mismatch());
    }
    check
}

/// Every principal the rebuilt state knows: event callers, and the owners of balances,
/// positions and transfer accounts.
fn owners(rebuilt: &MemStore, events: &[Event]) -> BTreeSet<Principal> {
    let mut owners: BTreeSet<Principal> = events.iter().map(|event| event.caller).collect();
    owners.extend(
        rebuilt
            .scan_balances()
            .into_iter()
            .map(|(account, _, _)| account.owner),
    );
    owners.extend(
        rebuilt
            .scan_positions()
            .into_iter()
            .map(|(_, position)| position.owner.owner),
    );
    for (_, record) in rebuilt.scan_transfers() {
        if let Owner::Account(account) = record.owner {
            owners.insert(account.owner);
        }
        owners.insert(match record.kind {
            TransferKind::Deposit { from } => from.owner,
            TransferKind::Withdrawal { to } => to.owner,
        });
    }
    owners
}

/// Every account that held a position: the owners of the open positions and every owner a
/// liquidity event names, so a position the log closed is looked for too.
fn position_owners(rebuilt: &MemStore, events: &[Event]) -> BTreeSet<Account> {
    let mut accounts: BTreeSet<Account> = rebuilt
        .scan_positions()
        .into_iter()
        .map(|(_, position)| position.owner)
        .collect();
    accounts.extend(events.iter().filter_map(|event| match &event.kind {
        EventKind::LiquidityAdded(added) => Some(added.owner),
        EventKind::LiquidityRemoved(removed) => Some(removed.owner),
        EventKind::FeesCollected(collected) => Some(collected.owner),
        _ => None,
    }));
    accounts
}

fn broken_invariants(rebuilt: &MemStore) -> Vec<String> {
    invariants::check(rebuilt)
        .into_iter()
        .chain(invariants::check_pools(rebuilt))
        .map(|violation| format!("{violation:?}"))
        .collect()
}

fn divergence(divergence: &Divergence) -> String {
    let mut parts = Vec::new();
    if let Some(refused) = &divergence.refused {
        parts.push(format!("the operation is refused now: {refused:?}"));
    }
    if let Some((recorded, now)) = &divergence.payload {
        parts.push(format!(
            "the payload differs: recorded {recorded:?}, now {now:?}"
        ));
    }
    if !divergence.state.is_empty() {
        parts.push(format!("the state differs: {:?}", divergence.state));
    }
    format!("event {}: {}", divergence.event.0, parts.join("; "))
}

impl VerifyOutcome {
    /// 0 when every check passed, 1 otherwise: verify checks everything it reads or stops.
    pub fn exit_code(&self) -> u8 {
        if self.passed() {
            EXIT_OK
        } else {
            EXIT_FAILED
        }
    }

    pub fn passed(&self) -> bool {
        self.log.passed()
            && self.rerun.divergences.is_empty()
            && self.broken_invariants.is_empty()
            && self.differences.is_empty()
            && self.init.as_ref().is_none_or(InitCheck::passed)
    }

    /// The result as lines a person reads.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.log.lines();
        lines.push(format!(
            "rerun: {} events run again ({} through the engine, {} by the rule of the code that wrote them), {} divergences",
            self.rerun.events,
            self.rerun.rerun,
            self.rerun.checked,
            self.rerun.divergences.len()
        ));
        lines.extend(
            self.rerun
                .divergences
                .iter()
                .map(|text| format!("divergence: {text}")),
        );
        if self.broken_invariants.is_empty() {
            lines.push("invariants: none broken".to_owned());
        }
        lines.extend(
            self.broken_invariants
                .iter()
                .map(|text| format!("broken invariant: {text}")),
        );
        let compared = &self.compared;
        lines.push(format!(
            "compared with the live queries, each answered by one node and not certified: the config, {} tokens, {} pools, {} ticks, {} positions, the balances of {} owners, {} open transfers: {} differences",
            compared.tokens,
            compared.pools,
            compared.ticks,
            compared.positions,
            compared.owners,
            compared.transfers,
            self.differences.len()
        ));
        lines.extend(self.differences.iter().map(difference_line));
        if let Some(init) = &self.init {
            lines.extend(init.lines());
        }
        lines.push(if self.passed() {
            "result: ok".to_owned()
        } else {
            "result: FAILED".to_owned()
        });
        lines
    }
}
