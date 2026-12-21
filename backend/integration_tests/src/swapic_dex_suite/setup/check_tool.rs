//! The check tool on the DEX of a test, through PocketIC's HTTP gateway. The tool reads the
//! DEX the way it reads mainnet: with ic-agent, checking every answer against the root key it
//! fetches from this PocketIC.

use std::ffi::OsString;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use swapic_dex_api_canister::InitArgs;
use swapic_dex_check::cli::{run_blocking, Output};

use crate::swapic_dex_suite::setup::DexEnv;

impl DexEnv {
    /// Moves the clock to the real time, unless it is ahead already. The tool takes only
    /// certificates of the last few minutes, and the tests start in 2024.
    pub fn catch_up_clock(&self) {
        let pic = self.pic.borrow();
        let now = SystemTime::now();
        let now_nanos = now.duration_since(UNIX_EPOCH).unwrap().as_nanos();
        if u128::from(pic.get_time().as_nanos_since_unix_epoch()) < now_nanos {
            pic.set_time(now.into());
        }
    }

    /// Opens PocketIC's HTTP gateway and returns its URL, named by its loopback address as
    /// `--fetch-root-key` requires: PocketIC names it localhost. The clock catches up with the
    /// real time first, which PocketIC then follows.
    pub fn open_gateway(&self) -> String {
        self.catch_up_clock();
        let mut url = self.pic.borrow_mut().make_live(None);
        url.set_host(Some("127.0.0.1")).unwrap();
        url.to_string()
    }

    /// Closes the gateway: rounds run only when the test asks for them again.
    pub fn close_gateway(&self) {
        self.pic.borrow_mut().stop_live();
    }

    /// Runs the check tool with `args` on this DEX, through the gateway at `url`, the way its
    /// binary runs, and prints the command and what it printed.
    pub fn check_tool(&self, url: &str, args: &[&str]) -> Output {
        let dex = self.dex.to_text();
        let mut command: Vec<&str> = args.to_vec();
        command.extend(["--dex", &dex, "--url", url, "--fetch-root-key"]);
        let output = run_blocking(
            std::iter::once("swapic_dex_check")
                .chain(command.iter().copied())
                .map(OsString::from),
        );
        println!("$ swapic_dex_check {}", command.join(" "));
        print!("{}{}", output.stdout, output.stderr);
        println!("(exit code {})\n", output.code);
        output
    }
}

/// `args` as the candid text of a proposal's install argument.
pub fn init_text(args: &InitArgs) -> String {
    let principals = |list: &[candid::Principal]| {
        list.iter()
            .map(|principal| format!("principal \"{principal}\""))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let fee_tiers = args
        .fee_tiers
        .iter()
        .map(|tier| {
            format!(
                "record {{ fee = {} : nat32; tick_spacing = {} : int32 }}",
                tier.fee, tier.tick_spacing
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    assert!(
        args.limits.is_none(),
        "the tests install the default limits"
    );
    format!(
        "(variant {{ Init = record {{ test_mode = {}; version = record {{ major = {} : nat32; \
         minor = {} : nat32; patch = {} : nat32 }}; commit_hash = {:?}; sns_governance = \
         principal \"{}\"; guardians = vec {{ {} }}; fee_tiers = vec {{ {} }}; limits = null }} }})",
        args.test_mode,
        args.version.major,
        args.version.minor,
        args.version.patch,
        args.commit_hash,
        args.sns_governance,
        principals(&args.guardians),
        fee_tiers,
    )
}

/// `wasm` with one more, empty, custom section named `name`: the same code under another
/// module hash.
pub fn with_custom_section(mut wasm: Vec<u8>, name: &str) -> Vec<u8> {
    // A section is its id (0 for custom), its size and its content; the content of a custom
    // section is its name, length first. Sizes below 128 take one byte.
    let length = u8::try_from(name.len()).unwrap();
    assert!(length < 127, "the name is too long for one byte sizes");
    wasm.extend([0, length + 1, length]);
    wasm.extend(name.as_bytes());
    wasm
}

/// The module hash of `wasm` in hex.
pub fn module_hash(wasm: &[u8]) -> String {
    hex::encode(Sha256::digest(wasm))
}
