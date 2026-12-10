//! The command line: arguments, the command they ask for, and what the tool prints.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use candid::Principal;
use clap::{Parser, Subcommand};
use serde::Serialize;

use crate::agent::{AgentSource, Network, NetworkError, MAINNET_URL};
use crate::command::{CommandError, EXIT_ERROR, EXIT_FAILED, EXIT_OK};
use crate::hash::{Hash256, HashError};
use crate::init_arg::{self, InitArgError};
use crate::ledgers::{self, Ack};
use crate::log::DEFAULT_MAX_EVENTS;
use crate::pins::{self, CodeCheck, Pins, TipPin, TipPinError};
use crate::reviewed::{self, Os, ReviewedError};
use crate::solvency;
use crate::source::{RootKey, Source};
use crate::verify::{self, VerifyOptions};

#[cfg(test)]
mod tests;

const ABOUT: &str = "Checks a live Swapic DEX against its own certified event log.";

const LONG_ABOUT: &str = "Checks a live Swapic DEX against its own certified event log.

It reads mainnet by default, through https://icp-api.io, and checks every answer with the
IC's signature and mainnet's root key.

The DEX certifies its own log, so a log that checks out proves only that the code running
now stands behind it. Every command prints the DEX's module hash and its event log's tip:
--expect-module-hash ties a run to known code, and --expect-tip with an earlier run's tip
proves the log only grew since.

Exit status: 0 when every check passes; 1 when a check fails, an answer whose certificate or
signature does not verify included; 2 for a usage error or a network that does not answer.";

#[derive(Debug, Parser)]
#[command(name = "swapic_dex_check", version, about = ABOUT, long_about = LONG_ABOUT)]
pub struct Cli {
    /// The DEX canister id
    #[arg(long, global = true, value_name = "CANISTER_ID")]
    pub dex: Option<String>,

    /// The IC API to read from
    #[arg(long, global = true, value_name = "URL", default_value = MAINNET_URL)]
    pub url: String,

    /// Ask the network for its root key instead of using mainnet's. Only for a local test
    /// network on this machine, named by a loopback address (127.0.0.0/8 or ::1, not
    /// localhost), and read with no proxy
    #[arg(long, global = true)]
    pub fetch_root_key: bool,

    /// The module hash the DEX must run, as 64 hex digits
    #[arg(long, global = true, value_name = "HEX")]
    pub expect_module_hash: Option<String>,

    /// The events and the tip of an earlier run's "event log" line: the log must start with
    /// exactly those events, which proves it only grew since
    #[arg(long, global = true, value_name = "N:HASH")]
    pub expect_tip: Option<String>,

    /// The longest event log the tool reads. The whole log is kept in memory, a few hundred
    /// bytes per event; a DEX that states a longer log fails the check
    #[arg(long, global = true, value_name = "COUNT", default_value_t = DEFAULT_MAX_EVENTS)]
    pub max_events: u64,

    /// Print the result as JSON instead of lines
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check the event log, the state it builds, and every live query
    ///
    /// Downloads the whole event log and checks it against the tip hash the IC certifies,
    /// rebuilds the state from it, runs every user operation again, and compares the rebuilt
    /// state with every live query of the DEX.
    Verify {
        /// A file with the install argument in candid text, such as
        /// (variant { Init = record { ... } }): the installed config must equal it
        #[arg(long, value_name = "FILE")]
        expect_init: Option<PathBuf>,
    },

    /// Compare each token's ledger balance with the DEX's books
    ///
    /// The books are every DEX balance, every pool reserve, the protocol fees and the open
    /// withdrawals. With no transfer open, the ledger must hold exactly the books. While
    /// transfers are open, it may hold anything from the books less the open withdrawals to
    /// the books plus the open deposits. Less is a shortfall, which fails the check; more is a
    /// surplus, shown for information only.
    Solvency,

    /// Check each approved ledger's code and controllers
    ///
    /// A ledger passes when it runs exactly the code and has exactly the controllers it was
    /// approved with; when only its code changed, to a ledger wasm that comes after the
    /// approved one on SNS-W's upgrade path for its SNS; or when a person reviewed exactly its
    /// current code and controllers and recorded them with --ack. Anything else fails the
    /// check: it is a reason to pause the token.
    Ledgers {
        /// The file of reviewed ledger values [default: reviewed-ledgers.json in the
        /// swapic_dex_check folder of your config directory]
        #[arg(long, value_name = "FILE")]
        reviewed: Option<PathBuf>,

        /// Record that a person reviewed LEDGER with the code HASH and the controllers of
        /// --controllers, then check. Refused unless the ledger has exactly that pair
        #[arg(long, num_args = 2, value_names = ["LEDGER", "HASH"], requires = "controllers")]
        ack: Option<Vec<String>>,

        /// The controllers the reviewed ledger has, comma separated, or none
        #[arg(long, value_name = "LIST", value_delimiter = ',', requires = "ack")]
        controllers: Option<Vec<String>>,
    },
}

/// The command to run, with its arguments read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    Verify(VerifyOptions),
    Solvency,
    Ledgers { reviewed: PathBuf, ack: Option<Ack> },
}

impl Task {
    /// The command's name, as the JSON result gives it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Verify(_) => "verify",
            Self::Solvency => "solvency",
            Self::Ledgers { .. } => "ledgers",
        }
    }
}

/// Everything a run needs, read from the arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub network: Network,
    pub dex: Principal,
    pub json: bool,
    pub max_events: u64,
    /// `--expect-module-hash`.
    pub expect_module_hash: Option<Hash256>,
    /// `--expect-tip`.
    pub expect_tip: Option<TipPin>,
    pub task: Task,
}

/// An argument the tool cannot use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageError {
    MissingDex,
    Principal {
        flag: &'static str,
        text: String,
    },
    Hash {
        flag: &'static str,
        error: HashError,
    },
    ReadFile {
        path: PathBuf,
        message: String,
    },
    InitArg(InitArgError),
    Tip(TipPinError),
    Network(NetworkError),
    /// No `--reviewed` file, and no config directory to put it in.
    NoConfigDir,
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDex => f.write_str("--dex <CANISTER_ID> is required"),
            Self::Principal { flag, text } => write!(f, "{flag}: {text:?} is not a principal"),
            Self::Hash { flag, error } => write!(f, "{flag}: {error}"),
            Self::ReadFile { path, message } => {
                write!(f, "cannot read {}: {message}", path.display())
            }
            Self::InitArg(error) => write!(f, "--expect-init: {error}"),
            Self::Tip(error) => write!(f, "--expect-tip: {error}"),
            Self::Network(error) => error.fmt(f),
            Self::NoConfigDir => f.write_str(
                "no config directory is known (HOME is not set): name the file with --reviewed <FILE>",
            ),
        }
    }
}

fn principal(flag: &'static str, text: &str) -> Result<Principal, UsageError> {
    Principal::from_text(text).map_err(|_| UsageError::Principal {
        flag,
        text: text.to_owned(),
    })
}

fn hash(flag: &'static str, text: &str) -> Result<Hash256, UsageError> {
    text.parse()
        .map_err(|error| UsageError::Hash { flag, error })
}

/// The principals of `--controllers`; `none` is the empty set.
fn controllers(list: &[String]) -> Result<Vec<Principal>, UsageError> {
    if let [only] = list {
        if only == "none" {
            return Ok(Vec::new());
        }
    }
    list.iter()
        .map(|text| principal("--controllers", text))
        .collect()
}

impl Settings {
    /// Reads the arguments; `var` gives environment variables, for the default path of the
    /// reviewed file.
    pub fn from_cli(cli: Cli, var: impl Fn(&str) -> Option<OsString>) -> Result<Self, UsageError> {
        let network = Network {
            url: cli.url,
            fetch_root_key: cli.fetch_root_key,
        };
        network.check().map_err(UsageError::Network)?;
        let dex = principal("--dex", &cli.dex.ok_or(UsageError::MissingDex)?)?;
        let expect_module_hash = cli
            .expect_module_hash
            .map(|text| hash("--expect-module-hash", &text))
            .transpose()?;
        let expect_tip = cli
            .expect_tip
            .map(|text| text.parse().map_err(UsageError::Tip))
            .transpose()?;
        let task = match cli.command {
            Command::Verify { expect_init } => Task::Verify(VerifyOptions {
                expect_init: expect_init.map(|path| read_init(&path)).transpose()?,
                max_events: cli.max_events,
            }),
            Command::Solvency => Task::Solvency,
            Command::Ledgers {
                reviewed,
                ack,
                controllers: named,
            } => Task::Ledgers {
                reviewed: match reviewed {
                    Some(path) => path,
                    None => {
                        reviewed::default_path(Os::CURRENT, var).ok_or(UsageError::NoConfigDir)?
                    }
                },
                ack: match (ack.as_deref(), named.as_deref()) {
                    (Some([ledger, text]), Some(named)) => Some(Ack {
                        ledger: principal("--ack", ledger)?,
                        hash: hash("--ack", text)?,
                        controllers: controllers(named)?,
                    }),
                    _ => None,
                },
            },
        };
        Ok(Self {
            network,
            dex,
            json: cli.json,
            max_events: cli.max_events,
            expect_module_hash,
            expect_tip,
            task,
        })
    }
}

fn read_init(path: &Path) -> Result<swapic_dex_api_canister::InitArgs, UsageError> {
    let text = std::fs::read_to_string(path).map_err(|error| UsageError::ReadFile {
        path: path.to_owned(),
        message: error.to_string(),
    })?;
    init_arg::parse(&text).map_err(UsageError::InitArg)
}

/// What a run prints, and its exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Serialize)]
struct JsonResult<'a, T> {
    command: &'static str,
    passed: bool,
    result: &'a T,
}

/// What a result names once the tool has connected, besides its own lines: the root key that
/// checks the answers, and the DEX's module hash once it was read.
#[derive(Clone, Copy, Serialize)]
struct Checked<'a> {
    root_key: &'a RootKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    module_hash: Option<&'a CodeCheck>,
}

impl Checked<'_> {
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("answers are checked as {}", self.root_key)];
        lines.extend(self.module_hash.map(CodeCheck::line));
        lines
    }
}

/// A check that failed before it could give its whole result.
#[derive(Serialize)]
struct JsonFailure<'a> {
    command: &'static str,
    passed: bool,
    failure: &'a str,
    #[serde(flatten)]
    checked: Checked<'a>,
}

#[derive(Serialize)]
struct JsonError<'a> {
    error: &'a str,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    checked: Option<Checked<'a>>,
}

impl Output {
    /// A usage or read error: `checked` once the tool has connected.
    fn error(json: bool, code: u8, message: &str, checked: Option<Checked<'_>>) -> Self {
        let stdout = if json {
            let error = JsonError {
                error: message,
                checked,
            };
            format!(
                "{}\n",
                serde_json::to_string_pretty(&error).unwrap_or_default()
            )
        } else {
            String::new()
        };
        let mut stderr = vec![format!("error: {message}")];
        stderr.extend(checked.iter().flat_map(Checked::lines));
        Self {
            code,
            stdout,
            stderr: format!("{}\n", stderr.join("\n")),
        }
    }

    fn outcome<T: Serialize>(
        json: bool,
        command: &'static str,
        passed: bool,
        lines: Vec<String>,
        result: &T,
    ) -> Self {
        let stdout = if json {
            let result = JsonResult {
                command,
                passed,
                result,
            };
            serde_json::to_string_pretty(&result).unwrap_or_default()
        } else {
            lines.join("\n")
        };
        Self {
            code: if passed { EXIT_OK } else { EXIT_FAILED },
            stdout: format!("{stdout}\n"),
            stderr: String::new(),
        }
    }

    /// A check that failed before it could give its whole result: printed as a result,
    /// with the reason, the root key and the module hash once it was read.
    fn failure(json: bool, command: &'static str, checked: Checked<'_>, failure: &str) -> Self {
        let stdout = if json {
            let result = JsonFailure {
                command,
                passed: false,
                failure,
                checked,
            };
            serde_json::to_string_pretty(&result).unwrap_or_default()
        } else {
            let mut lines = vec![format!("FAILED: {failure}")];
            lines.extend(checked.lines());
            lines.push("result: FAILED".to_owned());
            lines.join("\n")
        };
        Self {
            code: EXIT_FAILED,
            stdout: format!("{stdout}\n"),
            stderr: String::new(),
        }
    }

    fn from_clap(error: &clap::Error) -> Self {
        let text = error.render().to_string();
        let code = if error.exit_code() == 0 {
            EXIT_OK
        } else {
            EXIT_ERROR
        };
        let (stdout, stderr) = if error.use_stderr() {
            (String::new(), text)
        } else {
            (text, String::new())
        };
        Self {
            code,
            stdout,
            stderr,
        }
    }
}

/// Runs the tool with `args` (the program name first) on the network they name.
pub async fn run<I, T>(args: I) -> Output
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => return Output::from_clap(&error),
    };
    let json = cli.json;
    let settings = match Settings::from_cli(cli, |name| std::env::var_os(name)) {
        Ok(settings) => settings,
        Err(error) => return Output::error(json, EXIT_ERROR, &error.to_string(), None),
    };
    match AgentSource::connect(&settings.network, settings.dex).await {
        Ok(source) => execute(&source, settings).await,
        Err(error) => Output::error(json, EXIT_ERROR, &error.to_string(), None),
    }
}

/// `run` on a new async runtime, for `main`.
pub fn run_blocking(args: impl IntoIterator<Item = OsString>) -> Output {
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run(args)),
        Err(error) => Output::error(false, EXIT_ERROR, &format!("cannot start: {error}"), None),
    }
}

/// Runs the task of `settings` on `source`: reads the DEX's module hash first, with one
/// certified read of the state tree, then runs the command.
pub async fn execute<S: Source>(source: &S, settings: Settings) -> Output {
    let json = settings.json;
    let command = settings.task.name();
    let root_key = source.root_key();
    let code = match pins::read_code(source, settings.expect_module_hash).await {
        Ok(code) => code,
        Err(error) => {
            let checked = Checked {
                root_key: &root_key,
                module_hash: None,
            };
            return stopped(json, command, checked, &CommandError::Source(error));
        }
    };
    let checked = Checked {
        root_key: &root_key,
        module_hash: Some(&code),
    };
    let pins = Pins {
        code: code.clone(),
        tip: settings.expect_tip,
    };
    match settings.task {
        Task::Verify(options) => match verify::verify(source, &options, &pins).await {
            Ok(outcome) => {
                Output::outcome(json, command, outcome.passed(), outcome.lines(), &outcome)
            }
            Err(error) => stopped(json, command, checked, &error),
        },
        Task::Solvency => match solvency::solvency(source, settings.max_events, &pins).await {
            Ok(outcome) => {
                Output::outcome(json, command, outcome.passed(), outcome.lines(), &outcome)
            }
            Err(error) => stopped(json, command, checked, &error),
        },
        Task::Ledgers { reviewed, ack } => {
            let run = LedgersRun {
                path: &reviewed,
                ack,
                max_events: settings.max_events,
                pins: &pins,
            };
            run_ledgers(source, json, checked, run).await
        }
    }
}

/// A command that stopped before its result: a failed check (exit 1) prints as a result,
/// a read or usage error (exit 2) as an error. Both name what `checked` holds.
fn stopped(
    json: bool,
    command: &'static str,
    checked: Checked<'_>,
    error: &CommandError,
) -> Output {
    match error.exit_code() {
        EXIT_FAILED => Output::failure(json, command, checked, &error.to_string()),
        code => Output::error(json, code, &error.to_string(), Some(checked)),
    }
}

/// What `ledgers` runs with.
struct LedgersRun<'a> {
    /// The file of reviewed ledger values.
    path: &'a Path,
    ack: Option<Ack>,
    max_events: u64,
    pins: &'a Pins,
}

async fn run_ledgers<S: Source>(
    source: &S,
    json: bool,
    checked: Checked<'_>,
    run: LedgersRun<'_>,
) -> Output {
    let reviewed_error =
        |error: &ReviewedError| Output::error(json, EXIT_ERROR, &error.to_string(), Some(checked));
    let mut reviewed = match reviewed::load(run.path) {
        Ok(reviewed) => reviewed,
        Err(error) => return reviewed_error(&error),
    };
    let outcome =
        match ledgers::ledgers(source, &mut reviewed, run.ack, run.max_events, run.pins).await {
            Ok(outcome) => outcome,
            Err(error) => return stopped(json, "ledgers", checked, &error),
        };
    if outcome.acked.is_some() {
        if let Err(error) = reviewed::save(run.path, &reviewed) {
            return reviewed_error(&error);
        }
    }
    Output::outcome(json, "ledgers", outcome.passed(), outcome.lines(), &outcome)
}
