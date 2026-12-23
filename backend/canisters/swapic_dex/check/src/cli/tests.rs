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
            max_events: DEFAULT_MAX_EVENTS,
            expect_module_hash: None,
            expect_controllers: None,
            expect_tip: None,
            task: Task::Verify(VerifyOptions::default()),
        }
    );
}

#[test]
fn the_event_cap_is_read_and_reaches_every_command() {
    let settings = settings(&["verify", "--dex", &dex(), "--max-events", "12"]).unwrap();
    assert_eq!(settings.max_events, 12);
    assert_eq!(
        settings.task,
        Task::Verify(VerifyOptions {
            max_events: 12,
            ..VerifyOptions::default()
        })
    );
    let settings = self::settings(&["solvency", "--dex", &dex(), "--max-events", "7"]).unwrap();
    assert_eq!(settings.max_events, 7);
    let not_a_number =
        Cli::try_parse_from(["swapic_dex_check", "solvency", "--max-events", "many"]);
    assert!(not_a_number.is_err());
}

#[test]
fn the_crate_description_uses_no_hyphen_as_a_separator() {
    let description = env!("CARGO_PKG_DESCRIPTION");
    assert!(description.starts_with("Swapic DEX check tool: checks a live DEX "));
    assert!(!description.contains(" - "));
}

#[test]
fn global_options_go_before_or_after_the_command() {
    let before = settings(&[
        "--dex",
        &dex(),
        "--url",
        "http://127.0.0.1:4943",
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
        "http://127.0.0.1:4943",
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
            url: "http://127.0.0.1:4943".to_owned(),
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
fn a_root_key_fetch_from_another_machine_is_refused() {
    let error = settings(&["verify", "--dex", &dex(), "--fetch-root-key"]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Network(NetworkError::NotLocal {
            host: "icp-api.io".to_owned()
        })
    );
    assert!(error
        .to_string()
        .starts_with("--fetch-root-key is refused for icp-api.io: "));
    for url in [
        "https://ic0.app",
        "http://192.168.1.10:4943",
        "http://localhost:4943",
    ] {
        let error =
            settings(&["verify", "--dex", &dex(), "--url", url, "--fetch-root-key"]).unwrap_err();
        assert!(matches!(
            error,
            UsageError::Network(NetworkError::NotLocal { .. })
        ));
    }
    let output = run_now(run([
        "swapic_dex_check",
        "verify",
        "--dex",
        &dex(),
        "--url",
        "http://192.168.1.10:4943",
        "--fetch-root-key",
    ]));
    assert_eq!(output.code, 2);
    assert!(output
        .stderr
        .starts_with("error: --fetch-root-key is refused for 192.168.1.10: "));
    let error = settings(&["verify", "--dex", &dex(), "--url", "nope"]).unwrap_err();
    assert!(matches!(
        error,
        UsageError::Network(NetworkError::BadUrl { .. })
    ));
}

#[test]
fn the_expected_module_hash_is_read_for_every_command() {
    let text = hash(0xAB).to_string();
    for command in ["verify", "solvency", "ledgers"] {
        let after = settings(&[command, "--dex", &dex(), "--expect-module-hash", &text]).unwrap();
        assert_eq!(after.expect_module_hash, Some(hash(0xAB)), "{command}");
        let before = settings(&["--expect-module-hash", &text, command, "--dex", &dex()]).unwrap();
        assert_eq!(before, after);
    }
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
fn the_expected_tip_is_read_for_every_command() {
    let pin = format!("57:{}", hash(0xAB));
    for command in ["verify", "solvency", "ledgers"] {
        let settings = settings(&[command, "--dex", &dex(), "--expect-tip", &pin]).unwrap();
        assert_eq!(
            settings.expect_tip,
            Some(TipPin {
                events: 57,
                tip: hash(0xAB)
            }),
            "{command}"
        );
    }
    let error = settings(&["verify", "--dex", &dex(), "--expect-tip", "57"]).unwrap_err();
    assert!(matches!(
        error,
        UsageError::Tip(TipPinError::NoColon { .. })
    ));
    assert_eq!(
        error.to_string(),
        "--expect-tip: \"57\" is not N:HASH, the events and the tip of an earlier run's \"event log\" line"
    );
    let error = settings(&["verify", "--dex", &dex(), "--expect-tip", "57:ab"]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "--expect-tip: a hash has 32 bytes, not 1"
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
fn ack_takes_a_ledger_a_hash_and_the_controllers() {
    let text = hash(0x77).to_string();
    let ledger_text = ledger(1).to_text();
    let pair = format!("{},{}", testkit::user(1), testkit::user(2));
    let ack = |controllers: &str| {
        self::settings(&[
            "ledgers",
            "--dex",
            &dex(),
            "--reviewed",
            "r.json",
            "--ack",
            &ledger_text,
            &text,
            "--controllers",
            controllers,
        ])
    };
    assert_eq!(
        ack(&pair).unwrap().task,
        Task::Ledgers {
            reviewed: PathBuf::from("r.json"),
            ack: Some(Ack {
                ledger: ledger(1),
                hash: hash(0x77),
                controllers: vec![testkit::user(1), testkit::user(2)],
            }),
        }
    );
    let Task::Ledgers {
        ack: Some(none), ..
    } = ack("none").unwrap().task
    else {
        panic!("no ack");
    };
    assert_eq!(none.controllers, Vec::new());
    assert_eq!(
        ack("nope").unwrap_err(),
        UsageError::Principal {
            flag: "--controllers",
            text: "nope".to_owned()
        }
    );

    let error = self::settings(&[
        "ledgers",
        "--dex",
        &dex(),
        "--ack",
        "nope",
        &text,
        "--controllers",
        "none",
    ])
    .unwrap_err();
    assert_eq!(
        error,
        UsageError::Principal {
            flag: "--ack",
            text: "nope".to_owned()
        }
    );
    let error = self::settings(&[
        "ledgers",
        "--dex",
        &dex(),
        "--ack",
        &ledger_text,
        "zz",
        "--controllers",
        "none",
    ])
    .unwrap_err();
    assert!(matches!(error, UsageError::Hash { flag: "--ack", .. }));
    let one_value = Cli::try_parse_from(["swapic_dex_check", "ledgers", "--ack", &ledger_text]);
    assert!(one_value.is_err());
    // A review pins the controllers: --ack needs --controllers, and the other way round.
    let no_controllers =
        Cli::try_parse_from(["swapic_dex_check", "ledgers", "--ack", &ledger_text, &text]);
    assert!(no_controllers.is_err());
    let no_ack = Cli::try_parse_from(["swapic_dex_check", "ledgers", "--controllers", "none"]);
    assert!(no_ack.is_err());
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
        .contains("Exit status:\n  0  every check passed and everything was checked;"));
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
        serde_json::json!({ "error": "--dex <CANISTER_ID> is required", "passed": false })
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
    let first_read = format!("error: the state tree read of {} failed: ", dex());
    assert!(output.stderr.starts_with(&first_read), "{}", output.stderr);
    assert!(output
        .stderr
        .ends_with("\nanswers are checked as certified by the IC (mainnet root key, built in)\n"));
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
            url: "http://127.0.0.1:4943".to_owned(),
            fetch_root_key: true,
        },
        dex: testkit::dex_id(),
        json,
        max_events: DEFAULT_MAX_EVENTS,
        expect_module_hash: None,
        expect_controllers: None,
        expect_tip: None,
        task,
    }
}

/// The three commands, ledgers with a reviewed file in `dir`.
fn every_task(dir: &TempDir) -> [Task; 3] {
    [
        Task::Verify(VerifyOptions::default()),
        Task::Solvency,
        Task::Ledgers {
            reviewed: dir.path.join("reviewed.json"),
            ack: None,
        },
    ]
}

/// The line of `--expect-module-hash` not given, for a DEX that runs `dex_hash()`.
fn unchecked_code_line() -> String {
    format!(
        "module hash: {}; the code was not checked against an expected hash (--expect-module-hash)",
        testkit::dex_hash()
    )
}

/// The line of `--expect-controllers` not given, for a DEX that has governance as its
/// controller.
fn unchecked_controllers_line() -> String {
    format!(
        "controllers: [{}]; not checked against expected controllers (--expect-controllers)",
        testkit::governance()
    )
}

#[test]
fn every_command_reads_the_code_before_and_after_the_log_and_names_it() {
    let dir = TempDir::new("cli_code");
    for task in every_task(&dir) {
        let name = task.name();
        let source = FakeSource::session();
        let output = run_now(execute(&source, task_settings(task, false)));
        assert_eq!(output.code, 0, "{name}: {}", output.stdout);
        let lines: Vec<&str> = output.stdout.lines().collect();
        assert_eq!(lines[1], unchecked_code_line(), "{name}");
        assert_eq!(lines[2], unchecked_controllers_line(), "{name}");
        assert!(lines[3].starts_with("history: not pinned to an earlier run; "));
        let reads = source.count("read_state");
        // Ledgers reads each ledger's state tree too; verify reads the code once more when
        // the live comparison ends.
        let expected = match name {
            "ledgers" => 4,
            "verify" => 3,
            _ => 2,
        };
        assert_eq!(reads, expected, "{name}");
        let calls = source.calls.borrow();
        assert_eq!(calls[0], "read_state", "{name}");
        let last_page = calls.iter().rposition(|call| *call == "get_event_bytes");
        let read_at: Vec<usize> = calls
            .iter()
            .enumerate()
            .filter(|(_, call)| **call == "read_state")
            .map(|(index, _)| index)
            .collect();
        let mut after_log = read_at[1];
        if name == "verify" {
            // The read that ends the comparison comes after every live query and before
            // the last page; the code is read again after that page.
            let compared = calls
                .iter()
                .rposition(|call| call.starts_with("get_") && *call != "get_event_bytes");
            assert!(Some(read_at[1]) > compared, "{name}: {calls:?}");
            assert!(Some(read_at[1]) < last_page, "{name}: {calls:?}");
            after_log = read_at[2];
        }
        // The read of the code after the log comes after the last page.
        assert!(Some(after_log) > last_page, "{name}: {calls:?}");
    }
}

#[test]
fn an_unexpected_module_hash_fails_every_command() {
    let dir = TempDir::new("cli_unexpected_code");
    for task in every_task(&dir) {
        let name = task.name();
        let mut settings = task_settings(task, false);
        settings.expect_module_hash = Some(hash(0x55));
        let output = run_now(execute(&FakeSource::session(), settings));
        assert_eq!(output.code, 1, "{name}: {}", output.stdout);
        let lines: Vec<&str> = output.stdout.lines().collect();
        assert_eq!(
            lines[1],
            format!(
                "module hash: expected {}, the certified state tree has {}: FAILED",
                hash(0x55),
                testkit::dex_hash()
            ),
            "{name}"
        );
        assert_eq!(lines.last(), Some(&"result: FAILED"), "{name}");
    }
    let mut settings = task_settings(Task::Solvency, true);
    settings.expect_module_hash = Some(testkit::dex_hash());
    let output = run_now(execute(&FakeSource::session(), settings));
    assert_eq!(output.code, 0);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(
        json["result"]["module_hash"]["expected"],
        testkit::dex_hash().to_string()
    );
}

#[test]
fn a_pinned_tip_reaches_every_command() {
    let dir = TempDir::new("cli_tip");
    for task in every_task(&dir) {
        let name = task.name();
        let source = FakeSource::session();
        let pin = TipPin {
            events: u64::try_from(source.dex.borrow().blocks.len()).unwrap(),
            tip: Hash256(source.dex.borrow().tip),
        };
        source.dex.borrow_mut().deposit(
            swapic_dex_core::types::TokenId(0),
            testkit::account(4, None),
            9,
        );
        let mut settings = task_settings(task.clone(), false);
        settings.expect_tip = Some(pin);
        let output = run_now(execute(&source, settings));
        assert_eq!(output.code, 0, "{name}: {}", output.stdout);
        assert_eq!(
            output.stdout.lines().nth(3),
            Some(
                format!(
                    "history: the first {} events chain to {}, as in the earlier run: the log only grew since",
                    pin.events, pin.tip
                )
                .as_str()
            ),
            "{name}"
        );

        // The same count with another tip: the history was rewritten.
        let mut settings = task_settings(task, true);
        settings.expect_tip = Some(TipPin {
            tip: hash(0x99),
            ..pin
        });
        let output = run_now(execute(&source, settings));
        assert_eq!(output.code, 1, "{name}");
        let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
        assert_eq!(json["passed"], false);
        assert_eq!(json["result"]["history"]["status"], "rewritten", "{name}");
    }
}

#[test]
fn a_module_hash_that_cannot_be_read_stops_the_run() {
    let source = FakeSource::session();
    source.failing.set(Some("read_state"));
    let output = run_now(execute(&source, task_settings(Task::Solvency, false)));
    assert_eq!(
        output,
        Output {
            code: 2,
            stdout: String::new(),
            stderr: format!(
                "error: the call read_state to {} failed: the fake network refused\nanswers are checked as certified by the IC (mainnet root key, built in)\n",
                testkit::dex_id()
            ),
        }
    );
    assert_eq!(*source.calls.borrow(), vec!["read_state"]);

    let source = FakeSource::session();
    source.untrusted.set(Some("read_state"));
    let output = run_now(execute(&source, task_settings(Task::Solvency, true)));
    assert_eq!(output.code, 1);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(json["passed"], false);
    assert!(json.get("module_hash").is_none());
    assert_eq!(
        json["root_key"],
        "certified by the IC (mainnet root key, built in)"
    );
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
    let verify = || task_settings(Task::Verify(VerifyOptions::default()), false);
    let source = FakeSource::session();
    source.grow.set(3);
    let output = run_now(execute(&source, verify()));
    assert_eq!(
        output,
        Output {
            code: 2,
            stdout: String::new(),
            stderr: format!(
                "error: the DEX wrote new events while the tool read it, 3 times in a row; run the command again\nanswers are checked as certified by the IC (mainnet root key, built in)\n{}\n",
                unchecked_code_line()
            ),
        }
    );

    // As JSON, an error after connecting names the root key and the module hash too.
    let source = FakeSource::session();
    source.grow.set(3);
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), true),
    ));
    assert_eq!(output.code, 2);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(
        json["root_key"],
        "certified by the IC (mainnet root key, built in)"
    );
    assert_eq!(
        json["module_hash"]["found"],
        testkit::dex_hash().to_string()
    );
    assert!(json["error"]
        .as_str()
        .unwrap()
        .starts_with("the DEX wrote new events"));
    assert_eq!(json["passed"], false);

    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(Vec::new());
    let output = run_now(execute(
        &source,
        task_settings(Task::Verify(VerifyOptions::default()), true),
    ));
    assert_eq!(output.code, 1);
    assert_eq!(output.stderr, "");
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(json["command"], "verify");
    assert_eq!(json["passed"], false);
    assert_eq!(
        json["root_key"],
        "certified by the IC (mainnet root key, built in)"
    );
    assert_eq!(
        json["module_hash"]["found"],
        testkit::dex_hash().to_string()
    );
    assert!(json["failure"]
        .as_str()
        .unwrap()
        .starts_with("the event log fails its check: the certificate certifies"));
}

#[test]
fn a_failed_check_without_a_result_prints_its_reason_and_the_root_key() {
    let source = FakeSource::session();
    *source.root_key.borrow_mut() = RootKey::Fetched {
        url: "http://127.0.0.1:8080".to_owned(),
    };
    source.untrusted.set(Some("icrc1_balance_of"));
    let output = run_now(execute(&source, task_settings(Task::Solvency, false)));
    assert_eq!(
        output,
        Output {
            code: 1,
            stdout: format!(
                "FAILED: the reply of icrc1_balance_of from {} fails its check: its certificate is more than 300s old: check this computer's clock\nanswers are checked as certified by the root key fetched from http://127.0.0.1:8080 (a local test network, not mainnet)\n{}\nresult: FAILED\n",
                ledger(1),
                unchecked_code_line()
            ),
            stderr: String::new(),
        }
    );
}

#[test]
fn fix_long_log_and_unreadable_sns_w_are_not_failures() {
    // A log longer than --max-events stops every command with exit 2: a limit of this run.
    let dir = TempDir::new("cli_long_log");
    for task in every_task(&dir) {
        let name = task.name();
        let source = FakeSource::session();
        let mut settings = task_settings(task, false);
        settings.max_events = 3;
        if let Task::Verify(options) = &mut settings.task {
            options.max_events = 3;
        }
        let output = run_now(execute(&source, settings));
        let events = source.dex.borrow().blocks.len();
        assert_eq!(
            output,
            Output {
                code: 2,
                stdout: String::new(),
                stderr: format!(
                    "error: the DEX states a log of {events} events, more than --max-events 3, so the tool stopped reading; run it again with a larger --max-events\nanswers are checked as certified by the IC (mainnet root key, built in)\n{}\n",
                    unchecked_code_line()
                ),
            },
            "{name}"
        );
    }
    let mut settings = task_settings(
        Task::Ledgers {
            reviewed: PathBuf::from("unused.json"),
            ack: None,
        },
        true,
    );
    settings.max_events = 3;
    let output = run_now(execute(&FakeSource::session(), settings));
    assert_eq!(output.code, 2);
    let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(json["passed"], false);
    assert!(json["error"]
        .as_str()
        .unwrap()
        .starts_with("the DEX states a log of "));

    // New code on a ledger while SNS-W does not answer: not checked, exit 2.
    let ledgers = || {
        task_settings(
            Task::Ledgers {
                reviewed: dir.path.join("none.json"),
                ack: None,
            },
            false,
        )
    };
    let source = FakeSource::session();
    let upgraded = crate::source::CanisterInfo {
        module_hash: Some(hash(0x77)),
        controllers: vec![testkit::user(0xC1)],
    };
    source
        .canisters
        .borrow_mut()
        .insert(ledger(1), Some(upgraded));
    *source.snses.borrow_mut() = Err(crate::source::SourceError::Call {
        canister: crate::agent::SNS_W,
        method: "list_deployed_snses".to_owned(),
        message: "no such canister".to_owned(),
    });
    let output = run_now(execute(&source, ledgers()));
    assert_eq!(output.code, 2, "{}", output.stdout);
    assert!(output.stdout.contains(&format!(
        "TOK1 ({}): NOT CHECKED: the code changed to {} and SNS-W did not answer",
        ledger(1),
        hash(0x77)
    )));
    assert!(output
        .stdout
        .ends_with("\nresult: NOT COMPLETE, 1 ledger not checked\n"));

    // A ledger that fails its check still fails the run next to one not checked.
    source.canisters.borrow_mut().insert(
        ledger(2),
        Some(crate::source::CanisterInfo {
            module_hash: Some(hash(2)),
            controllers: vec![testkit::user(0x99)],
        }),
    );
    let output = run_now(execute(&source, ledgers()));
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(output.stdout.ends_with(
        "\nresult: FAILED, 1 ledgers changed and not explained, 1 ledger not checked\n"
    ));
}

#[test]
fn ledgers_with_ack_saves_the_review() {
    let dir = TempDir::new("cli_ack");
    let path = dir.path.join("reviewed").join("ledgers.json");
    let source = FakeSource::session();
    source.canisters.borrow_mut().insert(
        ledger(2),
        Some(crate::source::CanisterInfo {
            module_hash: Some(hash(0x77)),
            controllers: vec![testkit::user(0x99)],
        }),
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
        controllers: vec![testkit::user(0x99)],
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
    assert!(output.stderr.ends_with(&format!(
        "\nanswers are checked as certified by the IC (mainnet root key, built in)\n{}\n",
        unchecked_code_line()
    )));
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
        controllers: vec![testkit::user(0xC1)],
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
        controllers: Vec::new(),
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
        format!(
            "error: {} is not an approved token's ledger\nanswers are checked as certified by the IC (mainnet root key, built in)\n{}\n",
            ledger(9),
            unchecked_code_line()
        )
    );
}

#[test]
fn a_failed_pin_stands_when_a_later_read_stops_the_run() {
    let dir = TempDir::new("cli_pin_then_error");
    for task in every_task(&dir) {
        let name = task.name();
        let source = FakeSource::session();
        source.failing.set(Some("get_event_bytes"));
        let mut settings = task_settings(task, true);
        settings.expect_module_hash = Some(hash(0x55));
        let output = run_now(execute(&source, settings));
        assert_eq!(output.code, 1, "{name}: {}", output.stdout);
        let json: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
        assert_eq!(json["passed"], false, "{name}");
        assert_eq!(
            json["failure"],
            format!(
                "module hash: expected {}, the certified state tree has {}: FAILED; then the command stopped: the call get_event_bytes to {} failed: the fake network refused",
                hash(0x55),
                testkit::dex_hash(),
                testkit::dex_id()
            ),
            "{name}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_failed_ledgers_run_stands_when_the_review_cannot_be_saved() {
    let dir = TempDir::new("cli_failed_unsaved_review");
    let path = dir.path.join("ledgers.json");
    std::os::unix::fs::symlink(dir.path.join("missing").join("ledgers.json"), &path).unwrap();
    let source = FakeSource::session();
    let ack = Ack {
        ledger: ledger(1),
        hash: hash(1),
        controllers: vec![testkit::user(0xC1)],
    };
    let mut settings = task_settings(
        Task::Ledgers {
            reviewed: path.clone(),
            ack: Some(ack),
        },
        false,
    );
    settings.expect_module_hash = Some(hash(0x55));
    let output = run_now(execute(&source, settings));
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stdout.starts_with(&format!(
            "FAILED: module hash: expected {}, the certified state tree has {}: FAILED; then: cannot write {}: ",
            hash(0x55),
            testkit::dex_hash(),
            path.display()
        )),
        "{}",
        output.stdout
    );
}

#[test]
fn the_expected_controllers_are_read_for_every_command_and_pinned() {
    let a = testkit::user(1);
    let b = testkit::governance();
    let list = format!("{a},{b}");
    for command in ["verify", "solvency", "ledgers"] {
        let after = settings(&[command, "--dex", &dex(), "--expect-controllers", &list]).unwrap();
        assert_eq!(after.expect_controllers, Some(vec![a, b]), "{command}");
        let before = settings(&["--expect-controllers", &list, command, "--dex", &dex()]).unwrap();
        assert_eq!(before, after);
    }
    let none = settings(&["verify", "--dex", &dex(), "--expect-controllers", "none"]).unwrap();
    assert_eq!(none.expect_controllers, Some(Vec::new()));
    let error = settings(&["verify", "--dex", &dex(), "--expect-controllers", "nope"]).unwrap_err();
    assert_eq!(
        error,
        UsageError::Principal {
            flag: "--expect-controllers",
            text: "nope".to_owned()
        }
    );

    // The DEX's controllers as pinned pass; any other set fails every command.
    let dir = TempDir::new("cli_controllers");
    for task in every_task(&dir) {
        let name = task.name();
        let mut settings = task_settings(task.clone(), false);
        settings.expect_controllers = Some(vec![testkit::governance()]);
        let output = run_now(execute(&FakeSource::session(), settings));
        assert_eq!(output.code, 0, "{name}: {}", output.stdout);
        assert!(output.stdout.contains(&format!(
            "\ncontrollers: [{}], as expected\n",
            testkit::governance()
        )));
        let mut settings = task_settings(task, false);
        settings.expect_controllers = Some(vec![a]);
        let output = run_now(execute(&FakeSource::session(), settings));
        assert_eq!(output.code, 1, "{name}: {}", output.stdout);
        assert!(output.stdout.contains(&format!(
            "\ncontrollers: expected [{a}], the certified state tree has [{}]: FAILED\n",
            testkit::governance()
        )));
    }
}

#[test]
fn review_a_failed_pin_stands_when_the_reviewed_file_cannot_be_read() {
    // The DEX runs other code than --expect-module-hash names, and the reviewed file is a
    // folder: the failed pin stands (exit 1) behind the read error, as it does when the
    // file cannot be written.
    let dir = TempDir::new("cli_failed_unread_review");
    let source = FakeSource::session();
    let mut settings = task_settings(
        Task::Ledgers {
            reviewed: dir.path.clone(),
            ack: None,
        },
        false,
    );
    settings.expect_module_hash = Some(hash(0x55));
    let output = run_now(execute(&source, settings));
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stdout.starts_with(&format!(
            "FAILED: module hash: expected {}, the certified state tree has {}: FAILED; then: cannot read {}: ",
            hash(0x55),
            testkit::dex_hash(),
            dir.path.display()
        )),
        "{}",
        output.stdout
    );
}
