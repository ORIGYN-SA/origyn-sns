//! `verify`: the whole event log against the certified tip, the state it rebuilds, every
//! user operation run again, and the rebuilt state against every live query.

use std::collections::BTreeSet;

use candid::Principal;
use serde::Serialize;
use swapic_dex_api_canister::InitArgs;
use swapic_dex_core::events::{Event, EventKind};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{Owner, TransferKind};
use swapic_dex_core::replay::{self, Divergence};
use swapic_dex_core::store::{MemStore, StoreScan};
use swapic_dex_core::types::{Account, Config};

use crate::command::{CommandError, ATTEMPTS};
use crate::hash::Hash256;
use crate::init_arg::{self, InitCheck};
use crate::log::{self, DEFAULT_MAX_EVENTS};
use crate::source::{RootKey, Source};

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
    /// The module hash the DEX must run.
    pub expect_module_hash: Option<Hash256>,
    /// The longest log the tool reads.
    pub max_events: u64,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            expect_init: None,
            expect_module_hash: None,
            max_events: DEFAULT_MAX_EVENTS,
        }
    }
}

/// The re-run of every user operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RerunSummary {
    /// Events applied.
    pub events: usize,
    /// Operations run again.
    pub rerun: usize,
    /// One line per event whose re-run does not match its record.
    pub divergences: Vec<String>,
}

/// The module hash in the certified state tree against the one expected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HashCheck {
    pub expected: Hash256,
    pub found: Option<Hash256>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VerifyOutcome {
    pub root_key: RootKey,
    pub events: u64,
    pub tip: Hash256,
    pub rerun: RerunSummary,
    /// Invariants the rebuilt state breaks.
    pub broken_invariants: Vec<String>,
    pub compared: Compared,
    pub differences: Vec<Difference>,
    pub module_hash: Option<HashCheck>,
    pub init: Option<InitCheck>,
}

/// Runs `verify`. When the DEX writes events while the live queries are compared, the
/// comparison could mix two states, so it starts again from the new log, at most
/// `ATTEMPTS` times.
pub async fn verify<S: Source>(
    source: &S,
    options: &VerifyOptions,
) -> Result<VerifyOutcome, CommandError> {
    let mut known = Vec::new();
    for _ in 0..ATTEMPTS {
        let log = log::download(source, known, options.max_events).await?;
        let rebuilt = replay::rebuild(log.events.iter().cloned())?;
        let rerun = replay::rerun(&log.events)?;
        let asked = Asked {
            owners: &owners(&rebuilt, &log.events),
            position_owners: &position_owners(&rebuilt, &log.events),
        };
        let events = log.event_count();
        let (compared, differences) = compare::live_state(source, &rebuilt, events, &asked).await?;
        if log::current_length(source, events).await? != events {
            known = log.blocks;
            continue;
        }
        let module_hash = match options.expect_module_hash {
            Some(expected) => Some(HashCheck {
                expected,
                found: source
                    .canister_info(source.dex())
                    .await?
                    .and_then(|info| info.module_hash),
            }),
            None => None,
        };
        return Ok(VerifyOutcome {
            root_key: source.root_key(),
            events,
            tip: log.tip,
            rerun: RerunSummary {
                events: rerun.events,
                rerun: rerun.rerun,
                divergences: rerun.divergences.iter().map(divergence).collect(),
            },
            broken_invariants: broken_invariants(&rebuilt),
            compared,
            differences,
            module_hash,
            init: options
                .expect_init
                .as_ref()
                .map(|args| match installed_config(&log.events) {
                    Some(config) => init_arg::check(args, config),
                    None => InitCheck::no_install_event(),
                }),
        });
    }
    Err(CommandError::KeptChanging { attempts: ATTEMPTS })
}

/// The config the DEX was installed with: that of the `Installed` event that opens the log.
/// Upgrades and governance change the config later, so the config now proves nothing about
/// the install.
fn installed_config(events: &[Event]) -> Option<&Config> {
    match events.first().map(|event| &event.kind) {
        Some(EventKind::Installed { config }) => Some(config),
        _ => None,
    }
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
    pub fn passed(&self) -> bool {
        self.rerun.divergences.is_empty()
            && self.broken_invariants.is_empty()
            && self.differences.is_empty()
            && self
                .module_hash
                .as_ref()
                .is_none_or(|check| check.found == Some(check.expected))
            && self.init.as_ref().is_none_or(InitCheck::passed)
    }

    /// The result as lines a person reads.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "event log: {} events, tip {}, {} and chained from the first event",
                self.events, self.tip, self.root_key
            ),
            format!(
                "rerun: {} of {} events run again, {} divergences",
                self.rerun.rerun,
                self.rerun.events,
                self.rerun.divergences.len()
            ),
        ];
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
        lines.extend(
            self.differences
                .iter()
                .map(|difference| format!("difference: {difference}")),
        );
        if let Some(check) = &self.module_hash {
            lines.push(match check.found {
                Some(found) if found == check.expected => {
                    format!("module hash: {found}, as expected")
                }
                found => format!(
                    "module hash: expected {}, the certified state tree has {}: FAILED",
                    check.expected,
                    found.map_or_else(|| "no code".to_owned(), |hash| hash.to_string())
                ),
            });
        }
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
