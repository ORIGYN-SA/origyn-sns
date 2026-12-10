//! `swapic_dex_check`: checks a live Swapic DEX against its certified event log, its ledgers
//! and its approved ledger code. See `swapic_dex_check --help`.

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let output = swapic_dex_check::cli::run_blocking(std::env::args_os());
    // A closed stdout or stderr leaves nothing else to tell; the exit code still says it.
    let _ = std::io::stdout().write_all(output.stdout.as_bytes());
    let _ = std::io::stderr().write_all(output.stderr.as_bytes());
    ExitCode::from(output.code)
}
