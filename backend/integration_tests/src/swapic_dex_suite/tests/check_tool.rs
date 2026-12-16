//! The check tool on a live DEX, through PocketIC's HTTP gateway and the tool's real ic-agent
//! source, run the way its binary runs: verify, solvency and ledgers pass after a session of
//! custody, pools, a position's whole life and swaps of every length, and an upgrade, and
//! pass again pinned to that run's tip once the log grew; solvency holds on both bounds of an
//! open withdrawal and is exact once it settles; and ledgers flags a ledger whose code or
//! controllers changed until a person reviews exactly that pair, and a ledger with no code.

use bity_ic_types::BuildVersion;
use candid::{encode_one, Nat};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::{PauseSwitch, PauseTarget, SafetyAction};

use crate::swapic_dex_suite::setup::check_tool::{init_text, module_hash, with_custom_section};
use crate::swapic_dex_suite::setup::custody::{
    alice, bob, sub, user, with_custody, CustodyEnv, Token, FAKE_FEE,
};
use crate::swapic_dex_suite::setup::fake_ledger::{self, Method};
use crate::swapic_dex_suite::setup::governance::{assert_executed, set_token_paused};
use crate::swapic_dex_suite::setup::trading::{
    add_args, amounts, collect_args, exact_input, exact_output, from_dex, from_wallet, open_args,
    raw, remove_args, swap_args, to_dex, to_wallet, FEE_LOW, FEE_MEDIUM,
};
use crate::swapic_dex_suite::setup::{guardian, init_args, upgrade_args, wasm_hash};

/// What every line of a run on PocketIC says about its certificates.
const LOCAL_ROOT_KEY: &str = "certified by the root key fetched from http://";

/// The `N:HASH` of a run's first line, "event log: N events, tip HASH, ...", as
/// `--expect-tip` takes it.
fn tip_of(stdout: &str) -> String {
    let first = stdout.lines().next().unwrap();
    let rest = first.strip_prefix("event log: ").unwrap();
    let (events, rest) = rest.split_once(" events, tip ").unwrap();
    let (tip, _) = rest.split_once(", ").unwrap();
    format!("{events}:{tip}")
}

/// The tool's line for the ledger `ledger`, from its output.
fn line_of(stdout: &str, ledger: candid::Principal) -> String {
    let name = format!("({ledger}):");
    stdout
        .lines()
        .find(|line| line.contains(&name))
        .unwrap_or_else(|| panic!("no line for {ledger} in:\n{stdout}"))
        .to_string()
}

/// A pool created, and a position in it opened from a DEX balance, added to from a wallet,
/// paid fees by swaps through the pool, its fees collected to the wallet and half its
/// liquidity removed to the DEX balance. It is the pool's only liquidity, so it earns every
/// fee.
fn a_position_through_its_life(c: &CustodyEnv) {
    let pool = c.create_pool(c.icrc, c.fake, FEE_LOW);
    let owner = sub(user(3), 1);
    for token in [pool.token0, pool.token1] {
        c.deposit_ok(token, owner, 100_000_000);
    }
    let desired = amounts(100_000_000, 100_000_000);
    let args = open_args(&pool, (-600, 1_200), desired, from_dex(owner));
    let opened = c.open_position(owner.owner, &args);
    let id = opened.expect("the open failed").position_id;
    for token in [pool.token0, pool.token1] {
        c.ready_to_deposit(token, owner, 50_000_000);
    }
    let args = add_args(id, amounts(50_000_000, 50_000_000), from_wallet(owner));
    let added = c.add_liquidity(owner.owner, &args).expect("the add failed");
    c.move_price(&pool, pool.token0, 30_000_000);
    c.move_price(&pool, pool.token1, 30_000_000);
    let collected = c.collect_fees(owner.owner, &collect_args(id, to_wallet(owner)));
    let collected = collected.expect("the collection failed");
    assert!(raw(&collected.fees0) > 0 && raw(&collected.fees1) > 0);
    let half = raw(&added.liquidity) / 2;
    let removed = c.remove_liquidity(owner.owner, &remove_args(id, Some(half), to_dex(owner)));
    assert!(!removed.expect("the removal failed").closed);
}

/// Swaps of one to four hops along `tokens`, exact input and exact output, paid from alice's
/// wallet to her wallet and from her DEX balance to her DEX balance.
fn swaps_of_every_length(c: &CustodyEnv, tokens: &[Token; 5]) {
    let (payer, first) = (alice(), tokens[0]);
    c.deposit_ok(first, payer, 100_000_000);
    for hops in 1..=4 {
        let with_fee = |token: &Token| (*token, FEE_MEDIUM);
        let outputs: Vec<(Token, u32)> = tokens[1..=hops].iter().map(with_fee).collect();
        let inputs: Vec<(Token, u32)> = tokens[..hops].iter().map(with_fee).collect();
        for wallet in [false, true] {
            let (from, to) = match wallet {
                true => (from_wallet(payer), to_wallet(payer)),
                false => (from_dex(payer), to_dex(payer)),
            };
            let routes = [
                (exact_input(first, &outputs, 1_000_000, 1), 1_000_000),
                (
                    exact_output(tokens[hops], &inputs, 400_000, 2_000_000),
                    2_000_000,
                ),
            ];
            for (route, paid) in routes {
                if wallet {
                    c.ready_to_deposit(first, payer, paid);
                }
                let ok = c.swap(payer.owner, &swap_args(route, from.clone(), to.clone()));
                assert_eq!(ok.expect("the swap failed").hops.len(), hops);
            }
        }
    }
}

#[test]
fn verify_solvency_and_ledgers_pass_after_a_session() {
    with_custody(|c| {
        c.deposit_ok(c.icrc, alice(), 1_000_000);
        c.deposit_ok(c.fake, bob(), 500_000);
        c.deposit_ok(c.fake_other, sub(user(1), 7), 70_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), c.icrc, 100_000, Some(bob())));
        CustodyEnv::completed_block(&c.withdraw(bob(), c.fake, 20_000, None));
        let targets = vec![
            PauseTarget::Switch(PauseSwitch::Swaps),
            PauseTarget::Token(c.fake.ledger),
        ];
        assert!(c.dex.guardian_pause(guardian(1), targets).is_ok());
        assert_executed(&c.dex.propose_safety(vec![
            SafetyAction::SetPaused {
                swaps: Some(false),
                add_liquidity: None,
                remove_liquidity: None,
                deposits: None,
                withdrawals: None,
            },
            set_token_paused(c.fake.ledger, false),
        ]));
        // Five tokens in a row of pools, each with a provider's position over the whole
        // range.
        let tokens = [
            c.icrc,
            c.fake,
            c.fake_other,
            c.add_fake(FAKE_FEE),
            c.add_fake(FAKE_FEE),
        ];
        for pair in tokens.windows(2) {
            c.liquid_pool(pair[0], pair[1], FEE_MEDIUM);
        }
        a_position_through_its_life(c);
        swaps_of_every_length(c, &tokens);
        // An upgrade changes the version in the config: the install argument still matches
        // the install event.
        let version = BuildVersion::new(0, 2, 0);
        c.dex.propose_upgrade(&upgrade_args(version));
        assert_eq!(c.dex.config().version, version);

        let dir = tempfile::tempdir().unwrap();
        let init = dir.path().join("init.did");
        std::fs::write(&init, init_text(&init_args(&c.dex))).unwrap();
        let init = init.to_str().unwrap();
        let reviewed = dir.path().join("reviewed.json");
        let reviewed = reviewed.to_str().unwrap();
        let hash = hex::encode(wasm_hash());

        let url = c.dex.open_gateway();
        let verify = c.dex.check_tool(
            &url,
            &[
                "verify",
                "--expect-init",
                init,
                "--expect-module-hash",
                &hash,
            ],
        );
        let solvency = c.dex.check_tool(&url, &["solvency"]);
        let ledgers = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        let json = c.dex.check_tool(&url, &["verify", "--json"]);
        c.dex.close_gateway();

        assert_eq!(verify.code, 0, "{}{}", verify.stdout, verify.stderr);
        let first = verify.stdout.lines().next().unwrap();
        assert!(first.contains(LOCAL_ROOT_KEY), "{first}");
        assert!(
            first.ends_with("(a local test network, not mainnet) and chained from the first event")
        );
        assert!(verify.stdout.contains(", 0 divergences\n"));
        assert!(verify.stdout.contains("invariants: none broken\n"));
        assert!(verify.stdout.contains(
            "compared with the live queries, each answered by one node and not certified: the config, 5 tokens, 5 pools, 10 ticks, 5 positions, the balances of "
        ));
        assert!(verify.stdout.contains(": 0 differences\n"));
        assert!(verify
            .stdout
            .contains(&format!("module hash: {hash}, as expected\n")));
        assert!(verify
            .stdout
            .contains("init argument: the config of the install event (event 0) matches it\n"));
        assert!(verify.stdout.ends_with("result: ok\n"));

        assert_eq!(solvency.code, 0, "{}{}", solvency.stdout, solvency.stderr);
        for token in tokens {
            let line = line_of(&solvency.stdout, token.ledger);
            assert!(line.ends_with(": exact"), "{line}");
        }

        assert_eq!(ledgers.code, 0, "{}{}", ledgers.stdout, ledgers.stderr);
        for token in tokens {
            let line = line_of(&ledgers.stdout, token.ledger);
            assert!(line.ends_with(": unchanged"), "{line}");
        }

        assert_eq!(json.code, 0);
        let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(value["passed"], true);
        assert_eq!(value["result"]["differences"], serde_json::json!([]));
        let compared = &value["result"]["compared"];
        let counts = ["tokens", "pools", "ticks", "positions"].map(|name| compared[name].clone());
        assert_eq!(counts, [5, 5, 10, 5].map(serde_json::Value::from));
        assert!(value["result"]["root_key"]
            .as_str()
            .unwrap()
            .starts_with(LOCAL_ROOT_KEY));
        assert_eq!(value["result"]["module_hash"]["found"], hash.as_str());
        assert_eq!(value["result"]["history"]["status"], "not_pinned");

        // Without --expect-module-hash or --expect-tip, each run says what it did not check,
        // and how a later run pins this one.
        let pin = tip_of(&verify.stdout);
        let unchecked = format!(
            "module hash: {hash}; the code was not checked against an expected hash (--expect-module-hash)\n"
        );
        let not_pinned = format!(
            "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {pin}\n"
        );
        for run in [&solvency, &ledgers] {
            assert!(run.stdout.contains(&unchecked), "{}", run.stdout);
            assert!(run.stdout.contains(&not_pinned), "{}", run.stdout);
        }

        // The log grows; the runs pinned to the tip of the first one pass, and name the pin.
        c.deposit_ok(c.icrc, alice(), 1_000);
        c.deposit_ok(c.fake, bob(), 2_000);
        let (events, tip) = pin.split_once(':').unwrap();
        let other_tip = format!("{events}:{}", "ab".repeat(32));
        assert_ne!(other_tip, pin);
        let url = c.dex.open_gateway();
        let pinned = [
            c.dex.check_tool(
                &url,
                &[
                    "verify",
                    "--expect-tip",
                    &pin,
                    "--expect-module-hash",
                    &hash,
                ],
            ),
            c.dex.check_tool(&url, &["solvency", "--expect-tip", &pin]),
            c.dex.check_tool(
                &url,
                &["ledgers", "--reviewed", reviewed, "--expect-tip", &pin],
            ),
        ];
        let rewritten = c
            .dex
            .check_tool(&url, &["solvency", "--expect-tip", &other_tip]);
        c.dex.close_gateway();
        let grew = format!(
            "history: the first {events} events chain to {tip}, as in the earlier run: the log only grew since\n"
        );
        for run in &pinned {
            assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
            assert!(run.stdout.contains(&grew), "{}", run.stdout);
            assert_ne!(tip_of(&run.stdout), pin);
        }
        assert!(pinned[0]
            .stdout
            .contains(&format!("module hash: {hash}, as expected\n")));
        assert_eq!(rewritten.code, 1, "{}", rewritten.stdout);
        assert!(rewritten.stdout.contains(&format!(
            "history: the first {events} events chain to {tip}, the earlier run saw {}: the history was rewritten: FAILED\n",
            "ab".repeat(32)
        )));
        assert!(rewritten.stdout.ends_with("result: FAILED\n"));
    });
}

#[test]
fn solvency_holds_on_both_bounds_of_a_held_withdrawal_and_is_exact_once_settled() {
    with_custody(|c| {
        let fake = c.fake_ledger(c.fake);
        let ledger = c.fake.ledger;
        c.deposit_ok(c.fake, alice(), 100_000);
        // The calls below must stay open while the gateway is open: their timeout counts from
        // the real time, which PocketIC follows from then on.
        c.dex.catch_up_clock();

        // The ledger executes the withdrawal and holds its answer: the DEX holds the lower
        // bound, the books less the withdrawal and its fee.
        fake.hold_next(1);
        let executed = c.submit_withdraw(alice(), c.fake, 30_000, None);
        c.rounds(10);
        assert!(!c.finished(&executed));
        assert_eq!(c.dex_wallet(c.fake), 100_000 - 30_000 - FAKE_FEE);
        let url = c.dex.open_gateway();
        let solvency = c.dex.check_tool(&url, &["solvency"]);
        let verify = c.dex.check_tool(&url, &["verify"]);
        c.dex.close_gateway();
        assert_eq!(solvency.code, 0);
        assert_eq!(
            line_of(&solvency.stdout, ledger),
            format!(
                "FAKE ({ledger}): ledger 69990, books 100000, open withdrawals 30010, open \
                 deposits 0, allowed 69990 to 100000: within the bounds"
            )
        );
        assert_eq!(verify.code, 0, "{}{}", verify.stdout, verify.stderr);
        assert!(verify.stdout.contains(" 1 open transfers: 0 differences\n"));

        // The answer arrives: the withdrawal settles once, and the books match exactly.
        fake.release();
        CustodyEnv::completed_block(&c.outcome(executed));
        let url = c.dex.open_gateway();
        let settled = c.dex.check_tool(&url, &["solvency"]);
        c.dex.close_gateway();
        assert_eq!(settled.code, 0);
        assert_eq!(
            line_of(&settled.stdout, ledger),
            format!("FAKE ({ledger}): ledger 69990, books 69990, no open transfer: exact")
        );

        // The ledger refuses the next withdrawal and holds its answer: the DEX holds the upper
        // bound, the books with the withdrawal still in them.
        let refusal = TransferFromError::InsufficientFunds {
            balance: Nat::from(0_u8),
        };
        fake.fail_next(Method::Transfer, refusal, 1);
        fake.hold_next(1);
        let refused = c.submit_withdraw(alice(), c.fake, 20_000, None);
        c.rounds(10);
        assert!(!c.finished(&refused));
        assert_eq!(c.dex_wallet(c.fake), 69_990);
        let url = c.dex.open_gateway();
        let solvency = c.dex.check_tool(&url, &["solvency"]);
        c.dex.close_gateway();
        assert_eq!(solvency.code, 0);
        assert_eq!(
            line_of(&solvency.stdout, ledger),
            format!(
                "FAKE ({ledger}): ledger 69990, books 69990, open withdrawals 20010, open \
                 deposits 0, allowed 49980 to 69990: within the bounds"
            )
        );

        // The refusal arrives: the withdrawal goes back to alice's DEX balance, once.
        fake.release();
        assert!(c.raw_outcome(refused).is_ok());
        assert!(c.transfers().is_empty());
        assert_eq!(c.balance(alice(), c.fake), 69_990);
        let url = c.dex.open_gateway();
        let settled = c.dex.check_tool(&url, &["solvency"]);
        c.dex.close_gateway();
        assert_eq!(settled.code, 0);
        assert!(line_of(&settled.stdout, ledger).ends_with("no open transfer: exact"));
    });
}

#[test]
fn row_17_a_ledger_with_new_code_or_new_controllers_is_not_explained_until_reviewed() {
    with_custody(|c| {
        let dir = tempfile::tempdir().unwrap();
        let reviewed = dir.path().join("reviewed.json");
        let reviewed = reviewed.to_str().unwrap();
        let approved_hash = module_hash(&fake_ledger::wasm());

        // One fake ledger runs new code; the other gets a second controller. Neither holds
        // tokens of the DEX, so the new code's empty books change no balance.
        let new_code = with_custom_section(fake_ledger::wasm(), "swapic_dex_check_test");
        let new_hash = module_hash(&new_code);
        assert_ne!(new_hash, approved_hash);
        c.pic()
            .upgrade_canister(
                c.fake.ledger,
                new_code,
                encode_one(()).unwrap(),
                Some(c.minter),
            )
            .unwrap();
        c.pic()
            .set_controllers(c.fake_other.ledger, Some(c.minter), vec![c.minter, user(9)])
            .unwrap();
        let (code, controllers) = (c.fake.ledger.to_text(), c.fake_other.ledger.to_text());
        let minter = c.minter.to_text();
        let minter_and_9 = format!("{},{}", c.minter, user(9));

        let url = c.dex.open_gateway();
        let before = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        // A review names the controllers too, and is refused when they are not the live ones.
        let wrong_controllers = c.dex.check_tool(
            &url,
            &[
                "ledgers",
                "--reviewed",
                reviewed,
                "--ack",
                &controllers,
                &approved_hash,
                "--controllers",
                &minter,
            ],
        );
        let code_acked = c.dex.check_tool(
            &url,
            &[
                "ledgers",
                "--reviewed",
                reviewed,
                "--ack",
                &code,
                &new_hash,
                "--controllers",
                &minter,
            ],
        );
        let both_acked = c.dex.check_tool(
            &url,
            &[
                "ledgers",
                "--reviewed",
                reviewed,
                "--ack",
                &controllers,
                &approved_hash,
                "--controllers",
                &minter_and_9,
            ],
        );
        let after = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        c.dex.close_gateway();

        assert_eq!(before.code, 1, "{}{}", before.stdout, before.stderr);
        let new_code_line = line_of(&before.stdout, c.fake.ledger);
        assert!(
            new_code_line.contains(&format!(
                ": NOT CHECKED: the code changed to {new_hash} and SNS-W did not answer ("
            )),
            "{new_code_line}"
        );
        let new_controllers_line = line_of(&before.stdout, c.fake_other.ledger);
        assert!(
            new_controllers_line.contains(&format!(
                ": changed and NOT explained: the controllers changed from [{}] to [",
                c.minter
            )),
            "{new_controllers_line}"
        );
        assert!(line_of(&before.stdout, c.icrc.ledger).ends_with(": unchanged"));
        assert!(before.stdout.ends_with(
            "result: FAILED, 1 ledgers changed and not explained, 1 ledger not checked\n"
        ));

        assert_eq!(wrong_controllers.code, 2);
        assert!(
            wrong_controllers.stderr.starts_with(&format!(
                "error: the ledger {controllers} has module hash {approved_hash}, controllers ["
            )),
            "{}",
            wrong_controllers.stderr
        );
        let mut stderr = wrong_controllers.stderr.lines();
        let refusal = stderr.next().unwrap();
        assert!(
            refusal.ends_with(&format!(
                ", not module hash {approved_hash}, controllers [{minter}]; nothing was recorded"
            )),
            "{refusal}"
        );
        // An error after the tool connected names the root key and the DEX's code too.
        let root_key = stderr.next().unwrap();
        assert!(
            root_key.starts_with(&format!("answers are checked as {LOCAL_ROOT_KEY}")),
            "{root_key}"
        );
        let code_line = format!(
            "module hash: {}; the code was not checked",
            hex::encode(wasm_hash())
        );
        assert!(stderr.next().unwrap().starts_with(&code_line));
        assert_eq!(stderr.next(), None);

        assert_eq!(code_acked.code, 1);
        assert!(line_of(&code_acked.stdout, c.fake.ledger).contains(": changed and reviewed: "));
        assert!(line_of(&code_acked.stdout, c.fake_other.ledger).contains("NOT explained"));

        assert_eq!(both_acked.code, 0, "{}", both_acked.stdout);
        assert_eq!(after.code, 0, "{}", after.stdout);
        for ledger in [c.fake.ledger, c.fake_other.ledger] {
            assert!(line_of(&after.stdout, ledger).contains(": changed and reviewed: "));
        }
        assert!(after.stdout.ends_with("result: ok\n"));

        // The ledger with the reviewed new code then gets a second controller as well. The
        // review covered its code and its controllers of then, so this is not explained again.
        c.pic()
            .set_controllers(c.fake.ledger, Some(c.minter), vec![c.minter, user(8)])
            .unwrap();
        let url = c.dex.open_gateway();
        let again = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        let reviewed_again = c.dex.check_tool(
            &url,
            &[
                "ledgers",
                "--reviewed",
                reviewed,
                "--ack",
                &code,
                &new_hash,
                "--controllers",
                &format!("{},{}", c.minter, user(8)),
            ],
        );
        c.dex.close_gateway();
        assert_eq!(again.code, 1, "{}", again.stdout);
        let line = line_of(&again.stdout, c.fake.ledger);
        assert!(
            line.contains(&format!(
                ": changed and NOT explained: the controllers changed from [{}] to [",
                c.minter
            )),
            "{line}"
        );
        assert!(again
            .stdout
            .ends_with("result: FAILED, 1 ledgers changed and not explained\n"));
        assert_eq!(reviewed_again.code, 0, "{}", reviewed_again.stdout);
        let line = line_of(&reviewed_again.stdout, c.fake.ledger);
        assert!(line.contains(": changed and reviewed: "), "{line}");

        // A ledger whose code is removed holds nothing: no review covers it. Its controllers
        // are still the reviewed ones, not the approved ones, so the line names both changes.
        c.pic()
            .uninstall_canister(c.fake_other.ledger, Some(c.minter))
            .unwrap();
        let url = c.dex.open_gateway();
        let no_code = c.dex.check_tool(&url, &["ledgers", "--reviewed", reviewed]);
        c.dex.close_gateway();
        assert_eq!(no_code.code, 1, "{}", no_code.stdout);
        let line = line_of(&no_code.stdout, c.fake_other.ledger);
        assert!(
            line.contains(": changed and NOT explained: the controllers changed from ["),
            "{line}"
        );
        assert!(
            line.contains("; the ledger has no code (approved "),
            "{line}"
        );
        assert!(
            line.contains("; now module hash none (no code), controllers ["),
            "{line}"
        );

        // The code goes back for the closing checks, which read every ledger.
        let init = fake_ledger::InitArgs {
            minting_account: Account {
                owner: c.minter,
                subaccount: None,
            },
            fee: Nat::from(FAKE_FEE),
            symbol: "FAKE".to_string(),
            decimals: 8,
        };
        c.pic().install_canister(
            c.fake_other.ledger,
            fake_ledger::wasm(),
            encode_one(init).unwrap(),
            Some(c.minter),
        );

        // What a flagged token calls for: a guardian pauses it at once.
        let pause = vec![PauseTarget::Token(c.fake.ledger)];
        assert!(c.dex.guardian_pause(guardian(2), pause).is_ok());
        assert!(c.token_view(c.fake).paused);
    });
}
