//! The built binary: what a person sees, the exit codes, and the proxies it uses.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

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

/// A local proxy that counts the connections it gets and answers each 502 Bad Gateway.
fn counting_proxy() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&seen);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    (url, seen)
}

/// The binary with `args`, every proxy variable naming `proxy`, and none that exempts a host.
fn run_with_proxy(args: &[&str], proxy: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_swapic_dex_check"));
    command.args(args);
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env(name, proxy);
    }
    for name in ["NO_PROXY", "no_proxy", "REQUEST_METHOD"] {
        command.env_remove(name);
    }
    command.output().unwrap()
}

#[test]
fn a_local_network_is_read_with_no_proxy() {
    let (proxy, seen) = counting_proxy();
    // A local port where nothing listens.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let network = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let dex = "qaa6y-5yaaa-aaaaa-aaafa-cai";

    let output = run_with_proxy(
        &[
            "solvency",
            "--dex",
            dex,
            "--url",
            &network,
            "--fetch-root-key",
        ],
        &proxy,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).starts_with("error: cannot reach the network: "),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(
        seen.load(Ordering::SeqCst),
        0,
        "the root key went through the proxy"
    );

    // Without --fetch-root-key every answer is checked against mainnet's built in key, and
    // the proxy the environment names is used as usual: the same local network is then
    // asked through it, which is what --fetch-root-key turns off.
    let output = run_with_proxy(&["solvency", "--dex", dex, "--url", &network], &proxy);
    assert_eq!(output.status.code(), Some(2));
    assert!(seen.load(Ordering::SeqCst) > 0);
}
