//! The built binary: what a person sees, and the exit codes.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_swapic_dex_check"))
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn help_reads_plainly_and_exits_0() {
    let output = run(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let help = text(&output.stdout);
    assert!(help.starts_with("Checks a live Swapic DEX against its own certified event log."));
    for command in ["verify", "solvency", "ledgers"] {
        assert!(help.contains(&format!("\n  {command} ")), "{command}");
    }
    assert!(text(&output.stderr).is_empty());
}

#[test]
fn a_missing_dex_exits_2() {
    let output = run(&["verify"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr),
        "error: --dex <CANISTER_ID> is required\n"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn a_mainnet_root_key_fetch_exits_2_before_any_call() {
    let output = run(&[
        "solvency",
        "--dex",
        "qaa6y-5yaaa-aaaaa-aaafa-cai",
        "--fetch-root-key",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).starts_with("error: --fetch-root-key is refused for icp-api.io: "));
}

#[test]
fn an_unknown_command_exits_2() {
    let output = run(&["withdraw"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("unrecognized subcommand 'withdraw'"));
}
