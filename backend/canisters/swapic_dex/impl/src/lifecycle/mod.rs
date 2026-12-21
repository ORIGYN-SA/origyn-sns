//! Install and upgrade. `init` accepts only `Args::Init` and `post_upgrade` only
//! `Args::Upgrade`. Every refused check traps: a refused install leaves no canister state and
//! a refused upgrade leaves the old code running. There is no `pre_upgrade`.

mod init;
mod post_upgrade;

use candid::Principal;
use ic_stable_structures::Memory;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::governance::{check_tier_fee, ActionError};
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{Config, EventId, PauseState, TransferId};
use utils::consts::SNS_GOVERNANCE_CANISTER_ID;

pub use swapic_dex_api_canister::Args;

use crate::custody::{check_resolutions, resolve_transfers, ResolveError};
use crate::env::Env;
use crate::state::config::{
    check_commit_hash, check_fee_tiers, check_guardians, check_limits, default_limits,
    CommitHashTooLong, FeeTierListError, GuardianListError, LimitError, LAYOUT_VERSION,
};
use crate::state::{CommitError, State};
use crate::wire::{build_version_from_wire, fee_tier_from_wire, limits_from_wire, FeeTierError};

/// Why an install was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    /// An install takes `Args::Init`.
    UpgradeArgument,
    /// The anonymous principal cannot be the governance canister, in test mode either.
    GovernanceAnonymous,
    /// The DEX cannot be its own governance canister, in test mode either.
    GovernanceIsDex,
    /// Outside test mode, the governance canister must be ORIGYN's.
    GovernanceNotOrigyn {
        given: Principal,
    },
    CommitHash(CommitHashTooLong),
    FeeTier(FeeTierError),
    /// A tier that AddFeeTier would refuse: `TierFeeOutOfRange`.
    Tier(ActionError),
    FeeTiers(FeeTierListError),
    Guardians(GuardianListError),
    /// The DEX cannot be its own guardian.
    GuardianIsDex,
    Limits(LimitError),
    /// The event log already holds events.
    AlreadyInstalled,
    Commit(CommitError),
}

/// Why an upgrade was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradeError {
    /// An upgrade takes `Args::Upgrade`.
    InitArgument,
    /// The stored layout is not one this code reads: `found` is the layout version the
    /// stored config names, `None` when not even that decodes. Checked before anything else
    /// is read.
    UnknownLayout {
        found: Option<u32>,
    },
    CommitHash(CommitHashTooLong),
    /// The upgrade names a transfer it may not resolve; nothing is resolved.
    Resolution(ResolveError),
    Commit(CommitError),
}

/// What an upgrade wrote: its `Upgraded` event, and the refund withdrawals its resolutions
/// committed, to send once the upgrade has finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upgraded {
    pub event: EventId,
    pub refunds: Vec<TransferId>,
}

/// The first install: checks the argument, writes the configuration with every switch
/// running and no tokens, and logs `Installed`. It refuses what a proposal would refuse later:
/// a fee tier AddFeeTier refuses, and the DEX as a guardian.
pub fn install<M: Memory>(
    state: &mut State<M>,
    env: &impl Env,
    args: Args,
) -> Result<EventId, InstallError> {
    let Args::Init(args) = args else {
        return Err(InstallError::UpgradeArgument);
    };
    if !state.log.is_empty() {
        return Err(InstallError::AlreadyInstalled);
    }
    let dex = env.canister_id();
    if args.sns_governance == Principal::anonymous() {
        return Err(InstallError::GovernanceAnonymous);
    }
    if args.sns_governance == dex {
        return Err(InstallError::GovernanceIsDex);
    }
    if !args.test_mode && args.sns_governance != SNS_GOVERNANCE_CANISTER_ID {
        return Err(InstallError::GovernanceNotOrigyn {
            given: args.sns_governance,
        });
    }
    check_commit_hash(&args.commit_hash).map_err(InstallError::CommitHash)?;
    let fee_tiers = args
        .fee_tiers
        .iter()
        .map(fee_tier_from_wire)
        .collect::<Result<Vec<_>, _>>()
        .map_err(InstallError::FeeTier)?;
    for tier in &fee_tiers {
        check_tier_fee(*tier).map_err(InstallError::Tier)?;
    }
    check_fee_tiers(&fee_tiers).map_err(InstallError::FeeTiers)?;
    check_guardians(&args.guardians).map_err(InstallError::Guardians)?;
    if args.guardians.contains(&dex) {
        return Err(InstallError::GuardianIsDex);
    }
    let limits = args
        .limits
        .as_ref()
        .map_or_else(default_limits, limits_from_wire);
    check_limits(&limits).map_err(InstallError::Limits)?;
    let config = Config {
        layout_version: LAYOUT_VERSION,
        version: build_version_from_wire(&args.version),
        commit_hash: args.commit_hash,
        test_mode: args.test_mode,
        sns_governance: args.sns_governance,
        guardians: args.guardians,
        paused: PauseState::default(),
        protocol_fee_divisor: 0,
        fee_tiers,
        limits,
    };
    let mut overlay = Overlay::new(&state.store);
    overlay.set_config(config.clone());
    let changes = overlay.into_changes();
    state
        .commit(env, EventKind::Installed { config }, changes)
        .map_err(InstallError::Commit)
}

/// Every later version: checks the stored layout and the transfer resolutions, records the
/// new version and logs `Upgraded`, then settles each resolved Stuck transfer. All of it runs
/// `upgrading`, so its events may use the room the log keeps for upgrades.
pub fn upgrade<M: Memory>(
    state: &mut State<M>,
    env: &impl Env,
    args: Args,
) -> Result<Upgraded, UpgradeError> {
    state.upgrading(|state| upgrade_steps(state, env, args))
}

/// The steps of `upgrade`.
fn upgrade_steps<M: Memory>(
    state: &mut State<M>,
    env: &impl Env,
    args: Args,
) -> Result<Upgraded, UpgradeError> {
    let Args::Upgrade(args) = args else {
        return Err(UpgradeError::InitArgument);
    };
    let found = state.store.layout_version();
    if found != Some(LAYOUT_VERSION) {
        return Err(UpgradeError::UnknownLayout { found });
    }
    check_commit_hash(&args.commit_hash).map_err(UpgradeError::CommitHash)?;
    let config = state.store.config();
    let resolutions = args.resolve_transfers.as_deref().unwrap_or_default();
    let resolved =
        check_resolutions(&state.store, resolutions).map_err(UpgradeError::Resolution)?;
    let version = build_version_from_wire(&args.version);
    let mut overlay = Overlay::new(&state.store);
    overlay.set_config(Config {
        version,
        commit_hash: args.commit_hash.clone(),
        ..config
    });
    let changes = overlay.into_changes();
    let kind = EventKind::Upgraded {
        version,
        commit_hash: args.commit_hash,
    };
    let id = state
        .commit(env, kind, changes)
        .map_err(UpgradeError::Commit)?;
    let refunds =
        resolve_transfers(state, env, resolved, version).map_err(UpgradeError::Resolution)?;
    Ok(Upgraded { event: id, refunds })
}

#[cfg(test)]
mod tests;
