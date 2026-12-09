use candid::Principal;
use proptest::prelude::*;

use super::*;
use crate::journal::RecipientError;
use crate::store::testing::{fee, ledger, spacing, token_info, view};
use crate::store::{apply, MemStore, StoreMut};
use crate::types::{IdCounters, TransferId};

const DEX: Principal = Principal::from_slice(&[0xD0; 10]);

fn tier(pips: u32, tick_spacing: i32) -> FeeTier {
    FeeTier {
        fee: fee(pips),
        tick_spacing: spacing(tick_spacing),
    }
}

fn minter() -> Account {
    Account::new(Principal::from_slice(&[0x4D; 10]), None)
}

/// A DEX with the tiers 500 and 3000 and two running tokens, `ledger(1)` and `ledger(2)`, each
/// with fee 10; the first holds 1_000 of protocol fees and has a minting account.
fn base() -> MemStore {
    let mut store = MemStore::default();
    store.write_config(Config {
        guardians: vec![Principal::from_slice(&[0x47, 1])],
        fee_tiers: vec![tier(500, 10), tier(3_000, 60)],
        ..Config::default()
    });
    store.write_counters(IdCounters {
        next_token_id: TokenId(2),
        ..IdCounters::default()
    });
    store.write_token(
        TokenId(0),
        TokenInfo {
            minting_account: Some(minter()),
            ..token_info(ledger(1))
        },
    );
    store.write_token(TokenId(1), token_info(ledger(2)));
    store.write_protocol_fees(TokenId(0), 1_000);
    store
}

/// Applies `change` to `store` as an executor commits it: on its own overlay, then the rows.
fn commit(store: &mut MemStore, change: &Change, event: u64) -> Result<EventKind, ActionError> {
    let mut overlay = Overlay::new(&*store);
    let kind = apply_change(&mut overlay, change, EventId(event))?;
    let changes = overlay.into_changes();
    apply(store, &changes).unwrap();
    Ok(kind)
}

/// Applies `change` to a copy of `store` and returns the error, checking that the refused
/// change wrote nothing.
fn refused(store: &MemStore, change: &Change) -> ActionError {
    let mut overlay = Overlay::new(store);
    let error = apply_change(&mut overlay, change, EventId(9)).unwrap_err();
    assert_eq!(overlay.into_changes(), Default::default());
    error
}

fn approval(ledger: Principal) -> Approval {
    Approval {
        ledger,
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        ledger_kind: LedgerKind::Dfinity,
    }
}

fn facts() -> LedgerFacts {
    LedgerFacts {
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        minting_account: Some(minter()),
        standards: vec![
            "ICRC-1".to_owned(),
            "ICRC-2".to_owned(),
            "ICRC-3".to_owned(),
        ],
        controllers: vec![Principal::from_slice(&[0xC0; 10])],
        module_hash: Some([0xAB; 32]),
    }
}

fn approve(ledger: Principal, facts: LedgerFacts) -> Change {
    Change::ApproveToken {
        approval: approval(ledger),
        facts: Box::new(facts),
    }
}

#[test]
fn approving_a_token_stores_the_ledgers_answers() {
    let mut store = base();
    let ledger = ledger(3);
    let kind = commit(&mut store, &approve(ledger, facts()), 7).unwrap();
    let token = TokenInfo {
        ledger,
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        minting_account: Some(minter()),
        approved_event: EventId(7),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: Some([0xAB; 32]),
        ledger_controllers: vec![Principal::from_slice(&[0xC0; 10])],
        paused_by: None,
    };
    assert_eq!(store.token(TokenId(2)), Some(token));
    assert_eq!(store.token_by_ledger(&ledger), Some(TokenId(2)));
    assert_eq!(store.counters().next_token_id, TokenId(3));
    assert_eq!(
        kind,
        EventKind::TokenApproved {
            token: TokenId(2),
            ledger,
            symbol: "ckUSDC".to_owned(),
            decimals: 6,
            fee: 10_000,
            minting_account: Some(minter()),
            ledger_kind: LedgerKind::Dfinity,
            ledger_controllers: vec![Principal::from_slice(&[0xC0; 10])],
            ledger_module_hash: Some([0xAB; 32]),
        }
    );
}

#[test]
fn an_approval_records_the_kind_the_proposal_states() {
    let mut store = base();
    let change = Change::ApproveToken {
        approval: Approval {
            ledger_kind: LedgerKind::Other,
            ..approval(ledger(3))
        },
        facts: Box::new(LedgerFacts {
            minting_account: None,
            controllers: Vec::new(),
            module_hash: None,
            ..facts()
        }),
    };
    let kind = commit(&mut store, &change, 7).unwrap();
    let token = store.token(TokenId(2)).unwrap();
    assert_eq!(token.ledger_kind, LedgerKind::Other);
    assert_eq!(token.ledger_module_hash, None);
    assert!(matches!(
        kind,
        EventKind::TokenApproved {
            ledger_kind: LedgerKind::Other,
            ..
        }
    ));
}

#[test]
fn an_approved_ledger_is_refused() {
    let store = base();
    assert_eq!(
        refused(&store, &approve(ledger(1), facts())),
        ActionError::AlreadyApproved { ledger: ledger(1) }
    );
    // The same ledger twice in one list: the second sees the first.
    let mut overlay = Overlay::new(&store);
    let change = approve(ledger(3), facts());
    apply_change(&mut overlay, &change, EventId(5)).unwrap();
    assert_eq!(
        apply_change(&mut overlay, &change, EventId(6)),
        Err(ActionError::AlreadyApproved { ledger: ledger(3) })
    );
}

#[test]
fn a_ledger_must_list_icrc_1_and_icrc_2() {
    let store = base();
    for (standards, name) in [
        (vec!["ICRC-2"], "ICRC-1"),
        (vec!["ICRC-1"], "ICRC-2"),
        (vec!["ICRC-1", "ICRC-3"], "ICRC-2"),
        (vec!["icrc-1", "icrc-2"], "ICRC-1"),
        (vec![], "ICRC-1"),
    ] {
        let facts = LedgerFacts {
            standards: standards.into_iter().map(str::to_owned).collect(),
            ..facts()
        };
        assert_eq!(
            refused(&store, &approve(ledger(3), facts)),
            ActionError::MissingStandard { name }
        );
    }
}

#[test]
fn the_symbol_must_fit_and_match() {
    let store = base();
    let longest = "S".repeat(MAX_SYMBOL_BYTES);
    let fits = Change::ApproveToken {
        approval: Approval {
            symbol: longest.clone(),
            ..approval(ledger(3))
        },
        facts: Box::new(LedgerFacts {
            symbol: longest.clone(),
            ..facts()
        }),
    };
    commit(&mut base(), &fits, 3).unwrap();
    let too_long = format!("{longest}S");
    let change = Change::ApproveToken {
        approval: Approval {
            symbol: too_long.clone(),
            ..approval(ledger(3))
        },
        facts: Box::new(LedgerFacts {
            symbol: too_long,
            ..facts()
        }),
    };
    assert_eq!(
        refused(&store, &change),
        ActionError::SymbolTooLong { bytes: 33 }
    );
    // Bytes, not characters: 11 three-byte characters are 33 bytes.
    let wide = "\u{20AC}".repeat(11);
    let facts_wide = LedgerFacts {
        symbol: wide,
        ..facts()
    };
    assert_eq!(
        refused(&store, &approve(ledger(3), facts_wide)),
        ActionError::SymbolTooLong { bytes: 33 }
    );
    let other = LedgerFacts {
        symbol: "ckUSDT".to_owned(),
        ..facts()
    };
    assert_eq!(
        refused(&store, &approve(ledger(3), other)),
        ActionError::SymbolMismatch {
            expected: "ckUSDC".to_owned(),
            found: "ckUSDT".to_owned()
        }
    );
}

/// An approval whose symbol, as stated and as the ledger answers it, is `symbol`.
fn approve_symbol(symbol: &str) -> Change {
    Change::ApproveToken {
        approval: Approval {
            symbol: symbol.to_owned(),
            ..approval(ledger(3))
        },
        facts: Box::new(LedgerFacts {
            symbol: symbol.to_owned(),
            ..facts()
        }),
    }
}

/// A symbol with a newline adds a fake numbered line to the text voters read; a bidi override
/// turns it around. A symbol with any hidden character is refused, before it is compared with
/// the proposal's, so a ledger cannot slip one past voters either.
#[test]
fn a_symbol_with_a_hidden_character_is_refused() {
    let store = base();
    let hidden = [
        ("X\n2. Pause swaps", '\n'),
        ("ck\u{202E}CDSU", '\u{202E}'),
        ("ck\u{2066}USDC", '\u{2066}'),
        ("ck\u{200B}USDC", '\u{200B}'),
        ("ck\u{2060}USDC", '\u{2060}'),
        ("\u{FEFF}ckUSDC", '\u{FEFF}'),
        ("ck\u{2028}USDC", '\u{2028}'),
        ("ck\u{2029}USDC", '\u{2029}'),
        ("ck\u{85}USDC", '\u{85}'),
        ("ck\u{AD}USDC", '\u{AD}'),
        ("ckUSDC\u{E0041}", '\u{E0041}'),
        ("ck\tUSDC", '\t'),
    ];
    for (symbol, character) in hidden {
        let expected = ActionError::SymbolHiddenCharacter { character };
        assert_eq!(refused(&store, &approve_symbol(symbol)), expected);
        let answered = LedgerFacts {
            symbol: symbol.to_owned(),
            ..facts()
        };
        assert_eq!(refused(&store, &approve(ledger(3), answered)), expected);
    }
    for symbol in [
        "ckUSDC",
        "\u{20AC}URC",
        "\u{412}\u{422}\u{421}",
        "x.y-z_1 2",
    ] {
        commit(&mut base(), &approve_symbol(symbol), 3).unwrap();
    }
}

#[test]
fn hidden_characters_are_control_and_format_characters_and_the_separators() {
    let hidden = [
        '\0',
        '\t',
        '\n',
        '\r',
        '\u{1B}',
        '\u{7F}',
        '\u{80}',
        '\u{9F}',
        '\u{AD}',
        '\u{600}',
        '\u{61C}',
        '\u{180E}',
        '\u{200B}',
        '\u{200F}',
        '\u{202A}',
        '\u{202E}',
        '\u{2060}',
        '\u{2064}',
        '\u{2066}',
        '\u{2069}',
        '\u{206F}',
        '\u{FEFF}',
        '\u{FFF9}',
        '\u{13430}',
        '\u{1D173}',
        '\u{E0001}',
        '\u{E0020}',
        '\u{E007F}',
        '\u{2028}',
        '\u{2029}',
    ];
    for character in hidden {
        assert!(is_hidden(character), "{character:?}");
    }
    let shown = [
        ' ',
        'a',
        'Z',
        '0',
        '.',
        '-',
        '\u{20AC}',
        '\u{412}',
        '\u{A0}',
        '\u{2070}',
        '\u{FFFD}',
        '\u{E1000}',
    ];
    for character in shown {
        assert!(!is_hidden(character), "{character:?}");
    }
}

/// The tables hold the Unicode 17.0 sets whole: 170 format characters and 4174 default
/// ignorable code points, each range in order and apart from the next.
#[test]
fn the_hidden_tables_hold_the_unicode_17_sets() {
    let count = |table: &[RangeInclusive<char>]| {
        table
            .iter()
            .map(|range| range.clone().count())
            .sum::<usize>()
    };
    assert_eq!(count(&FORMAT_CHARACTERS), 170);
    assert_eq!(count(&DEFAULT_IGNORABLE), 4174);
    for table in [&FORMAT_CHARACTERS[..], &DEFAULT_IGNORABLE[..]] {
        for pair in table.windows(2) {
            assert!(pair[0].end() < pair[1].start(), "{pair:?}");
        }
    }
}

/// A default ignorable code point shows as nothing, so "ckBTC\u{3164}" looks like "ckBTC".
/// Every one is hidden (Default_Ignorable_Code_Point of Unicode 17) and refused in a symbol;
/// the characters next to them still show.
#[test]
fn default_ignorable_code_points_are_hidden() {
    let ignorable = [
        '\u{034F}',
        '\u{115F}',
        '\u{1160}',
        '\u{17B4}',
        '\u{17B5}',
        '\u{180B}',
        '\u{180C}',
        '\u{180D}',
        '\u{180E}',
        '\u{180F}',
        '\u{2065}',
        '\u{3164}',
        '\u{FE00}',
        '\u{FE0F}',
        '\u{FFA0}',
        '\u{FFF0}',
        '\u{FFF8}',
        '\u{E0000}',
        '\u{E0001}',
        '\u{E0002}',
        '\u{E001F}',
        '\u{E0080}',
        '\u{E00FF}',
        '\u{E0100}',
        '\u{E01EF}',
        '\u{E01F0}',
        '\u{E0FFF}',
    ];
    let store = base();
    for character in ignorable {
        assert!(is_hidden(character), "{character:?}");
        let symbol = format!("ckBTC{character}");
        assert_eq!(
            refused(&store, &approve_symbol(&symbol)),
            ActionError::SymbolHiddenCharacter { character }
        );
    }
    let shown = [
        '\u{034E}',
        '\u{1161}',
        '\u{17B6}',
        '\u{3163}',
        '\u{3165}',
        '\u{FE10}',
        '\u{FFA1}',
        '\u{E1000}',
    ];
    for character in shown {
        assert!(!is_hidden(character), "{character:?}");
    }
}

/// A change is done when the state already has what it would write; only a fee update is
/// written even when the fee is the same.
#[test]
fn a_change_is_done_when_the_state_has_what_it_writes() {
    let mut store = base();
    let same = Approval {
        ledger: ledger(1),
        symbol: "TKN".to_owned(),
        decimals: 8,
        fee: 10,
        ledger_kind: LedgerKind::Dfinity,
    };
    let approving = |approval| Change::ApproveToken {
        approval,
        facts: Box::new(facts()),
    };
    assert!(already_done(&store, &approving(same.clone())));
    let others = [
        Approval {
            symbol: "TKM".to_owned(),
            ..same.clone()
        },
        Approval {
            decimals: 6,
            ..same.clone()
        },
        Approval {
            fee: 11,
            ..same.clone()
        },
        Approval {
            ledger_kind: LedgerKind::Other,
            ..same.clone()
        },
        Approval {
            ledger: ledger(3),
            ..same
        },
    ];
    for other in others {
        assert!(!already_done(&store, &approving(other)));
    }
    assert!(already_done(&store, &Change::AddFeeTier(tier(500, 10))));
    assert!(!already_done(&store, &Change::AddFeeTier(tier(500, 20))));
    assert!(!already_done(&store, &Change::AddFeeTier(tier(400, 10))));
    let pause = |token, paused| Change::SetTokenPaused {
        token,
        paused,
        by: TokenPauseBy::Guardian,
    };
    assert!(already_done(&store, &pause(TokenId(1), false)));
    assert!(!already_done(&store, &pause(TokenId(1), true)));
    assert!(!already_done(&store, &pause(TokenId(7), false)));
    commit(&mut store, &pause(TokenId(1), true), 1).unwrap();
    assert!(already_done(&store, &pause(TokenId(1), true)));
    assert!(!already_done(&store, &pause(TokenId(1), false)));

    let guardians = vec![
        Principal::from_slice(&[0x47, 2]),
        Principal::from_slice(&[0x47, 3]),
    ];
    commit(&mut store, &Change::SetGuardians(guardians.clone()), 2).unwrap();
    let config = store.config();
    let reordered: Vec<Principal> = guardians.iter().rev().copied().collect();
    let done = [
        Change::SetLimits(config.limits),
        Change::SetProtocolFee {
            divisor: config.protocol_fee_divisor,
        },
        Change::SetPaused {
            paused: config.paused,
            by: PauseBy::Sns,
        },
        Change::SetGuardians(guardians.clone()),
        Change::SetGuardians(reordered),
    ];
    for change in done {
        assert!(already_done(&store, &change), "{change:?}");
    }
    let changing = [
        Change::SetLimits(Limits {
            settle_batch: config.limits.settle_batch + 1,
            ..config.limits
        }),
        Change::SetProtocolFee { divisor: 4 },
        Change::SetPaused {
            paused: PauseState {
                deposits: true,
                ..config.paused
            },
            by: PauseBy::Sns,
        },
        Change::SetGuardians(guardians[..1].to_vec()),
        Change::SetGuardians(Vec::new()),
        Change::UpdateTokenFee {
            token: TokenId(0),
            fee: 10,
            by: TokenFeeBy::Sns,
        },
    ];
    for change in changing {
        assert!(!already_done(&store, &change), "{change:?}");
    }
}

/// `apply_change` refuses every change that is done, each for its own reason, so a validator
/// refuses what an executor skips.
#[test]
fn every_change_that_is_done_is_refused() {
    let store = base();
    let config = store.config();
    let same_approval = Change::ApproveToken {
        approval: Approval {
            ledger: ledger(1),
            symbol: "TKN".to_owned(),
            decimals: 8,
            fee: 10,
            ledger_kind: LedgerKind::Dfinity,
        },
        facts: Box::new(facts()),
    };
    let cases = [
        (
            same_approval,
            ActionError::AlreadyApproved { ledger: ledger(1) },
        ),
        (
            Change::AddFeeTier(tier(500, 10)),
            ActionError::TierExists { pips: 500 },
        ),
        (
            Change::SetTokenPaused {
                token: TokenId(1),
                paused: false,
                by: TokenPauseBy::Sns,
            },
            ActionError::TokenPauseUnchanged { paused: false },
        ),
        (
            Change::SetLimits(config.limits),
            ActionError::ChangesNothing,
        ),
        (
            Change::SetProtocolFee {
                divisor: config.protocol_fee_divisor,
            },
            ActionError::ChangesNothing,
        ),
        (
            Change::SetPaused {
                paused: config.paused,
                by: PauseBy::Guardian,
            },
            ActionError::ChangesNothing,
        ),
        (
            Change::SetGuardians(config.guardians.clone()),
            ActionError::ChangesNothing,
        ),
    ];
    for (change, error) in cases {
        assert!(already_done(&store, &change), "{change:?}");
        assert_eq!(refused(&store, &change), error);
    }
}

#[test]
fn decimals_and_fee_must_match() {
    let store = base();
    let decimals = LedgerFacts {
        decimals: 8,
        ..facts()
    };
    assert_eq!(
        refused(&store, &approve(ledger(3), decimals)),
        ActionError::DecimalsMismatch {
            expected: 6,
            found: 8
        }
    );
    let fee = LedgerFacts {
        fee: 10_001,
        ..facts()
    };
    assert_eq!(
        refused(&store, &approve(ledger(3), fee)),
        ActionError::FeeMismatch {
            expected: 10_000,
            found: 10_001
        }
    );
}

#[test]
fn approvals_stop_when_token_ids_run_out() {
    let mut store = base();
    store.write_counters(IdCounters {
        next_token_id: TokenId(u32::MAX),
        ..IdCounters::default()
    });
    assert_eq!(
        refused(&store, &approve(ledger(3), facts())),
        ActionError::Overlay(OverlayError::IdsExhausted(crate::types::IdKind::Token))
    );
}

/// Uniswap v3 UniswapV3Factory `#enableFeeAmount` "fails if already initialized", as the SNS
/// adds tiers: an existing fee is refused, also when the same list added it just before.
#[test]
fn enable_fee_amount_fails_if_already_initialized() {
    let store = base();
    assert_eq!(
        refused(&store, &Change::AddFeeTier(tier(500, 1))),
        ActionError::TierExists { pips: 500 }
    );
    let mut overlay = Overlay::new(&store);
    let change = Change::AddFeeTier(tier(100, 1));
    apply_change(&mut overlay, &change, EventId(5)).unwrap();
    assert_eq!(
        apply_change(&mut overlay, &Change::AddFeeTier(tier(100, 2)), EventId(6)),
        Err(ActionError::TierExists { pips: 100 })
    );
}

/// Uniswap v3 UniswapV3Factory `#enableFeeAmount` "emits an event": the new tier is stored
/// last and its event names the fee and the spacing.
#[test]
fn enable_fee_amount_emits_an_event() {
    let mut store = base();
    let kind = commit(&mut store, &Change::AddFeeTier(tier(100, 1)), 4).unwrap();
    assert_eq!(
        kind,
        EventKind::FeeTierAdded {
            fee: fee(100),
            tick_spacing: spacing(1),
        }
    );
    assert_eq!(
        store.config().fee_tiers,
        vec![tier(500, 10), tier(3_000, 60), tier(100, 1)]
    );
    assert_eq!(store.config().fee_tier(100), Some(tier(100, 1)));
}

#[test]
fn a_new_tier_charges_1_to_100_000_pips() {
    let store = base();
    for pips in [0, MAX_TIER_FEE_PIPS + 1, 999_999] {
        assert_eq!(
            refused(&store, &Change::AddFeeTier(tier(pips, 1))),
            ActionError::TierFeeOutOfRange { pips }
        );
    }
    for pips in [1, MAX_TIER_FEE_PIPS] {
        commit(&mut base(), &Change::AddFeeTier(tier(pips, 16_383)), 4).unwrap();
    }
}

#[test]
fn limits_guardians_and_switches_are_written_as_given() {
    let mut store = base();
    let limits = Limits {
        max_swap_steps: 7,
        settle_batch: 3,
        ..Limits::default()
    };
    assert_eq!(
        commit(&mut store, &Change::SetLimits(limits), 1),
        Ok(EventKind::LimitsSet { limits })
    );
    assert_eq!(store.config().limits, limits);

    let guardians = vec![
        Principal::from_slice(&[0x47, 2]),
        Principal::from_slice(&[0x47, 3]),
    ];
    assert_eq!(
        commit(&mut store, &Change::SetGuardians(guardians.clone()), 2),
        Ok(EventKind::GuardiansChanged {
            guardians: guardians.clone()
        })
    );
    assert_eq!(store.config().guardians, guardians);
    assert_eq!(
        commit(&mut store, &Change::SetGuardians(Vec::new()), 3),
        Ok(EventKind::GuardiansChanged {
            guardians: Vec::new()
        })
    );
    assert_eq!(store.config().guardians, Vec::<Principal>::new());

    let paused = PauseState {
        swaps: true,
        withdrawals: true,
        ..PauseState::default()
    };
    for by in [PauseBy::Sns, PauseBy::Guardian] {
        let mut store = base();
        assert_eq!(
            commit(&mut store, &Change::SetPaused { paused, by }, 4),
            Ok(EventKind::PauseChanged { by, paused })
        );
        assert_eq!(store.config().paused, paused);
    }
}

/// A change of the config that writes only what it holds is refused and writes nothing: the
/// same limits, divisor or switches, or the same guardians in any order.
#[test]
fn a_change_of_the_config_that_changes_nothing_is_refused() {
    let mut store = base();
    let guardians = vec![
        Principal::from_slice(&[0x47, 2]),
        Principal::from_slice(&[0x47, 3]),
    ];
    commit(&mut store, &Change::SetGuardians(guardians.clone()), 1).unwrap();
    let config = store.config();
    let unchanged = [
        Change::SetLimits(config.limits),
        Change::SetProtocolFee {
            divisor: config.protocol_fee_divisor,
        },
        Change::SetPaused {
            paused: config.paused,
            by: PauseBy::Sns,
        },
        Change::SetGuardians(guardians.iter().rev().copied().collect()),
    ];
    for change in unchanged {
        assert_eq!(refused(&store, &change), ActionError::ChangesNothing);
    }
}

#[test]
fn the_protocol_fee_is_off_or_a_quarter_to_a_tenth() {
    for divisor in [0, 4, 5, 6, 7, 8, 9, 10] {
        // The base has the fee off; turning it off again would change nothing.
        let mut store = base();
        if divisor == 0 {
            commit(&mut store, &Change::SetProtocolFee { divisor: 4 }, 1).unwrap();
        }
        assert_eq!(
            commit(&mut store, &Change::SetProtocolFee { divisor }, 2),
            Ok(EventKind::ProtocolFeeSet { divisor })
        );
        assert_eq!(store.config().protocol_fee_divisor, divisor);
    }
    for divisor in [1, 2, 3, 11, 255] {
        assert_eq!(
            refused(&base(), &Change::SetProtocolFee { divisor }),
            ActionError::ProtocolFeeDivisor { divisor }
        );
    }
}

#[test]
fn a_pause_update_sets_only_its_switches() {
    let running = PauseState::default();
    assert_eq!(
        PauseUpdate::default().apply(running),
        Err(ActionError::NoSwitchSet)
    );
    let update = PauseUpdate {
        swaps: Some(true),
        deposits: Some(false),
        ..PauseUpdate::default()
    };
    let before = PauseState {
        deposits: true,
        withdrawals: true,
        ..running
    };
    assert_eq!(
        update.apply(before),
        Ok(PauseState {
            swaps: true,
            deposits: false,
            withdrawals: true,
            ..running
        })
    );
    let all = PauseUpdate {
        swaps: Some(true),
        add_liquidity: Some(true),
        remove_liquidity: Some(true),
        deposits: Some(true),
        withdrawals: Some(true),
    };
    assert_eq!(
        all.switches().map(|(switch, _)| switch),
        [
            PauseSwitch::Swaps,
            PauseSwitch::AddLiquidity,
            PauseSwitch::RemoveLiquidity,
            PauseSwitch::Deposits,
            PauseSwitch::Withdrawals,
        ]
    );
    let paused = all.apply(running).unwrap();
    for (switch, _) in all.switches() {
        assert!(paused.is_paused(switch));
    }
}

#[test]
fn a_token_pause_records_who_paused_and_a_resume_clears_it() {
    let bys = [
        TokenPauseBy::Sns,
        TokenPauseBy::Guardian,
        TokenPauseBy::Dex {
            transfer: TransferId(4),
        },
    ];
    for by in bys {
        let mut store = base();
        let pause = Change::SetTokenPaused {
            token: TokenId(1),
            paused: true,
            by,
        };
        assert_eq!(
            commit(&mut store, &pause, 1),
            Ok(EventKind::TokenPauseChanged {
                token: TokenId(1),
                paused: true,
                by
            })
        );
        let row = store.token(TokenId(1)).unwrap();
        assert!(row.paused);
        assert_eq!(row.paused_by, Some(by));
        // The other token keeps running.
        assert!(!store.token(TokenId(0)).unwrap().paused);
        assert_eq!(
            refused(&store, &pause),
            ActionError::TokenPauseUnchanged { paused: true }
        );
        let resume = Change::SetTokenPaused {
            token: TokenId(1),
            paused: false,
            by: TokenPauseBy::Sns,
        };
        commit(&mut store, &resume, 2).unwrap();
        assert_eq!(store.token(TokenId(1)), Some(token_info(ledger(2))));
        assert_eq!(
            refused(&store, &resume),
            ActionError::TokenPauseUnchanged { paused: false }
        );
    }
}

#[test]
fn a_fee_update_is_written_even_when_unchanged() {
    let mut store = base();
    // 10 is the fee the DEX has: the event is written all the same.
    for (fee, old_fee, by) in [
        (10, 10, TokenFeeBy::Sns),
        (25, 10, TokenFeeBy::Dex),
        (u128::MAX, 25, TokenFeeBy::Sns),
    ] {
        let change = Change::UpdateTokenFee {
            token: TokenId(1),
            fee,
            by,
        };
        assert_eq!(
            commit(&mut store, &change, 1),
            Ok(EventKind::TokenFeeUpdated {
                token: TokenId(1),
                old_fee,
                new_fee: fee,
                by
            })
        );
        assert_eq!(store.token(TokenId(1)).unwrap().fee, fee);
    }
}

#[test]
fn a_change_of_a_token_without_a_row_is_refused() {
    let store = base();
    let missing = TokenId(5);
    for change in [
        Change::SetTokenPaused {
            token: missing,
            paused: true,
            by: TokenPauseBy::Sns,
        },
        Change::UpdateTokenFee {
            token: missing,
            fee: 1,
            by: TokenFeeBy::Sns,
        },
    ] {
        assert_eq!(refused(&store, &change), ActionError::UnknownToken(missing));
    }
    let mut overlay = Overlay::new(&store);
    assert_eq!(
        take_protocol_fees(&mut overlay, missing, None, &minter(), &DEX),
        Err(ActionError::UnknownToken(missing))
    );
}

#[test]
fn approved_tokens_are_found_by_ledger() {
    let store = base();
    assert_eq!(
        approved_token(&store, &ledger(2)),
        Ok((TokenId(1), token_info(ledger(2))))
    );
    assert_eq!(
        approved_token(&store, &ledger(4)),
        Err(ActionError::NotApproved { ledger: ledger(4) })
    );
}

#[test]
fn a_guardian_pauses_only_what_runs() {
    let mut store = base();
    store.write_config(Config {
        paused: PauseState {
            deposits: true,
            ..PauseState::default()
        },
        ..store.config()
    });
    store.write_token(
        TokenId(0),
        store
            .token(TokenId(0))
            .unwrap()
            .with_pause(Some(TokenPauseBy::Sns)),
    );
    let targets = [
        PauseTarget::Token(ledger(2)),
        PauseTarget::Switch(PauseSwitch::Deposits),
        PauseTarget::Switch(PauseSwitch::Swaps),
        PauseTarget::Token(ledger(1)),
        PauseTarget::Token(ledger(2)),
        PauseTarget::Switch(PauseSwitch::Swaps),
    ];
    let changes = guardian_changes(&store, &targets).unwrap();
    assert_eq!(
        changes,
        vec![
            Change::SetPaused {
                paused: PauseState {
                    swaps: true,
                    deposits: true,
                    ..PauseState::default()
                },
                by: PauseBy::Guardian,
            },
            Change::SetTokenPaused {
                token: TokenId(1),
                paused: true,
                by: TokenPauseBy::Guardian,
            },
        ]
    );
    for (change, event) in changes.iter().zip(1..) {
        commit(&mut store, change, event).unwrap();
    }
    // Everything it names is paused now, so the same request changes nothing.
    assert_eq!(guardian_changes(&store, &targets), Ok(Vec::new()));
    assert_eq!(
        store.token(TokenId(0)).unwrap().paused_by,
        Some(TokenPauseBy::Sns)
    );
    assert_eq!(
        store.token(TokenId(1)).unwrap().paused_by,
        Some(TokenPauseBy::Guardian)
    );
}

#[test]
fn a_guardian_pause_naming_an_unknown_ledger_changes_nothing() {
    let store = base();
    let targets = [
        PauseTarget::Switch(PauseSwitch::Swaps),
        PauseTarget::Token(ledger(4)),
    ];
    assert_eq!(
        guardian_changes(&store, &targets),
        Err(UnapprovedLedger(ledger(4)))
    );
    assert_eq!(guardian_changes(&store, &[]), Ok(Vec::new()));
}

/// Collects protocol fees of token 0 from `store` and returns what the overlay wrote.
fn collect(
    store: &MemStore,
    amount: Option<u128>,
    to: &Account,
) -> Result<(WithdrawalAmounts, u128), ActionError> {
    let mut overlay = Overlay::new(store);
    let amounts = take_protocol_fees(&mut overlay, TokenId(0), amount, to, &DEX)?;
    Ok((amounts, overlay.protocol_fees(TokenId(0))))
}

fn someone() -> Account {
    Account::new(Principal::from_slice(&[0x55, 1]), Some([7; 32]))
}

#[test]
fn collecting_protocol_fees_takes_amount_and_fee() {
    let store = base();
    assert_eq!(
        collect(&store, Some(990), &someone()),
        Ok((
            WithdrawalAmounts {
                amount: 990,
                fee: 10
            },
            0
        ))
    );
    assert_eq!(
        collect(&store, Some(1), &someone()),
        Ok((WithdrawalAmounts { amount: 1, fee: 10 }, 989))
    );
    // No amount takes all: what lands is the fees less the fee.
    assert_eq!(
        collect(&store, None, &someone()),
        Ok((
            WithdrawalAmounts {
                amount: 990,
                fee: 10
            },
            0
        ))
    );
}

#[test]
fn collecting_more_than_the_fees_can_pay_is_refused() {
    let store = base();
    assert_eq!(
        collect(&store, Some(991), &someone()),
        Err(ActionError::Overlay(
            OverlayError::InsufficientProtocolFees {
                token: TokenId(0),
                fees: 1_000,
                required: 1_001,
            }
        ))
    );
    assert_eq!(
        collect(&store, Some(0), &someone()),
        Err(ActionError::AmountZero)
    );
    assert_eq!(
        collect(&store, Some(u128::MAX), &someone()),
        Err(ActionError::AmountTooLarge)
    );
    for fees in [0, 5, 10] {
        let mut store = base();
        store.write_protocol_fees(TokenId(0), fees);
        assert_eq!(
            collect(&store, None, &someone()),
            Err(ActionError::NothingToCollect { fees, fee: 10 })
        );
    }
    let mut store = base();
    store.write_protocol_fees(TokenId(0), 11);
    assert_eq!(
        collect(&store, None, &someone()),
        Ok((WithdrawalAmounts { amount: 1, fee: 10 }, 0))
    );
}

#[test]
fn collecting_protocol_fees_respects_pauses_and_recipients() {
    let mut paused = base();
    paused.write_config(Config {
        paused: PauseState {
            withdrawals: true,
            ..PauseState::default()
        },
        ..paused.config()
    });
    assert_eq!(
        collect(&paused, None, &someone()),
        Err(ActionError::WithdrawalsPaused)
    );
    let mut token_paused = base();
    let row = token_paused.token(TokenId(0)).unwrap();
    token_paused.write_token(TokenId(0), row.with_pause(Some(TokenPauseBy::Guardian)));
    assert_eq!(
        collect(&token_paused, None, &someone()),
        Err(ActionError::TokenPaused)
    );
    let store = base();
    for (to, error) in [
        (
            Account::new(Principal::anonymous(), None),
            RecipientError::Anonymous,
        ),
        (Account::new(DEX, Some([1; 32])), RecipientError::Dex),
        (minter(), RecipientError::MintingAccount),
    ] {
        assert_eq!(
            collect(&store, None, &to),
            Err(ActionError::RecipientNotAllowed(error))
        );
    }
}

/// The ways one change of the property test is made.
#[derive(Clone, Debug)]
enum Pick {
    Approve(u8),
    Tier(u32),
    Divisor(u8),
    Pause(bool, bool),
    Token(u8, bool),
    Fee(u8, u16),
    Guardians(u8),
}

fn pick() -> impl Strategy<Value = Pick> {
    prop_oneof![
        (1u8..=5).prop_map(Pick::Approve),
        prop_oneof![Just(100u32), Just(500), Just(2_000), Just(0)].prop_map(Pick::Tier),
        (0u8..=12).prop_map(Pick::Divisor),
        (any::<bool>(), any::<bool>()).prop_map(|(a, b)| Pick::Pause(a, b)),
        (0u8..=3, any::<bool>()).prop_map(|(t, p)| Pick::Token(t, p)),
        (0u8..=3, any::<u16>()).prop_map(|(t, f)| Pick::Fee(t, f)),
        (0u8..=3).prop_map(Pick::Guardians),
    ]
}

fn change_of(pick: &Pick) -> Change {
    match pick {
        Pick::Approve(index) => approve(ledger(*index), facts()),
        Pick::Tier(pips) => Change::AddFeeTier(tier(*pips, 1)),
        Pick::Divisor(divisor) => Change::SetProtocolFee { divisor: *divisor },
        Pick::Pause(swaps, deposits) => Change::SetPaused {
            paused: PauseState {
                swaps: *swaps,
                deposits: *deposits,
                ..PauseState::default()
            },
            by: PauseBy::Sns,
        },
        Pick::Token(token, paused) => Change::SetTokenPaused {
            token: TokenId(u32::from(*token)),
            paused: *paused,
            by: TokenPauseBy::Sns,
        },
        Pick::Fee(token, fee) => Change::UpdateTokenFee {
            token: TokenId(u32::from(*token)),
            fee: u128::from(*fee),
            by: TokenFeeBy::Sns,
        },
        Pick::Guardians(count) => Change::SetGuardians(
            (0..*count)
                .map(|n| Principal::from_slice(&[0x47, n]))
                .collect(),
        ),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// What an executor commits is what the validator showed: a list of changes applied to
    /// one scratch overlay refuses at the same change, with the same events, as the same list
    /// committed change by change, and leaves the same state.
    #[test]
    fn one_overlay_and_change_by_change_agree(picks in prop::collection::vec(pick(), 0..20)) {
        let changes: Vec<Change> = picks.iter().map(change_of).collect();
        let store = base();
        let mut overlay = Overlay::new(&store);
        let mut planned = Vec::new();
        for (change, event) in changes.iter().zip(0u64..) {
            match apply_change(&mut overlay, change, EventId(event)) {
                Ok(kind) => planned.push(Ok(kind)),
                Err(error) => {
                    planned.push(Err(error));
                    break;
                }
            }
        }
        let scratch = overlay.into_changes();
        let mut committed = base();
        let mut results = Vec::new();
        for (change, event) in changes.iter().zip(0u64..) {
            let result = commit(&mut committed, change, event);
            let failed = result.is_err();
            results.push(result);
            if failed {
                break;
            }
        }
        prop_assert_eq!(&planned, &results);
        if planned.iter().all(Result::is_ok) {
            let mut once = base();
            apply(&mut once, &scratch).unwrap();
            prop_assert_eq!(view(&once), view(&committed));
        }
    }
}
