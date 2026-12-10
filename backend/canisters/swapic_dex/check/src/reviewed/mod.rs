//! The local file of reviewed ledger values: per ledger, the code and the controllers a
//! person checked with `ledgers --ack`. A later ack of the same ledger replaces the earlier
//! one. The file is JSON, readable and editable by hand.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use candid::Principal;
use serde::{Deserialize, Serialize};

use crate::hash::{Hash256, HashError};
use crate::ledgers::LedgerValues;

#[cfg(test)]
mod tests;

/// The folder the tool keeps its files in, under the user's config directory.
const FOLDER: &str = "swapic_dex_check";
const FILE: &str = "reviewed-ledgers.json";

/// The reviewed values, by ledger.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reviewed {
    pub ledgers: BTreeMap<Principal, LedgerValues>,
}

/// Why the file could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewedError {
    Read {
        path: PathBuf,
        message: String,
    },
    Write {
        path: PathBuf,
        message: String,
    },
    /// The file is not the JSON this tool writes.
    Format {
        path: PathBuf,
        message: String,
    },
    Principal {
        path: PathBuf,
        text: String,
    },
    Hash {
        path: PathBuf,
        error: HashError,
    },
}

/// The file as JSON.
#[derive(Debug, Default, Deserialize, Serialize)]
struct File {
    ledgers: BTreeMap<String, Entry>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Entry {
    module_hash: Option<String>,
    controllers: Vec<String>,
}

/// The operating systems whose config directories differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    /// Linux and the other Unix systems: the XDG config directory.
    Unix,
}

impl Os {
    /// The system the tool was built for.
    pub const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

/// The default path of the file in the user's config directory, from the environment
/// variable `var` gives; `None` when the variables it needs are not set.
pub fn default_path(os: Os, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| {
        var(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let config = match os {
        Os::MacOs => set("HOME")?.join("Library").join("Application Support"),
        Os::Windows => set("APPDATA")?,
        Os::Unix => match set("XDG_CONFIG_HOME") {
            Some(dir) => dir,
            None => set("HOME")?.join(".config"),
        },
    };
    Some(config.join(FOLDER).join(FILE))
}

/// Reads the file; a file that does not exist yet holds no reviews.
pub fn load(path: &Path) -> Result<Reviewed, ReviewedError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Reviewed::default())
        }
        Err(error) => {
            return Err(ReviewedError::Read {
                path: path.to_owned(),
                message: error.to_string(),
            })
        }
    };
    let file: File = serde_json::from_str(&text).map_err(|error| ReviewedError::Format {
        path: path.to_owned(),
        message: error.to_string(),
    })?;
    let mut ledgers = BTreeMap::new();
    for (ledger, entry) in file.ledgers {
        let principal = |text: &str| {
            Principal::from_text(text).map_err(|_| ReviewedError::Principal {
                path: path.to_owned(),
                text: text.to_owned(),
            })
        };
        let module_hash = entry
            .module_hash
            .map(|hash| hash.parse::<Hash256>())
            .transpose()
            .map_err(|error| ReviewedError::Hash {
                path: path.to_owned(),
                error,
            })?;
        let controllers = entry
            .controllers
            .iter()
            .map(|text| principal(text))
            .collect::<Result<Vec<_>, _>>()?;
        ledgers.insert(
            principal(&ledger)?,
            LedgerValues::new(module_hash, controllers),
        );
    }
    Ok(Reviewed { ledgers })
}

/// Writes the file, and the folders it needs.
pub fn save(path: &Path, reviewed: &Reviewed) -> Result<(), ReviewedError> {
    let file = File {
        ledgers: reviewed
            .ledgers
            .iter()
            .map(|(ledger, values)| {
                let entry = Entry {
                    module_hash: values.module_hash.map(|hash| hash.to_string()),
                    controllers: values.controllers.iter().map(Principal::to_text).collect(),
                };
                (ledger.to_text(), entry)
            })
            .collect(),
    };
    let write_error = |error: std::io::Error| ReviewedError::Write {
        path: path.to_owned(),
        message: error.to_string(),
    };
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        std::fs::create_dir_all(folder).map_err(write_error)?;
    }
    let text = serde_json::to_string_pretty(&file).unwrap_or_default();
    std::fs::write(path, format!("{text}\n")).map_err(write_error)
}

impl fmt::Display for ReviewedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, message } => {
                write!(f, "cannot read {}: {message}", path.display())
            }
            Self::Write { path, message } => {
                write!(f, "cannot write {}: {message}", path.display())
            }
            Self::Format { path, message } => write!(
                f,
                "{} is not a file of reviewed ledgers: {message}",
                path.display()
            ),
            Self::Principal { path, text } => {
                write!(f, "{}: {text:?} is not a principal", path.display())
            }
            Self::Hash { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}
