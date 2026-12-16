//! The install argument the DEX must have been installed with, read from candid text, and
//! checked against the config the install event that opens the log wrote.

use std::fmt;

use candid::types::TypeInner;
use candid_parser::utils::CandidSource;
use serde::Serialize;
use swapic_dex_api_canister::{Args, InitArgs};
use swapic_dex_core::types::Config;

use crate::render;
use crate::verify::fields::{core_limits, fee_tier, limit_fields, version, wire_limits, Fields};

#[cfg(test)]
mod tests;

/// The DEX's candid interface: it types the argument text.
const DEX_DID: &str = include_str!("../../../api/can.did");

/// Why the argument text is not an install argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitArgError {
    /// The candid interface built into the tool does not load or has no install argument.
    Interface(String),
    /// The text is not candid values.
    Parse(String),
    /// The values are not of the install argument's type.
    Type(String),
    /// The argument is an upgrade argument.
    NotInit,
}

/// One field where the argument and the installed config differ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InitMismatch {
    pub field: String,
    pub argument: String,
    pub installed: String,
}

/// The config of the install event against the install argument.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InitCheck {
    pub mismatches: Vec<InitMismatch>,
    /// The limits the DEX installed when the argument leaves them to its defaults, which the
    /// tool does not know.
    pub default_limits: Option<String>,
}

/// Reads the install argument from candid text, as a proposal gives it:
/// `(variant { Init = record { ... } })`.
pub fn parse(text: &str) -> Result<InitArgs, InitArgError> {
    parse_with(DEX_DID, text)
}

fn parse_with(did: &str, text: &str) -> Result<InitArgs, InitArgError> {
    let (env, service) = CandidSource::Text(did)
        .load()
        .map_err(|error| InitArgError::Interface(error.to_string()))?;
    let Some(TypeInner::Class(types, _)) = service.as_ref().map(|service| service.as_ref()) else {
        return Err(InitArgError::Interface(
            "the service has no install argument".to_owned(),
        ));
    };
    let bytes = candid_parser::parse_idl_args(text)
        .map_err(|error| InitArgError::Parse(error.to_string()))?
        .to_bytes_with_types(&env, types)
        .map_err(|error| InitArgError::Type(error.to_string()))?;
    match candid::decode_one::<Args>(&bytes)
        .map_err(|error| InitArgError::Type(error.to_string()))?
    {
        Args::Init(args) => Ok(args),
        Args::Upgrade(_) => Err(InitArgError::NotInit),
    }
}

/// The mismatch of an install event whose payload states another config than the one its
/// changes write, which the DEX ran with.
pub fn payload_mismatch() -> InitMismatch {
    InitMismatch {
        field: "event 0".to_owned(),
        argument: "a payload equal to the config the event writes".to_owned(),
        installed: "a payload that differs from the config the event writes".to_owned(),
    }
}

/// Compares the config the install event wrote with the install argument.
pub fn check(args: &InitArgs, config: &Config) -> InitCheck {
    let mut argument: Fields = vec![
        ("test_mode", args.test_mode.to_string()),
        (
            "version",
            version(args.version.major, args.version.minor, args.version.patch),
        ),
        ("commit_hash", render::text(&args.commit_hash)),
        ("sns_governance", args.sns_governance.to_text()),
        ("guardians", render::principals(&args.guardians)),
        (
            "fee_tiers",
            render::list(
                args.fee_tiers
                    .iter()
                    .map(|tier| fee_tier(tier.fee, tier.tick_spacing)),
            ),
        ),
    ];
    let mut installed: Fields = vec![
        ("test_mode", config.test_mode.to_string()),
        (
            "version",
            version(
                config.version.major,
                config.version.minor,
                config.version.patch,
            ),
        ),
        ("commit_hash", render::text(&config.commit_hash)),
        ("sns_governance", config.sns_governance.to_text()),
        ("guardians", render::principals(&config.guardians)),
        (
            "fee_tiers",
            render::list(
                config
                    .fee_tiers
                    .iter()
                    .map(|tier| fee_tier(tier.fee.pips(), tier.tick_spacing.get())),
            ),
        ),
    ];
    let installed_limits = limit_fields(core_limits(&config.limits));
    let default_limits = match &args.limits {
        Some(limits) => {
            argument.extend(limit_fields(wire_limits(limits)));
            installed.extend(installed_limits);
            None
        }
        None => Some(render::list(
            installed_limits
                .into_iter()
                .map(|(name, value)| format!("{name} = {value}")),
        )),
    };
    let mismatches = argument
        .into_iter()
        .zip(installed)
        .filter(|((_, argument), (_, installed))| argument != installed)
        .map(|((field, argument), (_, installed))| InitMismatch {
            field: field.to_owned(),
            argument,
            installed,
        })
        .collect();
    InitCheck {
        mismatches,
        default_limits,
    }
}

impl InitCheck {
    /// The check of a log whose first event is not an install.
    pub fn no_install_event() -> Self {
        Self {
            mismatches: vec![InitMismatch {
                field: "event 0".to_owned(),
                argument: "the install".to_owned(),
                installed: "not an install event".to_owned(),
            }],
            default_limits: None,
        }
    }

    /// The check of an install event whose changes write no config.
    pub fn no_config_written() -> Self {
        Self {
            mismatches: vec![InitMismatch {
                field: "event 0".to_owned(),
                argument: "the install".to_owned(),
                installed: "an install event that writes no config".to_owned(),
            }],
            default_limits: None,
        }
    }

    pub fn passed(&self) -> bool {
        self.mismatches.is_empty()
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .mismatches
            .iter()
            .map(|mismatch| {
                format!(
                    "init argument: {}: argument {}, installed {}: FAILED",
                    mismatch.field, mismatch.argument, mismatch.installed
                )
            })
            .collect();
        if lines.is_empty() {
            lines.push(
                "init argument: the config of the install event (event 0) matches it".to_owned(),
            );
        }
        if let Some(limits) = &self.default_limits {
            lines.push(format!(
                "init argument: it leaves the limits to the DEX's defaults; the DEX installed {limits}"
            ));
        }
        lines
    }
}

impl fmt::Display for InitArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interface(error) => {
                write!(f, "the DEX's candid interface does not load: {error}")
            }
            Self::Parse(error) => write!(f, "the install argument is not candid text: {error}"),
            Self::Type(error) => write!(
                f,
                "the install argument is not (variant {{ Init = record {{ ... }} }}): {error}"
            ),
            Self::NotInit => f.write_str(
                "the argument is an upgrade argument, not (variant { Init = record { ... } })",
            ),
        }
    }
}
