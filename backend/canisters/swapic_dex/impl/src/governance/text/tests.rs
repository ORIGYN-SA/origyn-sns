use candid::Principal;
use swapic_dex_core::types::{EventId, Fee, TickSpacing, TransferId};

use super::*;
use crate::state::config::default_limits;

fn principal(text: &str) -> Principal {
    Principal::from_text(text).unwrap()
}

/// The ckUSDC ledger on mainnet.
fn ck_usdc() -> Principal {
    principal("xevnm-gaaaa-aaaar-qafnq-cai")
}

fn token(symbol: &str, decimals: u8, fee: u128) -> TokenInfo {
    TokenInfo {
        ledger: ck_usdc(),
        symbol: symbol.to_owned(),
        decimals,
        fee,
        minting_account: None,
        approved_event: EventId(0),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        paused_by: None,
    }
}

fn tier(pips: u32, spacing: i32) -> FeeTier {
    FeeTier {
        fee: Fee::new(pips).unwrap(),
        tick_spacing: TickSpacing::new(spacing).unwrap(),
    }
}

#[test]
fn whole_tokens_put_the_point_where_the_decimals_say() {
    for (raw, decimals, whole) in [
        (10_000, 6, "0.01"),
        (0, 8, "0"),
        (0, 0, "0"),
        (123, 0, "123"),
        (100_000_000, 8, "1"),
        (1_500, 3, "1.5"),
        (10, 1, "1"),
        (10, 8, "0.0000001"),
        (u128::MAX, 8, "3402823669209384634633746074317.68211455"),
        (u128::MAX, 0, "340282366920938463463374607431768211455"),
    ] {
        assert_eq!(whole_tokens(raw, decimals), whole, "{raw} with {decimals}");
    }
    let tiny = format!("0.{}5", "0".repeat(254));
    assert_eq!(whole_tokens(5, u8::MAX), tiny);
    assert_eq!(amount(10_000, "ckUSDC", 6), "10000 (0.01 \"ckUSDC\")");
}

#[test]
fn fees_in_pips_read_as_percent() {
    for (pips, text) in [
        (500, "0.05%"),
        (3_000, "0.3%"),
        (100, "0.01%"),
        (10_000, "1%"),
        (1, "0.0001%"),
        (100_000, "10%"),
        (0, "0%"),
        (12_345, "1.2345%"),
    ] {
        assert_eq!(percent(pips), text);
    }
}

#[test]
fn accounts_and_principals_use_their_text_forms() {
    assert_eq!(
        account(&Account::new(Principal::anonymous(), None)),
        "2vxsx-fae"
    );
    let with_subaccount = Account::new(ck_usdc(), Some([1; 32]));
    let expected = icrc_ledger_types::icrc1::account::Account {
        owner: ck_usdc(),
        subaccount: Some([1; 32]),
    }
    .to_string();
    assert_eq!(account(&with_subaccount), expected);
    assert!(expected.starts_with("xevnm-gaaaa-aaaar-qafnq-cai-"));
    // The default subaccount, given as 32 zeros, is the plain owner.
    assert_eq!(
        account(&Account::new(ck_usdc(), Some([0; 32]))),
        "xevnm-gaaaa-aaaar-qafnq-cai"
    );
    assert_eq!(principals(&[]), "[]");
    assert_eq!(
        principals(&[Principal::anonymous(), Principal::management_canister()]),
        "[2vxsx-fae, aaaaa-aa]"
    );
}

#[test]
fn a_proposal_numbers_its_actions() {
    assert_eq!(
        proposal(["Add a tier.", "Set limits."]),
        "1. Add a tier.\n2. Set limits."
    );
    assert_eq!(proposal(["Only one."]), "1. Only one.");
    assert_eq!(proposal([]), "");
}

fn approval(kind: LedgerKind) -> Approval {
    Approval {
        ledger: ck_usdc(),
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        ledger_kind: kind,
    }
}

fn facts() -> LedgerFacts {
    LedgerFacts {
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        minting_account: Some(Account::new(principal("sv3dd-oaaaa-aaaar-qacoa-cai"), None)),
        standards: ["ICRC-1", "ICRC-2", "ICRC-3"].map(str::to_owned).to_vec(),
        controllers: vec![principal("r7inp-6aaaa-aaaaa-aaabq-cai")],
        module_hash: Some([0xAB; 32]),
    }
}

#[test]
fn snapshot_approve_token_for_dfinity_ledger_code() {
    let hash = "ab".repeat(32);
    assert_eq!(
        approve_token(&approval(LedgerKind::Dfinity), &facts()),
        format!(
            "Approve \"ckUSDC\" (ledger xevnm-gaaaa-aaaar-qafnq-cai). Decimals 6, fee 10000 \
             (0.01 \"ckUSDC\"). Standards: ICRC\\-1, ICRC\\-2, ICRC\\-3. Minting account: \
             sv3dd-oaaaa-aaaar-qacoa-cai. Ledger controllers: [r7inp-6aaaa-aaaaa-aaabq-cai]. \
             Module hash: {hash}. The proposal pins these controllers and this module hash: if \
             the ledger has others when the proposal executes, the approval fails. Kind: \
             DFINITY ledger code; compare this hash with DFINITY's published ledger releases \
             before voting. After approval anyone can create pools pairing \"ckUSDC\" with any \
             other approved token."
        )
    );
}

#[test]
fn snapshot_approve_token_for_a_custom_ledger_without_minter_or_code() {
    let facts = LedgerFacts {
        minting_account: None,
        controllers: Vec::new(),
        module_hash: None,
        ..facts()
    };
    assert_eq!(
        approve_token(&approval(LedgerKind::Other), &facts),
        "Approve \"ckUSDC\" (ledger xevnm-gaaaa-aaaar-qafnq-cai). Decimals 6, fee 10000 (0.01 \
         \"ckUSDC\"). Standards: ICRC\\-1, ICRC\\-2, ICRC\\-3. Minting account: none. Ledger \
         controllers: []. Module hash: none. The proposal pins these controllers and this \
         module hash: if the ledger has others when the proposal executes, the approval fails. \
         Kind: custom ledger. If a reply from this ledger is lost, that transfer stays open \
         until an SNS upgrade settles it. Warning: a stopped ledger is enough to leave \
         transfers open this way, and anyone can pile them up, 32 per principal. After \
         approval anyone can create pools pairing \"ckUSDC\" with any other approved token."
    );
}

#[test]
fn an_approval_names_ten_icrc_standards_at_most_and_counts_the_rest() {
    let mut names: Vec<String> = (1..=11).map(|n| format!("ICRC-{n}")).collect();
    names.insert(0, "X".repeat(40));
    let facts = LedgerFacts {
        standards: names,
        ..facts()
    };
    let text = approve_token(&approval(LedgerKind::Dfinity), &facts);
    let shown = r"Standards: ICRC\-1, ICRC\-2, ICRC\-3, ICRC\-4, ICRC\-5, ICRC\-6, ICRC\-7, ICRC\-8, ICRC\-9, ICRC\-10 and 1 more; 1 other entry not shown. Minting account";
    assert!(text.contains(shown), "{text}");
    // An escaped text is cut between two characters.
    assert_eq!(escaped("ééé", 3), "é");
    assert_eq!(escaped("abc", 0), "");
}

/// Only "ICRC-" and one to five digits is a standard's name the text shows; a ledger that lists
/// nothing else shows a count, and one that lists nothing shows none.
#[test]
fn standards_of_any_other_form_are_only_counted() {
    for (names, shown) in [
        (vec!["\u{1}".repeat(32); 10], "10 other entries not shown"),
        (
            [
                "ICRC-123456",
                "ICRC-",
                "ICRC-1a",
                "icrc-1",
                " ICRC-1",
                "ICRC-99999",
            ]
            .map(str::to_owned)
            .to_vec(),
            r"ICRC\-99999; 5 other entries not shown",
        ),
        (Vec::new(), "none"),
    ] {
        let facts = LedgerFacts {
            standards: names,
            ..facts()
        };
        let text = approve_token(&approval(LedgerKind::Dfinity), &facts);
        assert!(
            text.contains(&format!("Standards: {shown}. Minting account")),
            "{text}"
        );
    }
}

#[test]
fn snapshot_add_fee_tier() {
    assert_eq!(
        add_fee_tier(tier(500, 10)),
        "Add tier 0.05% (500 pips), tick spacing 10."
    );
    assert_eq!(
        add_fee_tier(tier(100_000, 16_383)),
        "Add tier 10% (100000 pips), tick spacing 16383."
    );
}

#[test]
fn snapshot_refresh_token_fee() {
    let token = token("ckBTC", 8, u128::MAX);
    assert_eq!(
        refresh_token_fee(&token, 10),
        "Read the fee of \"ckBTC\" again: its ledger says 10 (0.0000001 \"ckBTC\") now; the \
         DEX has 340282366920938463463374607431768211455 \
         (3402823669209384634633746074317.68211455 \"ckBTC\")."
    );
}

#[test]
fn snapshot_set_limits_names_only_the_limits_it_sets() {
    let old = default_limits();
    let new = Limits {
        max_swap_steps: 6_000,
        settle_batch: 30,
        ..old
    };
    let mut set = [None; 11];
    set[0] = Some(6_000);
    set[10] = Some(30);
    assert_eq!(
        set_limits(&old, &new, &set),
        "Limits: max_swap_steps 5000 → 6000; settle_batch 20 → 30."
    );
}

#[test]
fn snapshot_set_protocol_fee() {
    assert_eq!(
        set_protocol_fee(0, 6),
        "Protocol fee: off → 1/6 of every swap fee (16.67%)."
    );
    assert_eq!(
        set_protocol_fee(6, 0),
        "Protocol fee: 1/6 of every swap fee (16.67%) → off."
    );
    assert_eq!(
        set_protocol_fee(4, 10),
        "Protocol fee: 1/4 of every swap fee (25%) → 1/10 of every swap fee (10%)."
    );
    for (divisor, share) in [(5, "20%"), (7, "14.29%"), (8, "12.5%"), (9, "11.11%")] {
        assert_eq!(
            protocol_fee(divisor),
            format!("1/{divisor} of every swap fee ({share})")
        );
    }
}

#[test]
fn snapshot_set_paused_shows_every_switch() {
    let old = PauseState {
        deposits: true,
        ..PauseState::default()
    };
    let update = PauseUpdate {
        swaps: Some(true),
        withdrawals: Some(false),
        ..PauseUpdate::default()
    };
    assert_eq!(
        set_paused(old, &update),
        "Set the pause switches. swaps: running → paused; add_liquidity: unchanged (running); \
         remove_liquidity: unchanged (running); deposits: unchanged (paused); withdrawals: \
         running → running."
    );
    let all = PauseUpdate {
        add_liquidity: Some(true),
        remove_liquidity: Some(false),
        deposits: Some(false),
        ..PauseUpdate::default()
    };
    assert_eq!(
        set_paused(old, &all),
        "Set the pause switches. swaps: unchanged (running); add_liquidity: running → paused; \
         remove_liquidity: running → running; deposits: paused → running; withdrawals: \
         unchanged (running)."
    );
}

/// A switch set to the value it has reads "running → running" or "paused → paused", never
/// "unchanged": the executor writes it, whatever it is by then.
#[test]
fn a_switch_set_to_its_value_reads_old_to_new() {
    let old = PauseState {
        deposits: true,
        ..PauseState::default()
    };
    let same = PauseUpdate {
        swaps: Some(false),
        deposits: Some(true),
        ..PauseUpdate::default()
    };
    assert_eq!(
        set_paused(old, &same),
        "Set the pause switches. swaps: running → running; add_liquidity: unchanged \
         (running); remove_liquidity: unchanged (running); deposits: paused → paused; \
         withdrawals: unchanged (running)."
    );
}

#[test]
fn snapshot_set_guardians() {
    assert_eq!(
        set_guardians(
            &[Principal::anonymous()],
            &[Principal::management_canister(), ck_usdc()]
        ),
        "Guardians: [2vxsx-fae] → [aaaaa-aa, xevnm-gaaaa-aaaar-qafnq-cai]."
    );
    assert_eq!(set_guardians(&[], &[]), "Guardians: [] → [].");
}

#[test]
fn snapshot_pause_token() {
    assert_eq!(
        pause_token(&token("ckBTC", 8, 10)),
        "Pause \"ckBTC\": deposits and withdrawals of \"ckBTC\", swaps and quotes through its \
         pools, and every liquidity action in its pools stop. Transfers already sent still \
         settle."
    );
}

#[test]
fn snapshot_unpause_token_names_who_paused_it() {
    let paused = |by| TokenInfo {
        paused: true,
        paused_by: by,
        ..token("ckBTC", 8, u128::MAX)
    };
    let fees = "Its ledger's fee is 10 (0.0000001 \"ckBTC\") now; the DEX has \
                340282366920938463463374607431768211455 \
                (3402823669209384634633746074317.68211455 \"ckBTC\") and stores the ledger's \
                fee first.";
    for (by, who) in [
        (
            Some(TokenPauseBy::Dex {
                transfer: TransferId(17),
            }),
            " (paused by the DEX itself when its ledger answered withdrawal 17 with \
             InsufficientFunds)",
        ),
        (Some(TokenPauseBy::Sns), " (paused by an SNS vote)"),
        (Some(TokenPauseBy::Guardian), " (paused by a guardian key)"),
        (None, ""),
    ] {
        assert_eq!(
            unpause_token(&paused(by), 10),
            format!("Unpause \"ckBTC\"{who}. {fees}")
        );
    }
}

#[test]
fn snapshot_collect_protocol_fees() {
    let token = token("ckUSDC", 6, 10_000);
    let to = Account::new(Principal::anonymous(), None);
    assert_eq!(
        collect_protocol_fees(
            &token,
            WithdrawalAmounts {
                amount: 1_234_500_000,
                fee: 10_000
            },
            &to,
            false
        ),
        "Send 1234500000 (1234.5 \"ckUSDC\") of protocol fees to 2vxsx-fae. The protocol fees \
         of \"ckUSDC\" pay it plus the ledger fee 10000 (0.01 \"ckUSDC\")."
    );
    assert_eq!(
        collect_protocol_fees(
            &token,
            WithdrawalAmounts {
                amount: 990_000,
                fee: 10_000
            },
            &to,
            true
        ),
        "Send all protocol fees of \"ckUSDC\" to 2vxsx-fae, less the ledger fee 10000 (0.01 \
         \"ckUSDC\"): 990000 (0.99 \"ckUSDC\") now."
    );
}

/// The Rust escape shows hidden characters, backslashes and quotes; the markdown escape then
/// puts a backslash before every ASCII punctuation character, so markdown shows the Rust
/// escape as written: `\\u\{a\}` renders as `\u{a}`.
#[test]
fn escaping_shows_every_hidden_character_and_doubles_backslashes() {
    let all = |text| escaped(text, usize::MAX);
    assert_eq!(all("X\n2. Pause swaps"), r"X\\u\{a\}2\. Pause swaps");
    assert_eq!(all("ck\u{202E}CDSU"), r"ck\\u\{202e\}CDSU");
    assert_eq!(
        all("\u{FEFF}a\u{2028}b\u{E0041}"),
        r"\\u\{feff\}a\\u\{2028\}b\\u\{e0041\}"
    );
    assert_eq!(all("ckBTC\u{3164}\u{FE0F}"), r"ckBTC\\u\{3164\}\\u\{fe0f\}");
    assert_eq!(all(r"a\u{a}b"), r"a\\\\u\{a\}b");
    assert_eq!(all(r#"say "hi""#), r#"say \\\"hi\\\""#);
    assert_eq!(all("ckUSDC \u{20AC}"), "ckUSDC \u{20AC}");
    assert_eq!(all("**x** [y](z) # h"), r"\*\*x\*\* \[y\]\(z\) \# h");
}

/// A refusal's text is plain: the same Rust escape of hidden characters, backslashes and
/// quotes, and the same cut after it, but no markdown escape, so it reads as written.
#[test]
fn a_plain_text_escapes_hidden_characters_but_not_markdown() {
    let all = |text| plain(text, usize::MAX);
    assert_eq!(all("X\n2. Pause swaps"), r"X\u{a}2. Pause swaps");
    assert_eq!(all("ck\u{202E}CDSU"), r"ck\u{202e}CDSU");
    assert_eq!(all(r"a\u{a}b"), r"a\\u{a}b");
    assert_eq!(all(r#"say "hi""#), r#"say \"hi\""#);
    assert_eq!(all("**x** [y](z) # h"), "**x** [y](z) # h");
    assert_eq!(plain("a\n", 5), "a");
    assert_eq!(plain("a\n", 6), r"a\u{a}");
    assert_eq!(plain(r"a\b", 2), "a");
    assert_eq!(plain_symbol("X\n**"), r#""X\u{a}**""#);
}

/// Escaping comes first and the cut after it, between two pieces: an escape or a doubled
/// backslash shows whole or not at all.
#[test]
fn an_escaped_text_is_cut_after_escaping_and_never_inside_an_escape() {
    assert_eq!(escaped("a\n", 8), "a");
    assert_eq!(escaped("a\n", 9), r"a\\u\{a\}");
    assert_eq!(escaped(r"a\b", 4), "a");
    assert_eq!(escaped(r"a\b", 5), r"a\\\\");
    assert_eq!(escaped("\u{E0041}x", 11), "");
    assert_eq!(escaped("\u{E0041}x", 13), r"\\u\{e0041\}x");
    assert_eq!(escaped("a*", 2), "a");
    assert_eq!(escaped("a*", 3), r"a\*");
    // A cut text shows nothing after it, even a piece that would still fit.
    assert_eq!(escaped("\nab", 3), "");
}

/// Every symbol and standard a ledger supplied shows escaped in every text, so none can add a
/// fake line or turn the text around.
#[test]
fn every_text_escapes_what_a_ledger_supplied() {
    let injected = "X\n2. Pause swaps\u{202E}";
    let shown = r"X\\u\{a\}2\. Pause swaps\\u\{202e\}";
    let answered = LedgerFacts {
        symbol: injected.to_owned(),
        standards: vec!["ICRC-1".to_owned(), injected.to_owned()],
        ..facts()
    };
    let stated = Approval {
        symbol: injected.to_owned(),
        ..approval(LedgerKind::Dfinity)
    };
    let token = token(injected, 6, 10_000);
    let to = Account::new(Principal::anonymous(), None);
    let amounts = WithdrawalAmounts {
        amount: 5,
        fee: 10_000,
    };
    let texts = [
        approve_token(&stated, &answered),
        refresh_token_fee(&token, 20_000),
        pause_token(&token),
        unpause_token(&token, 20_000),
        collect_protocol_fees(&token, amounts, &to, false),
        collect_protocol_fees(&token, amounts, &to, true),
    ];
    for text in texts {
        assert!(text.contains(shown), "{text}");
        assert!(!text.contains(['\n', '\u{202E}']), "{text}");
    }
    let standards_shown = approve_token(&stated, &answered);
    assert!(
        standards_shown.contains(r"Standards: ICRC\-1; 1 other entry not shown."),
        "{standards_shown}"
    );
}
