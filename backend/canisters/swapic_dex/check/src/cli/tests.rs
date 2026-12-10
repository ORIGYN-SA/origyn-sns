use std::ffi::OsString;
use std::net::TcpListener;

use candid::Nat;

use super::*;
use crate::agent::MAINNET_URL;
use crate::testkit::{self, hash, ledger, FakeSource, TempDir};

fn run_now<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn parse(args: &[&str]) -> Cli {
    let mut all = vec!["swapic_dex_check"];
    all.extend_from_slice(args);
    Cli::try_parse_from(all).unwrap()
}

fn home(name: &str) -> Option<OsString> {
    (name == "HOME").then(|| OsString::from("/home/a"))
}

fn no_vars(_: &str) -> Option<OsString> {
    None
}

fn settings(args: &[&str]) -> Result<Settings, UsageError> {
    Settings::from_cli(parse(args), home)
}

fn dex() -> String {
    testkit::dex_id().to_text()
}

#[test]
fn verify_reads_mainnet_by_default() {
    let settings = settings(&["verify", "--dex", &dex()]).unwrap();
    assert_eq!(
        settings,
        Settings {
            network: Network {
                url: MAINNET_URL.to_owned(),
                fetch_root_key: false,
            },
            dex: testkit::dex_id(),
            json: false,
            task: Task::Verify(VerifyOptions::default()),
        }
    );
}

#[test]
fn global_options_go_before_or_after_the_command() {
    let before = settings(&[
        "--dex",
        &dex(),
        "--url",
        "http://localhost:4943",
        "--fetch-root-key",
        "--json",
        "solvency",
    ])
    .unwrap();
    let after = settings(&[
        "solvency",
        "--dex",
        &dex(),
        "--url",
        "http://localhost:4943",
        "--fetch-root-key",
        "--json",
    ])
    .unwrap();
    assert_eq!(before, after);
    assert_eq!(before.task, Task::Solvency);
    assert!(before.json);
    assert_eq!(
        before.network,
        Network {
            url: "http://localhost:4943".to_owned(),
            fetch_root_key: true
        }
    );
}

#[test]
fn the_dex_is_required_and_must_be_a_principal() {
    let error = settings(&["solvency"]).unwrap_err();
    assert_eq!(error, UsageError::MissingDex);
    assert_eq!(error.to_string(), "--dex <CANISTER_ID> is required");

    let error = settings(&["solvency", "--dex", "nope"]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Principal {
            flag: "--dex",
            text: "nope".to_owned()
        }
    );
    assert_eq!(error.to_string(), "--dex: \"nope\" is not a principal");
}

#[test]
fn a_mainnet_root_key_fetch_is_refused() {
    let error = settings(&["verify", "--dex", &dex(), "--fetch-root-key"]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Network(NetworkError::MainnetRootKey {
            host: "icp-api.io".to_owned()
        })
    );
    assert!(error
        .to_string()
        .starts_with("--fetch-root-key is refused for icp-api.io: "));
    let error = settings(&[
        "verify",
        "--dex",
        &dex(),
        "--url",
        "https://ic0.app",
        "--fetch-root-key",
    ])
    .unwrap_err();
    assert!(matches!(
        error,
        UsageError::Network(NetworkError::MainnetRootKey { .. })
    ));
    let error = settings(&["verify", "--dex", &dex(), "--url", "nope"]).unwrap_err();
    assert!(matches!(
        error,
        UsageError::Network(NetworkError::BadUrl { .. })
    ));
}

#[test]
fn the_expected_module_hash_is_read() {
    let text = hash(0xAB).to_string();
    let settings = settings(&["verify", "--dex", &dex(), "--expect-module-hash", &text]).unwrap();
    assert_eq!(
        settings.task,
        Task::Verify(VerifyOptions {
            expect_init: None,
            expect_module_hash: Some(hash(0xAB)),
        })
    );
    let error =
        self::settings(&["verify", "--dex", &dex(), "--expect-module-hash", "ab"]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Hash {
            flag: "--expect-module-hash",
            error: HashError::Length { len: 1 }
        }
    );
    assert_eq!(
        error.to_string(),
        "--expect-module-hash: a hash has 32 bytes, not 1"
    );
}

#[test]
fn the_install_argument_is_read_from_its_file() {
    let dir = TempDir::new("cli_init");
    let path = dir.path.join("init.did");
    std::fs::write(&path, testkit::init_text(testkit::TEST_LIMITS)).unwrap();
    let file = path.to_str().unwrap();
    let settings = settings(&["verify", "--dex", &dex(), "--expect-init", file]).unwrap();
    let Task::Verify(options) = settings.task else {
        panic!("not verify");
    };
    assert_eq!(options.expect_init.unwrap().commit_hash, "abc123");

    std::fs::write(&path, "(variant {").unwrap();
    let error = self::settings(&["verify", "--dex", &dex(), "--expect-init", file]).unwrap_err();
    assert!(matches!(
        &error,
        UsageError::InitArg(InitArgError::Parse(_))
    ));
    assert!(error
        .to_string()
        .starts_with("--expect-init: the install argument is not candid text: "));

    let missing = dir.path.join("missing.did");
    let error = self::settings(&[
        "verify",
        "--dex",
        &dex(),
        "--expect-init",
        missing.to_str().unwrap(),
    ])
    .unwrap_err();
    assert!(matches!(&error, UsageError::ReadFile { path, .. } if *path == missing));
    assert!(error
        .to_string()
        .starts_with(&format!("cannot read {}: ", missing.display())));
}

#[test]
fn the_reviewed_file_defaults_to_the_config_directory() {
    let settings = settings(&["ledgers", "--dex", &dex()]).unwrap();
    assert_eq!(
        settings.task,
        Task::Ledgers {
            reviewed: reviewed::default_path(Os::CURRENT, home).unwrap(),
            ack: None,
        }
    );
    let error = Settings::from_cli(parse(&["ledgers", "--dex", &dex()]), no_vars).unwrap_err();
    assert_eq!(error, UsageError::NoConfigDir);
    assert_eq!(
        error.to_string(),
        "no config directory is known (HOME is not set): name the file with --reviewed <FILE>"
    );
    // A named file needs no config directory.
    let named = Settings::from_cli(
        parse(&["ledgers", "--dex", &dex(), "--reviewed", "here.json"]),
        no_vars,
    )
    .unwrap();
    assert_eq!(
        named.task,
        Task::Ledgers {
            reviewed: PathBuf::from("here.json"),
            ack: None,
        }
    );
}

#[test]
fn ack_takes_a_ledger_and_a_hash() {
    let text = hash(0x77).to_string();
    let ledger_text = ledger(1).to_text();
    let settings = settings(&[
        "ledgers",
        "--dex",
        &dex(),
        "--reviewed",
        "r.json",
        "--ack",
        &ledger_text,
        &text,
    ])
    .unwrap();
    assert_eq!(
        settings.task,
        Task::Ledgers {
            reviewed: PathBuf::from("r.json"),
            ack: Some(Ack {
                ledger: ledger(1),
                hash: hash(0x77)
            }),
        }
    );
    let error = self::settings(&["ledgers", "--dex", &dex(), "--ack", "nope", &text]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Principal {
            flag: "--ack",
            text: "nope".to_owned()
        }
    );
    let error =
        self::settings(&["ledgers", "--dex", &dex(), "--ack", &ledger_text, "zz"]).unwrap_err();
    assert!(matches!(error, UsageError::Hash { flag: "--ack", .. }));
    let one_value = Cli::try_parse_from(["swapic_dex_check", "ledgers", "--ack", &ledger_text]);
    assert!(one_value.is_err());
}

#[test]
fn help_and_version_print_to_stdout_and_pass() {
    let output = run_now(run(["swapic_dex_check", "--help"]));
    assert_eq!(output.code, 0);
    assert!(output
        .stdout
        .contains("Usage: swapic_dex_check [OPTIONS] <COMMAND>"));
    assert!(output
        .stdout
        .contains("Exit status: 0 when every check passes"));
    assert_eq!(output.stderr, "");

    let output = run_now(run(["swapic_dex_check", "--version"]));
    assert_eq!(output.code, 0);
    assert_eq!(
        output.stdout,
        format!("swapic_dex_check {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_usage_error_prints_to_stderr_with_exit_code_2() {
    let output = run_now(run(["swapic_dex_check"]));
    assert_eq!(output.code, 2);
    assert_eq!(output.stdout, "");
    assert!(output
        .stderr
        .contains("Usage: swapic_dex_check [OPTIONS] <COMMAND>"));

    let output = run_now(run(["swapic_dex_check", "verify"]));
    assert_eq!(
        output,
        Output {
            code: 2,
            stdout: String::new(),
            stderr: "error: --dex <CANISTER_ID> is required\n".to_owned(),
        }
    );

    let output = run_now(run(["swapic_dex_check", "verify", "--json"]));
    assert_eq!(output.code, 2);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "error": "--dex <CANISTER_ID> is required" })
    );
}

/// A local port where nothing listens: no request leaves this machine.
fn closed_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

#[test]
fn a_network_that_does_not_answer_is_an_error_with_exit_code_2() {
    let output = run_now(run([
        "swapic_dex_check",
        "verify",
        "--dex",
        &dex(),
        "--url",
        &closed_port(),
        "--fetch-root-key",
    ]));
    assert_eq!(output.code, 2);
    assert!(
        output
            .stderr
            .starts_with("error: cannot reach the network: "),
        "{}",
        output.stderr
    );

    // Without a root key to fetch, the first read is what fails.
    let output = run_now(run([
        "swapic_dex_check",
        "solvency",
        "--dex",
        &dex(),
        "--url",
        &closed_port(),
    ]));
    assert_eq!(output.code, 2);
    let first_read = format!("error: the call get_event_bytes to {} failed: ", dex());
    assert!(output.stderr.starts_with(&first_read), "{}", output.stderr);
}

#[test]
fn run_blocking_runs_on_its_own_runtime() {
    let output = run_blocking([OsString::from("swapic_dex_check"), OsString::from("-h")]);
    assert_eq!(output.code, 0);
    assert!(output.stdout.starts_with(ABOUT));
}

fn task_settings(task: Task, json: bool) -> Settings {
    Settings {
        network: Network {
            url: "http://localhost:4943".to_owned(),
            fetch_root_key: true,
        },
        dex: testkit::dex_id(),
        json,
        task,
    }
}

#[test]
fn verify_prints_its_lines_and_passes() {
    let source = FakeSource::session();
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), false),
    ));
    assert_eq!(output.code, 0);
    assert_eq!(output.stderr, "");
    assert!(output.stdout.ends_with("\nresult: ok\n"));
    assert!(output.stdout.starts_with("event log: "));
}

#[test]
fn verify_prints_json_when_asked() {
    let source = FakeSource::session();
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), true),
    ));
    assert_eq!(output.code, 0);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(json["command"], "verify");
    assert_eq!(json["passed"], true);
    assert_eq!(json["result"]["compared"]["pools"], 1);
}

#[test]
fn a_failed_check_exits_with_1() {
    let source = FakeSource::session();
    source.edits.borrow_mut().config = Some(Box::new(|view| view.event_count = 0));
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), false),
    ));
    assert_eq!(output.code, 1);
    assert!(output.stdout.ends_with("\nresult: FAILED\n"));

    let source = FakeSource::session();
    source
        .ledger_balances
        .borrow_mut()
        .insert(ledger(1), Nat::from(0_u8));
    let output = run_now(execute(&source, task_settings(Task::Solvency, true)));
    assert_eq!(output.code, 1);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(json["command"], "solvency");
    assert_eq!(json["passed"], false);
}

#[test]
fn a_command_error_prints_its_reason() {
    let source = FakeSource::session();
    source.grow.set(3);
    let output = run_now(execute(&source, task_settings(Task::Solvency, false)));
    assert_eq!(
        output,
        Output {
            code: 2,
            stdout: String::new(),
            stderr: "error: the DEX wrote new events while the tool read it, 3 times in a row; run the command again\n".to_owned(),
        }
    );

    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(Vec::new());
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), true),
    ));
    assert_eq!(output.code, 1);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert!(json["error"]
        .as_str()
        .unwrap()
        .starts_with("the event log fails its check: the certificate certifies"));
}

#[test]
fn ledgers_with_ack_saves_the_review() {
    let dir = TempDir::new("cli_ack");
    let path = dir.path.join("reviewed").join("ledgers.json");
    let source = FakeSource::session();
    source.canisters.borrow_mut().insert(
        ledger(2),
        crate::source::CanisterInfo {
            module_hash: Some(hash(0x77)),
            controllers: vec![testkit::user(0x99)],
        },
    );
    let before = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: path.clone(),
                ack: None,
            },
            false,
        ),
    ));
    assert_eq!(before.code, 1);
    assert!(before.stdout.contains("changed and NOT explained"));
    assert!(!path.exists(), "a run without --ack writes nothing");

    let ack = Ack {
        ledger: ledger(2),
        hash: hash(0x77),
    };
    let acked = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: path.clone(),
                ack: Some(ack),
            },
            false,
        ),
    ));
    assert_eq!(acked.code, 0, "{}", acked.stdout);
    assert!(acked.stdout.contains("recorded as reviewed: "));
    assert_eq!(
        reviewed::load(&path).unwrap().ledgers.get(&ledger(2)),
        Some(&crate::ledgers::LedgerValues::new(
            Some(hash(0x77)),
            vec![testkit::user(0x99)]
        ))
    );

    let after = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: path.clone(),
                ack: None,
            },
            false,
        ),
    ));
    assert_eq!(after.code, 0);
    assert!(after.stdout.contains("changed and reviewed"));
}

#[test]
fn ledgers_stops_on_a_reviewed_file_it_cannot_read() {
    let dir = TempDir::new("cli_bad_reviewed");
    let source = FakeSource::session();
    let output = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: dir.path.clone(),
                ack: None,
            },
            false,
        ),
    ));
    assert_eq!(output.code, 2);
    assert!(output
        .stderr
        .starts_with(&format!("error: cannot read {}: ", dir.path.display())));
}

#[cfg(unix)]
#[test]
fn ledgers_stops_when_the_review_cannot_be_saved() {
    // The file is a link to a folder that does not exist: it reads as no file, and no
    // file can be written through it.
    let dir = TempDir::new("cli_unsaved_review");
    let path = dir.path.join("ledgers.json");
    std::os::unix::fs::symlink(dir.path.join("missing").join("ledgers.json"), &path).unwrap();
    let source = FakeSource::session();
    let ack = Ack {
        ledger: ledger(1),
        hash: hash(1),
    };
    let output = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: path.clone(),
                ack: Some(ack),
            },
            true,
        ),
    ));
    assert_eq!(output.code, 2);
    assert!(
        output
            .stderr
            .starts_with(&format!("error: cannot write {}: ", path.display())),
        "{}",
        output.stderr
    );
}

#[test]
fn ledgers_stops_on_a_refused_ack() {
    let dir = TempDir::new("cli_refused_ack");
    let source = FakeSource::session();
    let ack = Ack {
        ledger: ledger(9),
        hash: hash(9),
    };
    let output = run_now(execute(
        &source,
        task_settings(
            Task::Ledgers {
                reviewed: dir.path.join("ledgers.json"),
                ack: Some(ack),
            },
            false,
        ),
    ));
    assert_eq!(output.code, 2);
    assert_eq!(
        output.stderr,
        format!("error: {} is not an approved token's ledger\n", ledger(9))
    );
}
