use candid::{Int, Nat};
use swapic_dex_api_canister::{OpenTransferStatus, TransferOwner};
use swapic_dex_core::events::{self, EventKind, PauseBy};
use swapic_dex_core::replay::{ChainError, RerunFailure, StateDiff};
use swapic_dex_core::store::{ApplyError, Changes, Store};
use swapic_dex_core::types::{BuildVersion, EventId, PoolId, PositionId, TokenId, TransferId};

use super::*;
use crate::hash::Hash256;
use crate::log::LogFailure;
use crate::source::SourceError;
use crate::testkit::{self, account, ledger, user, FakeDex, FakeSource};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn outcome_with(source: &FakeSource, options: &VerifyOptions) -> VerifyOutcome {
    run(verify(source, options, &testkit::pins())).unwrap()
}

fn outcome(source: &FakeSource) -> VerifyOutcome {
    outcome_with(source, &VerifyOptions::default())
}

fn differences(source: &FakeSource) -> Vec<Difference> {
    let outcome = outcome(source);
    assert!(!outcome.passed());
    assert_eq!(outcome.lines().last().unwrap(), "result: FAILED");
    outcome.differences
}

fn difference(object: impl Into<String>, field: &str, rebuilt: &str, live: &str) -> Difference {
    Difference {
        object: object.into(),
        field: field.to_owned(),
        rebuilt: rebuilt.to_owned(),
        live: live.to_owned(),
    }
}

/// The session, with an open withdrawal of user 2 (transfer 1) and a deposit of user 3
/// whose answer was lost (transfer 2).
fn open_session() -> FakeSource {
    let mut dex = FakeDex::session();
    dex.withdraw(TokenId(1), account(2, None), 1_000, 10);
    dex.deposit_lost(TokenId(0), account(3, None), 500);
    FakeSource::new(dex)
}

#[test]
fn a_clean_session_passes() {
    let source = FakeSource::session();
    let outcome = outcome(&source);
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    assert!(outcome.passed());
    assert_eq!(outcome.log.events, events);
    assert_eq!(outcome.log.tip, Hash256(source.dex.borrow().tip));
    assert_eq!(outcome.rerun.events, usize::try_from(events).unwrap());
    // The deposits, the pool and the position run again.
    assert_eq!(outcome.rerun.rerun, 6);
    assert!(outcome.rerun.divergences.is_empty());
    assert!(outcome.broken_invariants.is_empty());
    assert!(outcome.differences.is_empty());
    assert_eq!(
        outcome.compared,
        Compared {
            tokens: 2,
            pools: 1,
            ticks: 2,
            positions: 1,
            owners: 5,
            transfers: 0
        }
    );
    assert_eq!(
        outcome.lines(),
        vec![
            format!(
                "event log: {events} events, tip {}, certified by the IC (mainnet root key, built in) and chained from the first event",
                outcome.log.tip
            ),
            format!(
                "module hash: {}; the code was not checked against an expected hash (--expect-module-hash)",
                testkit::dex_hash()
            ),
            format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {events}:{}",
                outcome.log.tip
            ),
            format!("rerun: 6 of {events} events run again, 0 divergences"),
            "invariants: none broken".to_owned(),
            "compared with the live queries, each answered by one node and not certified: the config, 2 tokens, 1 pools, 2 ticks, 1 positions, the balances of 5 owners, 0 open transfers: 0 differences".to_owned(),
            "result: ok".to_owned(),
        ]
    );
}

#[test]
fn open_transfers_are_compared_and_pass() {
    let source = open_session();
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.compared.transfers, 2);
    assert_eq!(outcome.compared.owners, 6);
    assert!(source.called("get_transfer"));
}

#[test]
fn a_changed_block_fails_the_log() {
    let source = FakeSource::session();
    let mut event = events::decode(&source.dex.borrow().blocks[4]).unwrap();
    event.time += 1;
    let changed = events::encode(&event).unwrap();
    source.edits.borrow_mut().event_page = Some(Box::new(move |page| {
        let start = page.start;
        for (block, number) in page.blocks.iter_mut().zip(start..) {
            if number == 4 {
                *block = changed.clone();
            }
        }
    }));
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(
        error,
        CommandError::Log(LogFailure::Chain(ChainError::BrokenLink { index: 5 }))
    );
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn certified_data_other_than_the_tip_fails_the_log() {
    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(vec![0; 32]);
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert!(matches!(
        error,
        CommandError::Log(LogFailure::NotCertified { .. })
    ));
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn a_config_field_that_differs_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().config = Some(Box::new(|view| {
        view.commit_hash = "evil".to_owned();
        view.paused.withdrawals = true;
    }));
    assert_eq!(
        differences(&source),
        vec![
            difference("config", "commit_hash", "\"abc123\"", "\"evil\""),
            difference("config", "paused.withdrawals", "false", "true"),
        ]
    );
}

#[test]
fn a_config_count_that_differs_is_named() {
    let source = open_session();
    source.edits.borrow_mut().config = Some(Box::new(|view| {
        view.event_count += 1;
        view.open_transfers = 0;
        view.limits.settle_batch = 1;
        view.fee_tiers[0].tick_spacing = 10;
    }));
    let events = source.dex.borrow().blocks.len();
    assert_eq!(
        differences(&source),
        vec![
            difference("config", "fee_tiers", "[3000/60]", "[3000/10]"),
            difference("config", "limits.settle_batch", "20", "1"),
            difference(
                "config",
                "event_count",
                &events.to_string(),
                &(events + 1).to_string()
            ),
            difference("config", "open_transfers", "2", "0"),
        ]
    );
}

#[test]
fn a_token_field_that_differs_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        for view in page.iter_mut().filter(|view| view.ledger == ledger(2)) {
            view.protocol_fees = Nat::from(1_u8);
            view.ledger_controllers.clear();
        }
    }));
    let object = format!("token {}", ledger(2));
    assert_eq!(
        differences(&source),
        vec![
            difference(&object, "protocol_fees", "0", "1"),
            difference(
                &object,
                "ledger_controllers",
                &format!("[{}]", user(0xC2)),
                "[]"
            ),
        ]
    );
}

#[test]
fn a_missing_token_row_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        page.retain(|view| view.ledger != ledger(2));
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("token {}", ledger(2)),
            "row",
            "present",
            "absent"
        )]
    );
}

#[test]
fn an_extra_token_row_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        if let Some(first) = page.first().cloned() {
            if first.ledger == ledger(1) {
                page.push(swapic_dex_api_canister::TokenView {
                    ledger: ledger(9),
                    ..first
                });
            }
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("token {}", ledger(9)),
            "row",
            "absent",
            "present"
        )]
    );
}

#[test]
fn a_listing_that_repeats_a_row_stops_and_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        if let Some(first) = page.first().cloned() {
            page.push(first);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            "get_tokens listing",
            "rows",
            "each row once",
            "a row comes twice, so the listing stopped there"
        )]
    );
}

#[test]
fn a_tick_field_that_differs_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().ticks = Some(Box::new(|page| {
        for view in page.iter_mut().filter(|view| view.tick == -60) {
            view.liquidity_net = Int::from(0);
        }
    }));
    let rebuilt = source
        .dex
        .borrow()
        .live
        .scan_ticks()
        .into_iter()
        .find(|(_, tick, _)| *tick == -60)
        .unwrap()
        .2
        .liquidity_net;
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("tick -60 of pool 0 ({} {} 3000)", ledger(1), ledger(2)),
            "liquidity_net",
            &rebuilt.to_string(),
            "0"
        )]
    );
}

#[test]
fn a_pool_whose_token_has_no_row_is_named() {
    let mut dex = FakeDex::session();
    let pool = dex.live.pool(PoolId(0)).unwrap();
    let position = dex.live.position(PositionId(0)).unwrap();
    dex.commit(testkit::governance(), |ov, _| {
        let token = ov.alloc_token_id().unwrap();
        let id = ov.alloc_pool_id().unwrap();
        ov.set_pool(
            id,
            swapic_dex_core::types::PoolState {
                token1: token,
                liquidity: 0,
                reserve0: 0,
                reserve1: 0,
                ..pool
            },
        );
        let in_it = ov.alloc_position_id().unwrap();
        ov.set_position(
            in_it,
            Some(swapic_dex_core::types::PositionState {
                pool: id,
                liquidity: 0,
                ..position
            }),
        );
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert_eq!(
        outcome.differences,
        vec![
            difference(
                "pool 1",
                "tokens",
                "token ids 0 and 2, one without a row",
                "not asked"
            ),
            difference(
                "position 1",
                "fields",
                "could not compute its pool's key: a token of pool 1 has no row",
                "not compared"
            ),
        ]
    );
    // Neither the pool nor its position counts as compared.
    assert_eq!(outcome.compared.pools, 1);
    assert_eq!(outcome.compared.ticks, 2);
    assert_eq!(outcome.compared.positions, 1);
}

#[test]
fn a_position_whose_fields_cannot_be_computed_is_named() {
    let mut dex = FakeDex::session();
    let position = dex.live.position(PositionId(0)).unwrap();
    dex.commit(testkit::governance(), |ov, _| {
        let id = ov.alloc_position_id().unwrap();
        ov.set_position(
            id,
            Some(swapic_dex_core::types::PositionState {
                tick_lower: -900_000,
                liquidity: 0,
                ..position
            }),
        );
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    let [difference] = outcome.differences.as_slice() else {
        panic!("not one difference: {:?}", outcome.differences);
    };
    assert_eq!(
        (difference.object.as_str(), difference.field.as_str()),
        ("position 1", "fields")
    );
    assert!(
        difference
            .rebuilt
            .starts_with("could not compute its amounts: tick -900000: "),
        "{}",
        difference.rebuilt
    );
    assert_eq!(difference.live, "not compared");
    assert_eq!(outcome.compared.positions, 1);
    assert!(outcome
        .lines()
        .contains(&format!("difference: {difference}")));
}

/// The key of the session's pool, as text.
fn pool_key() -> String {
    format!("{} {} 3000", ledger(1), ledger(2))
}

#[test]
fn a_listed_pool_that_differs_is_named() {
    let source = FakeSource::session();
    let rebuilt = source.dex.borrow().live.pool(PoolId(0)).unwrap().reserve0;
    source.edits.borrow_mut().pools = Some(Box::new(|page| {
        for view in page.iter_mut() {
            view.reserve0 = Nat::from(0_u8);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference("pool 0", "reserve0", &rebuilt.to_string(), "0")]
    );
    assert!(source.called("get_pools"));
}

#[test]
fn a_pool_asked_by_key_that_differs_is_named() {
    let source = FakeSource::session();
    let rebuilt = source.dex.borrow().live.pool(PoolId(0)).unwrap().liquidity;
    source.edits.borrow_mut().pool = Some(Box::new(|view| {
        if let Some(view) = view {
            view.liquidity = Nat::from(1_u8);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("get_pool {}", pool_key()),
            "liquidity",
            &rebuilt.to_string(),
            "1"
        )]
    );
}

#[test]
fn a_pool_listed_twice_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().pools = Some(Box::new(|page| {
        if let Some(first) = page.first().cloned() {
            page.push(first);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            "get_pools listing",
            "rows",
            "each row once",
            "a row comes twice, so the listing stopped there"
        )]
    );
}

#[test]
fn a_pool_only_the_live_listing_has_is_named_in_both_reads() {
    let source = FakeSource::session();
    let mut extra = run(source.pool(swapic_dex_api_canister::PoolKey {
        token0: ledger(1),
        token1: ledger(2),
        fee: 3_000,
    }))
    .unwrap()
    .unwrap();
    extra.pool_id = 1;
    extra.pool.fee = 500;
    let listed = extra.clone();
    source.edits.borrow_mut().pools = Some(Box::new(move |page| {
        if page.first().is_some_and(|view| view.pool_id == 0) {
            page.push(listed.clone());
        }
    }));
    source.edits.borrow_mut().pool = Some(Box::new(move |view| {
        if view.is_none() {
            *view = Some(extra.clone());
        }
    }));
    assert_eq!(
        differences(&source),
        vec![
            difference("pool 1", "row", "absent", "present"),
            difference(
                format!("get_pool {} {} 500", ledger(1), ledger(2)),
                "row",
                "absent",
                "present"
            ),
        ]
    );
}

#[test]
fn a_listed_position_that_differs_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().positions = Some(Box::new(|_, page| {
        for view in page.iter_mut() {
            view.tokens_owed0 = Nat::from(5_u8);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("position 0 of {}", user(1)),
            "tokens_owed0",
            "0",
            "5"
        )]
    );
    assert!(source.called("get_positions"));
}

#[test]
fn a_position_asked_by_number_that_differs_is_named() {
    let source = FakeSource::session();
    let rebuilt = run(source.position(0)).unwrap().unwrap().amount0;
    source.edits.borrow_mut().position = Some(Box::new(|view| {
        if let Some(view) = view {
            view.amount0 = Nat::from(1_u8);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            "get_position 0",
            "amount0",
            &crate::render::nat(&rebuilt),
            "1"
        )]
    );
}

#[test]
fn a_position_number_the_log_never_gave_is_named() {
    // The next number: a position the DEX opened without an event would have it.
    let source = FakeSource::session();
    let mut extra = run(source.position(0)).unwrap().unwrap();
    extra.position_id = 1;
    source.edits.borrow_mut().position = Some(Box::new(move |view| {
        if view.is_none() {
            *view = Some(extra.clone());
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference("get_position 1", "row", "absent", "present")]
    );
}

#[test]
fn a_closed_position_still_listed_is_named() {
    // The log names the owner of a closed position, so its listing is asked too.
    let owner = account(2, Some(4));
    let mut dex = FakeDex::session();
    dex.deposit(TokenId(0), owner, 1_000);
    dex.deposit(TokenId(1), owner, 1_000);
    dex.open_position(owner, PoolId(0), 1_000, 1_000);
    let source = FakeSource::new(dex);
    let row = run(source.position(1)).unwrap().unwrap();
    source.dex.borrow_mut().close_position(PositionId(1));
    source.edits.borrow_mut().positions = Some(Box::new(move |args, page| {
        if args.owner == testkit::wire_account(&owner) && args.start_after.is_none() {
            page.push(row.clone());
        }
    }));
    let name = crate::render::core_account(&owner);
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("position 1 of {name}"),
            "row",
            "absent",
            "present"
        )]
    );
}

#[test]
fn a_positions_listing_past_its_cap_stops_and_is_named() {
    let source = FakeSource::session();
    let next = std::cell::Cell::new(10_u64);
    let template = std::cell::RefCell::new(None);
    source.edits.borrow_mut().positions = Some(Box::new(move |_, page| {
        if template.borrow().is_none() {
            *template.borrow_mut() = page.first().cloned();
        }
        if next.get() < 100 {
            let mut row: swapic_dex_api_canister::PositionView = template.borrow().clone().unwrap();
            row.position_id = next.get();
            next.set(next.get() + 1);
            *page = vec![row];
        }
    }));
    let differences = differences(&source);
    assert!(
        differences.contains(&difference(
            format!("get_positions of {} listing", user(1)),
            "rows",
            "1 rows",
            "more than 3 rows (1 rebuilt rows plus max_page_size 2), so the listing stopped there"
        )),
        "{differences:?}"
    );
}

#[test]
fn a_balance_that_differs_is_named() {
    let source = FakeSource::session();
    source.edits.borrow_mut().balances = Some(Box::new(|page| {
        for view in page.iter_mut() {
            if view.account.owner == user(1) && view.account.subaccount.is_some() {
                view.amount = Nat::from(1_u8);
            }
        }
    }));
    let owner = format!("{}.{}", user(1), "07".repeat(32));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("balance of {owner} in {}", ledger(1)),
            "amount",
            "2990",
            "1"
        )]
    );
}

#[test]
fn a_listed_transfer_that_differs_is_named() {
    let source = open_session();
    source.edits.borrow_mut().transfers = Some(Box::new(|args, page| {
        if args.owner.is_none() {
            for view in page.iter_mut().filter(|view| view.id == 1) {
                view.amount = Nat::from(999_u32);
            }
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference("transfer 1", "amount", "1000", "999")]
    );
}

#[test]
fn a_transfer_asked_by_id_that_differs_is_named() {
    let source = open_session();
    source.edits.borrow_mut().transfer = Some(Box::new(|view| {
        if let Some(view) = view.as_mut().filter(|view| view.id == 2) {
            view.status = OpenTransferStatus::Stuck { since: 5 };
            view.last_error = None;
        }
    }));
    let since = match source
        .dex
        .borrow()
        .live
        .transfer(TransferId(2))
        .unwrap()
        .state
    {
        swapic_dex_core::journal::TransferState::Unknown { since } => since,
        other => panic!("the lost deposit is {other:?}"),
    };
    assert_eq!(
        differences(&source),
        vec![
            difference(
                "get_transfer 2",
                "status",
                &format!("Pending since {since}"),
                "Stuck since 5"
            ),
            difference("get_transfer 2", "last_error", "\"SysUnknown\"", "none"),
        ]
    );
}

#[test]
fn a_transfer_missing_by_id_is_named() {
    let source = open_session();
    source.edits.borrow_mut().transfer = Some(Box::new(|view| {
        if view.as_ref().is_some_and(|view| view.id == 1) {
            *view = None;
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference("get_transfer 1", "row", "present", "absent")]
    );
}

#[test]
fn a_transfer_only_the_live_dex_has_is_named_in_both_reads() {
    let source = open_session();
    let extra = run(source.transfer(1)).unwrap().unwrap();
    let listed = extra.clone();
    source.edits.borrow_mut().transfers = Some(Box::new(move |args, page| {
        if args.owner.is_none() && args.start_after.is_none() {
            page.push(swapic_dex_api_canister::TransferView {
                id: 7,
                ..listed.clone()
            });
        }
    }));
    source.edits.borrow_mut().transfer = Some(Box::new(move |view| {
        if view.is_none() {
            *view = Some(swapic_dex_api_canister::TransferView {
                id: 7,
                ..extra.clone()
            });
        }
    }));
    assert_eq!(
        differences(&source),
        vec![
            difference("transfer 7", "row", "absent", "present"),
            difference("get_transfer 7", "row", "absent", "present"),
        ]
    );
}

#[test]
fn an_owner_listing_that_differs_is_named() {
    let source = open_session();
    source.edits.borrow_mut().transfers = Some(Box::new(|args, page| {
        if args.owner == Some(user(2)) {
            page.clear();
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("transfers of {}", user(2)),
            "ids",
            "[1]",
            "[]"
        )]
    );
}

#[test]
fn a_protocol_transfer_has_no_owner_listing() {
    let source = open_session();
    source.edits.borrow_mut().transfers = Some(Box::new(|args, page| {
        for view in page.iter_mut() {
            if args.owner.is_none() && view.id == 1 {
                view.owner = TransferOwner::Protocol;
            }
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            "transfer 1",
            "owner",
            &user(2).to_text(),
            "protocol"
        )]
    );
}

#[test]
fn a_rerun_that_diverges_fails() {
    let mut dex = FakeDex::session();
    dex.deposit_one_unit_too_many(TokenId(0), account(4, None), 100);
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert!(outcome.differences.is_empty());
    assert_eq!(outcome.rerun.divergences.len(), 1);
    let event = source.dex.borrow().blocks.len() - 1;
    assert!(
        outcome.rerun.divergences[0].starts_with(&format!("event {event}: the state differs: "))
    );
    assert!(outcome
        .lines()
        .contains(&format!("divergence: {}", outcome.rerun.divergences[0])));
}

#[test]
fn a_broken_invariant_fails() {
    let mut dex = FakeDex::session();
    dex.commit(testkit::governance(), |ov, _| {
        let mut pool = ov.pool(PoolId(0)).unwrap();
        pool.liquidity += 1;
        ov.set_pool(PoolId(0), pool);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(!outcome.passed());
    assert!(outcome.differences.is_empty());
    assert_eq!(outcome.broken_invariants.len(), 1);
    assert!(outcome.broken_invariants[0].starts_with("ActiveLiquidity"));
    let lines = outcome.lines();
    assert!(!lines.contains(&"invariants: none broken".to_owned()));
    assert!(lines.contains(&format!(
        "broken invariant: {}",
        outcome.broken_invariants[0]
    )));
}

#[test]
fn events_that_do_not_apply_fail_the_rebuild() {
    let mut dex = FakeDex::session();
    let mut token = dex.live.token(TokenId(0)).unwrap();
    token.ledger = ledger(9);
    let event = events::Event {
        time: testkit::START,
        caller: testkit::governance(),
        kind: EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        },
        changes: Changes {
            tokens: vec![(TokenId(0), token)],
            ..Changes::default()
        },
        parent_hash: dex.tip,
    };
    // Stored without applying: the live DEX could not have applied it either.
    let bytes = events::encode(&event).unwrap();
    dex.tip = events::hash(&bytes);
    dex.blocks.push(bytes);
    let event_id = EventId(u64::try_from(dex.blocks.len() - 1).unwrap());
    let source = FakeSource::new(dex);
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(
        error,
        CommandError::Replay(replay::ReplayError::Apply {
            event: event_id,
            error: ApplyError::TokenLedgerChanged(TokenId(0))
        })
    );
    assert_eq!(error.exit_code(), 1);
}

/// The pins of a run that expects `module_hash` from a DEX that runs `dex_hash()`.
fn expecting(module_hash: Hash256) -> crate::pins::Pins {
    crate::pins::Pins {
        code: crate::pins::CodeCheck {
            found: Some(testkit::dex_hash()),
            expected: Some(module_hash),
        },
        tip: None,
    }
}

#[test]
fn the_module_hash_of_the_run_is_checked_and_named() {
    let source = FakeSource::session();
    let options = VerifyOptions::default();
    let outcome = run(verify(&source, &options, &expecting(testkit::dex_hash()))).unwrap();
    assert!(outcome.passed());
    assert_eq!(
        outcome.lines()[1],
        format!("module hash: {}, as expected", testkit::dex_hash())
    );
    // The run read the module hash before the command: verify reads no state tree.
    assert!(!source.called("read_state"));

    let outcome = run(verify(&source, &options, &expecting(testkit::hash(1)))).unwrap();
    assert!(!outcome.passed());
    assert!(outcome.differences.is_empty());
    assert_eq!(
        outcome.lines()[1],
        format!(
            "module hash: expected {}, the certified state tree has {}: FAILED",
            testkit::hash(1),
            testkit::dex_hash()
        )
    );
    assert_eq!(outcome.lines().last().unwrap(), "result: FAILED");
}

#[test]
fn a_pinned_history_that_was_rewritten_fails() {
    let earlier = FakeDex::session();
    let pin = crate::pins::TipPin {
        events: u64::try_from(earlier.blocks.len()).unwrap(),
        tip: Hash256(earlier.tip),
    };
    let pins = crate::pins::Pins {
        tip: Some(pin),
        ..testkit::pins()
    };
    // Another history from the same install, longer than the pinned one: its first deposit
    // is one unit more. Every check of its own passes; only the pin tells the two apart.
    let mut dex = FakeDex::installed();
    let a = dex.approve(1, swapic_dex_core::types::LedgerKind::Dfinity);
    let b = dex.approve(2, swapic_dex_core::types::LedgerKind::Other);
    dex.deposit(a, account(1, None), 1_000_001);
    while dex.blocks.len() <= earlier.blocks.len() {
        dex.deposit(b, account(1, None), 1_000);
    }
    let source = FakeSource::new(dex);
    let options = VerifyOptions::default();
    let outcome = run(verify(&source, &options, &pins)).unwrap();
    assert!(outcome.differences.is_empty(), "{:?}", outcome.differences);
    assert!(!outcome.passed());
    let line = &outcome.lines()[2];
    assert!(
        line.starts_with(&format!(
            "history: the first {} events chain to ",
            pin.events
        )),
        "{line}"
    );
    assert!(
        line.ends_with(": the history was rewritten: FAILED"),
        "{line}"
    );

    // The real history, grown since, passes the same pin.
    let mut grown = earlier;
    grown.deposit(TokenId(0), account(3, None), 5);
    let outcome = run(verify(&FakeSource::new(grown), &options, &pins)).unwrap();
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(
        outcome.lines()[2],
        format!(
            "history: the first {} events chain to {}, as in the earlier run: the log only grew since",
            pin.events, pin.tip
        )
    );
}

#[test]
fn the_install_argument_is_checked_when_given() {
    let source = FakeSource::session();
    let args = crate::init_arg::parse(&testkit::init_text(testkit::TEST_LIMITS)).unwrap();
    let mut options = VerifyOptions {
        expect_init: Some(args),
        ..VerifyOptions::default()
    };
    let outcome = outcome_with(&source, &options);
    assert!(outcome.passed());
    assert!(outcome.lines().contains(
        &"init argument: the config of the install event (event 0) matches it".to_owned()
    ));

    if let Some(args) = options.expect_init.as_mut() {
        args.guardians.clear();
    }
    let outcome = outcome_with(&source, &options);
    assert!(!outcome.passed());
    assert!(outcome.lines().contains(&format!(
        "init argument: guardians: argument [], installed [{}]: FAILED",
        testkit::guardian()
    )));
}

/// The install argument of the test install.
fn test_init_args() -> InitArgs {
    crate::init_arg::parse(&testkit::init_text(testkit::TEST_LIMITS)).unwrap()
}

fn init_lines(source: &FakeSource, args: InitArgs) -> (bool, Vec<String>) {
    let options = VerifyOptions {
        expect_init: Some(args),
        ..VerifyOptions::default()
    };
    let outcome = outcome_with(source, &options);
    let lines = outcome.init.as_ref().unwrap().lines();
    (outcome.passed(), lines)
}

#[test]
fn the_install_argument_still_passes_after_an_upgrade() {
    let mut dex = FakeDex::session();
    dex.upgrade(
        BuildVersion {
            major: 1,
            minor: 3,
            patch: 0,
        },
        "next",
    );
    let source = FakeSource::new(dex);
    assert_eq!(source.dex.borrow().live.config().version.minor, 3);
    let (passed, lines) = init_lines(&source, test_init_args());
    assert!(passed, "{lines:?}");
}

#[test]
fn a_later_config_that_matches_the_argument_does_not_hide_another_install() {
    // Installed with guardian(); governance later set the guardian the argument names.
    let expected = user(0x47);
    let mut dex = FakeDex::session();
    dex.set_guardians(vec![expected]);
    let source = FakeSource::new(dex);
    assert_eq!(source.dex.borrow().live.config().guardians, vec![expected]);
    let mut args = test_init_args();
    args.guardians = vec![expected];
    let (passed, lines) = init_lines(&source, args);
    assert!(!passed);
    assert_eq!(
        lines,
        vec![format!(
            "init argument: guardians: argument [{expected}], installed [{}]: FAILED",
            testkit::guardian()
        )]
    );
}

#[test]
fn a_log_that_does_not_open_with_the_install_fails_the_install_argument() {
    let mut dex = FakeDex {
        live: swapic_dex_core::store::MemStore::default(),
        blocks: Vec::new(),
        tip: events::GENESIS_PARENT,
    };
    dex.commit(testkit::governance(), |ov, _| {
        ov.set_config(testkit::config());
        EventKind::LimitsSet {
            limits: testkit::config().limits,
        }
    });
    let source = FakeSource::new(dex);
    let (passed, lines) = init_lines(&source, test_init_args());
    assert!(!passed);
    assert_eq!(
        lines,
        vec![
            "init argument: event 0: argument the install, installed not an install event: FAILED"
                .to_owned()
        ]
    );
}

#[test]
fn a_key_twice_in_a_live_listing_is_named() {
    // The default subaccount as `None` and as 32 zero bytes: two wire rows, one account.
    let source = FakeSource::session();
    let doubled = std::cell::Cell::new(false);
    source.edits.borrow_mut().balances = Some(Box::new(move |page| {
        let row = page
            .iter()
            .find(|view| view.account.owner == user(2) && view.account.subaccount.is_none())
            .cloned();
        if let (Some(mut row), false) = (row, doubled.get()) {
            row.account.subaccount = Some(vec![0; 32]);
            page.push(row);
            doubled.set(true);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference(
            format!("balance of {} in {}", user(2), ledger(2)),
            "rows",
            "1 row",
            "2 rows"
        )]
    );
}

#[test]
fn a_listing_past_its_cap_stops_and_is_named() {
    // A DEX that answers every page with a new row would keep the tool listing forever.
    let source = FakeSource::session();
    let next = std::cell::Cell::new(0_u8);
    let template = std::cell::RefCell::new(None);
    source.edits.borrow_mut().tokens = Some(Box::new(move |page| {
        if template.borrow().is_none() {
            *template.borrow_mut() = page.first().cloned();
        }
        if next.get() < 100 {
            let mut row: swapic_dex_api_canister::TokenView = template.borrow().clone().unwrap();
            row.ledger = candid::Principal::from_slice(&[0x1F, next.get()]);
            next.set(next.get() + 1);
            *page = vec![row];
        }
    }));
    let differences = differences(&source);
    assert!(differences.contains(&difference(
        "get_tokens listing",
        "rows",
        "2 rows",
        "more than 4 rows (2 rebuilt rows plus max_page_size 2), so the listing stopped there"
    )));
    let lists = source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == "get_tokens")
        .count();
    assert_eq!(lists, 5);
}

#[test]
fn a_log_longer_than_the_cap_fails_the_check() {
    let source = FakeSource::session();
    let options = VerifyOptions {
        max_events: 3,
        ..VerifyOptions::default()
    };
    let error = run(verify(&source, &options, &testkit::pins())).unwrap_err();
    assert!(matches!(
        error,
        CommandError::Log(LogFailure::TooLong { max_events: 3, .. })
    ));
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn a_log_that_grows_once_is_read_again() {
    let source = FakeSource::session();
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    source.grow.set(1);
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.log.events, events + 1);
}

#[test]
fn a_log_that_keeps_growing_gives_up() {
    let source = FakeSource::session();
    source.grow.set(3);
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(error, CommandError::KeptChanging { attempts: 3 });
    assert_eq!(error.exit_code(), 2);
}

#[test]
fn a_failed_read_stops_the_command() {
    for method in [
        "get_config",
        "get_tokens",
        "get_ticks",
        "get_balances",
        "get_transfer",
        "get_transfers",
    ] {
        let source = open_session();
        source.failing.set(Some(method));
        let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
        assert!(
            matches!(&error, CommandError::Source(SourceError::Call { method: failed, .. }) if failed == method),
            "{method}: {error:?}"
        );
        assert_eq!(error.exit_code(), 2);
    }
}

#[test]
fn the_owners_are_every_principal_the_state_knows() {
    let source = open_session();
    let log = run(crate::log::download(
        &source,
        Vec::new(),
        DEFAULT_MAX_EVENTS,
    ))
    .unwrap();
    let rebuilt = replay::rebuild(log.events.iter().cloned()).unwrap();
    let owners = owners(&rebuilt, &log.events);
    let expected: BTreeSet<Principal> = [
        testkit::governance(),
        testkit::guardian(),
        testkit::dex_id(),
        user(1),
        user(2),
        user(3),
    ]
    .into_iter()
    .collect();
    assert_eq!(owners, expected);
    // Without the events, the rows alone name the users.
    let from_rows = super::owners(&rebuilt, &[]);
    assert_eq!(
        from_rows,
        [user(1), user(2), user(3)]
            .into_iter()
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn a_divergence_names_every_part() {
    let kind = EventKind::PauseChanged {
        by: PauseBy::Sns,
        paused: Default::default(),
    };
    let divergence = divergence(&Divergence {
        event: EventId(3),
        refused: Some(RerunFailure::MissingToken(TokenId(4))),
        payload: Some((kind.clone(), kind.clone())),
        state: StateDiff {
            config: true,
            ..StateDiff::default()
        },
    });
    assert!(divergence.starts_with(
        "event 3: the operation is refused now: MissingToken(TokenId(4)); the payload differs: recorded PauseChanged"
    ));
    assert!(divergence.contains("; the state differs: StateDiff { config: true"));
}

#[test]
fn a_difference_reads_plainly() {
    assert_eq!(
        difference("config", "commit_hash", "\"a\"", "\"b\"").to_string(),
        "config: commit_hash: rebuilt \"a\", live \"b\""
    );
}

#[test]
fn the_outcome_serializes_for_json() {
    let source = FakeSource::session();
    let value = serde_json::to_value(outcome(&source)).unwrap();
    assert_eq!(value["compared"]["tokens"], 2);
    assert_eq!(value["differences"], serde_json::json!([]));
    assert_eq!(
        value["tip"],
        Hash256(source.dex.borrow().tip).to_string().as_str()
    );
}

#[test]
fn transfer_ids_survive_settlement() {
    // A settled transfer leaves every listing: nothing is compared for it.
    let mut dex = FakeDex::session();
    let id = dex.withdraw(TokenId(1), account(2, None), 1_000, 10);
    dex.settle(id);
    assert_eq!(id, TransferId(1));
    let outcome = outcome(&FakeSource::new(dex));
    assert!(outcome.passed());
    assert_eq!(outcome.compared.transfers, 0);
}

#[test]
fn a_protocol_withdrawal_is_compared() {
    let mut dex = FakeDex::session();
    dex.withdraw(TokenId(1), account(2, None), 1_000, 10);
    dex.commit(testkit::governance(), |ov, commit| {
        let id = ov.alloc_transfer_id().unwrap();
        let start = swapic_dex_core::journal::RecordStart {
            purpose: swapic_dex_core::journal::Purpose::ProtocolFees,
            event: commit.event,
            now: commit.now,
        };
        let amounts = swapic_dex_core::journal::WithdrawalAmounts {
            amount: 40,
            fee: 10,
        };
        let to = account(5, None);
        let record = swapic_dex_core::journal::TransferRecord::withdrawal(
            id,
            TokenId(0),
            to,
            swapic_dex_core::journal::Owner::Protocol,
            amounts,
            start,
        )
        .unwrap();
        ov.set_transfer(id, Some(record));
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.compared.transfers, 2);
    let log = run(crate::log::download(
        &source,
        Vec::new(),
        DEFAULT_MAX_EVENTS,
    ))
    .unwrap();
    let rebuilt = replay::rebuild(log.events.iter().cloned()).unwrap();
    // The recipient is an owner; the protocol is not a principal.
    assert!(owners(&rebuilt, &[]).contains(&user(5)));
}

#[test]
fn a_transfer_only_the_live_listing_has_is_named_once() {
    // get_transfer knows no such transfer either: the listing's line says it all.
    let source = open_session();
    let listed = run(source.transfer(1)).unwrap().unwrap();
    source.edits.borrow_mut().transfers = Some(Box::new(move |args, page| {
        if args.owner.is_none() && args.start_after.is_none() {
            page.push(swapic_dex_api_canister::TransferView {
                id: 7,
                ..listed.clone()
            });
        }
    }));
    assert_eq!(
        differences(&source),
        vec![difference("transfer 7", "row", "absent", "present")]
    );
}

#[test]
fn a_stuck_transfer_is_compared() {
    let mut dex = FakeDex::session();
    let id = dex.withdraw(TokenId(1), account(2, None), 1_000, 10);
    dex.stick(id);
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.compared.transfers, 1);
    let view = run(source.transfer(id.0)).unwrap().unwrap();
    assert!(matches!(view.status, OpenTransferStatus::Stuck { .. }));
}

#[test]
fn every_transfer_purpose_is_compared() {
    use swapic_dex_core::journal::{
        Owner, Purpose, RecordStart, TransferRecord, WithdrawalAmounts,
    };
    let purposes = [
        Purpose::Swap,
        Purpose::AddLiquidity,
        Purpose::RemoveLiquidity,
        Purpose::CollectFees,
        Purpose::Refund,
    ];
    let mut dex = FakeDex::session();
    for purpose in purposes {
        dex.commit(testkit::governance(), |ov, commit| {
            let id = ov.alloc_transfer_id().unwrap();
            let start = RecordStart {
                purpose,
                event: commit.event,
                now: commit.now,
            };
            let amounts = WithdrawalAmounts {
                amount: 40,
                fee: 10,
            };
            let to = account(5, None);
            let record =
                TransferRecord::withdrawal(id, TokenId(0), to, Owner::Account(to), amounts, start)
                    .unwrap();
            ov.set_transfer(id, Some(record));
            EventKind::PauseChanged {
                by: PauseBy::Sns,
                paused: Default::default(),
            }
        });
    }
    let source = FakeSource::new(dex);
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.compared.transfers, purposes.len());
}

#[test]
fn paused_tokens_are_compared() {
    use swapic_dex_core::types::TokenPauseBy;
    let mut dex = FakeDex::session();
    dex.pause_token(
        TokenId(0),
        TokenPauseBy::Dex {
            transfer: TransferId(3),
        },
    );
    dex.pause_token(TokenId(1), TokenPauseBy::Sns);
    let third = dex.approve(3, swapic_dex_core::types::LedgerKind::Other);
    dex.pause_token(third, TokenPauseBy::Guardian);
    let source = FakeSource::new(dex);
    assert!(outcome(&source).passed());

    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        for view in page.iter_mut() {
            view.paused_by = Some(swapic_dex_api_canister::TokenPauseBy::Guardian);
        }
    }));
    assert_eq!(
        differences(&source),
        vec![
            difference(
                format!("token {}", ledger(1)),
                "paused_by",
                "Dex (transfer 3)",
                "Guardian"
            ),
            difference(
                format!("token {}", ledger(2)),
                "paused_by",
                "Sns",
                "Guardian"
            ),
        ]
    );
}

#[test]
fn every_field_of_a_live_answer_has_its_rebuilt_twin() {
    use swapic_dex_api_canister::{TokenPauseBy, TransferKind as WireKind, TransferPurpose};
    // The live renderers name every variant the way the rebuilt ones do.
    let source = open_session();
    let mut view = run(source.transfer(1)).unwrap().unwrap();
    for (purpose, name) in [
        (TransferPurpose::Deposit, "Deposit"),
        (TransferPurpose::Withdraw, "Withdraw"),
        (TransferPurpose::Swap, "Swap"),
        (TransferPurpose::AddLiquidity, "AddLiquidity"),
        (TransferPurpose::RemoveLiquidity, "RemoveLiquidity"),
        (TransferPurpose::CollectFees, "CollectFees"),
        (TransferPurpose::Refund, "Refund"),
        (TransferPurpose::ProtocolFees, "ProtocolFees"),
    ] {
        view.purpose = purpose;
        let fields = fields::transfer_live(&view);
        assert!(fields.contains(&("purpose", name.to_owned())));
    }
    for (status, text) in [
        (
            OpenTransferStatus::InFlight { since: 1 },
            "InFlight since 1",
        ),
        (OpenTransferStatus::Pending { since: 2 }, "Pending since 2"),
        (OpenTransferStatus::Stuck { since: 3 }, "Stuck since 3"),
    ] {
        view.status = status;
        assert!(fields::transfer_live(&view).contains(&("status", text.to_owned())));
    }
    view.kind = WireKind::Deposit {
        from: testkit::wire_account(&account(3, Some(1))),
    };
    assert!(fields::transfer_live(&view).contains(&(
        "kind",
        format!("deposit from {}.{}", user(3), "01".repeat(32))
    )));
    let mut token = run(source.tokens(Default::default())).unwrap().remove(0);
    for (by, text) in [
        (TokenPauseBy::Sns, "Sns"),
        (TokenPauseBy::Guardian, "Guardian"),
        (TokenPauseBy::Dex { transfer: 4 }, "Dex (transfer 4)"),
    ] {
        token.paused_by = Some(by);
        assert!(fields::token_live(&token).contains(&("paused_by", text.to_owned())));
    }
}

#[test]
fn every_rebuilt_variant_is_named() {
    use swapic_dex_core::journal::{Purpose, TransferKind, TransferState};
    let source = open_session();
    let mut record = source.dex.borrow().live.transfer(TransferId(1)).unwrap();
    for (purpose, name) in [
        (Purpose::Deposit, "Deposit"),
        (Purpose::Withdraw, "Withdraw"),
        (Purpose::Swap, "Swap"),
        (Purpose::AddLiquidity, "AddLiquidity"),
        (Purpose::RemoveLiquidity, "RemoveLiquidity"),
        (Purpose::CollectFees, "CollectFees"),
        (Purpose::Refund, "Refund"),
        (Purpose::ProtocolFees, "ProtocolFees"),
    ] {
        record.purpose = purpose;
        assert!(fields::transfer_rebuilt(&record, None).contains(&("purpose", name.to_owned())));
    }
    for (state, text) in [
        (TransferState::InFlight { since: 1 }, "InFlight since 1"),
        (TransferState::Unknown { since: 2 }, "Pending since 2"),
        (TransferState::Stuck { since: 3 }, "Stuck since 3"),
    ] {
        record.state = state;
        assert!(fields::transfer_rebuilt(&record, None).contains(&("status", text.to_owned())));
    }
    record.kind = TransferKind::Deposit {
        from: account(3, None),
    };
    let fields = fields::transfer_rebuilt(&record, None);
    assert!(fields.contains(&("kind", format!("deposit from {}", user(3)))));
    assert!(fields.contains(&("token", "none".to_owned())));
}
