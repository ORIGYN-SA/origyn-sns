//! The check tool's fix round on a live DEX, through PocketIC's HTTP gateway and the tool's
//! real ic-agent source: runs back to back pass, though a node answers a page it served
//! before from its query cache with an older certificate; verify names the DEX's
//! controllers and pins them with `--expect-controllers`; and a ledger whose new code SNS-W
//! cannot explain, because SNS-W does not answer (this network has none), is not checked
//! rather than failed, until a person reviews it.

use candid::encode_one;

use crate::swapic_dex_suite::setup::check_tool::{module_hash, with_custom_section};
use crate::swapic_dex_suite::setup::custody::{alice, user, with_custody};
use crate::swapic_dex_suite::setup::fake_ledger;
use crate::swapic_dex_suite::setup::wasm_hash;

/// The tool's line for the ledger `ledger`, from its output.
fn line_of(stdout: &str, ledger: candid::Principal) -> String {
    let name = format!("({ledger}):");
    stdout
        .lines()
        .find(|line| line.contains(&name))
        .unwrap_or_else(|| panic!("no line for {ledger} in:\n{stdout}"))
        .to_string()
}

#[test]
fn fix_check_tool_runs_back_to_back_pins_controllers_and_leaves_unanswered_code_unchecked() {
    with_custody(|c| {
        c.deposit_ok(c.icrc, alice(), 100_000);
        let hash = hex::encode(wasm_hash());
        let controllers = c.pic().get_controllers(c.dex.dex);
        let expected = controllers
            .iter()
            .map(|principal| principal.to_text())
            .collect::<Vec<_>>()
            .join(",");
        let listed = format!(
            "[{}]",
            controllers
                .iter()
                .map(|principal| principal.to_text())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let other = user(9).to_text();

        // Every run reads the code first, then pages certified no earlier. The same requests
        // back to back meet the node's query cache, so a page is asked again differently.
        let url = c.dex.open_gateway();
        let runs = [
            c.dex.check_tool(
                &url,
                &[
                    "verify",
                    "--expect-module-hash",
                    &hash,
                    "--expect-controllers",
                    &expected,
                ],
            ),
            c.dex
                .check_tool(&url, &["verify", "--expect-controllers", &expected]),
            c.dex
                .check_tool(&url, &["solvency", "--expect-controllers", &expected]),
        ];
        let wrong = c
            .dex
            .check_tool(&url, &["verify", "--expect-controllers", &other]);
        c.dex.close_gateway();
        for run in &runs {
            assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
            assert!(
                run.stdout
                    .contains(&format!("\ncontrollers: {listed}, as expected\n")),
                "{}",
                run.stdout
            );
            assert!(run.stdout.ends_with("result: ok\n"), "{}", run.stdout);
        }
        assert!(runs[0]
            .stdout
            .contains(&format!("\nmodule hash: {hash}, as expected\n")));
        assert_eq!(wrong.code, 1, "{}{}", wrong.stdout, wrong.stderr);
        assert!(
            wrong.stdout.contains(&format!(
                "\ncontrollers: expected [{other}], the certified state tree has {listed}: FAILED\n"
            )),
            "{}",
            wrong.stdout
        );
        assert!(
            wrong.stdout.ends_with("result: FAILED\n"),
            "{}",
            wrong.stdout
        );

        // A fake ledger runs new code, and SNS-W does not answer: the change is not checked,
        // the run is not complete (exit 2), and no ledger fails.
        let dir = tempfile::tempdir().unwrap();
        let reviewed = dir.path().join("reviewed.json");
        let reviewed = reviewed.to_str().unwrap();
        let new_code = with_custom_section(fake_ledger::wasm(), "swapic_dex_check_test");
        let new_hash = module_hash(&new_code);
        c.pic()
            .upgrade_canister(
                c.fake.ledger,
                new_code,
                encode_one(()).unwrap(),
                Some(c.minter),
            )
            .unwrap();
        let ledger = c.fake.ledger.to_text();
        let minter = c.minter.to_text();
        let url = c.dex.open_gateway();
        let before = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        let json = c
            .dex
            .check_tool(&url, &["ledgers", "--reviewed", reviewed, "--json"]);
        let acked = c.dex.check_tool(
            &url,
            &[
                "ledgers",
                "--reviewed",
                reviewed,
                "--ack",
                &ledger,
                &new_hash,
                "--controllers",
                &minter,
            ],
        );
        c.dex.close_gateway();

        assert_eq!(before.code, 2, "{}{}", before.stdout, before.stderr);
        let line = line_of(&before.stdout, c.fake.ledger);
        assert!(
            line.contains(&format!(
                ": NOT CHECKED: the code changed to {new_hash} and SNS-W did not answer ("
            )),
            "{line}"
        );
        assert!(
            line.contains("), so the change is not checked; run ledgers again later"),
            "{line}"
        );
        assert!(line_of(&before.stdout, c.icrc.ledger).ends_with(": unchanged"));
        assert!(line_of(&before.stdout, c.fake_other.ledger).ends_with(": unchanged"));
        assert!(
            before
                .stdout
                .ends_with("result: NOT COMPLETE, 1 ledger not checked\n"),
            "{}",
            before.stdout
        );
        assert_eq!(json.code, 2, "{}{}", json.stdout, json.stderr);
        let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(value["passed"], false);

        // A person reviews the new code: the ledger is reviewed and the run passes.
        assert_eq!(acked.code, 0, "{}{}", acked.stdout, acked.stderr);
        assert!(line_of(&acked.stdout, c.fake.ledger).contains(": changed and reviewed: "));
        assert!(acked.stdout.ends_with("result: ok\n"), "{}", acked.stdout);

        // The code goes back for the closing checks, which read every ledger.
        c.pic()
            .upgrade_canister(
                c.fake.ledger,
                fake_ledger::wasm(),
                encode_one(()).unwrap(),
                Some(c.minter),
            )
            .unwrap();
    });
}
