use candid::{Int, Nat};
use swapic_dex_api_canister::{GetEventBytesResult, OpenTransferStatus, TransferOwner};
use swapic_dex_core::events::{
    self, Event, EventKind, PauseBy, Source as PaidFrom, TokenFeeBy, TokenPauseBy,
};
use swapic_dex_core::governance::{self, Change};
use swapic_dex_core::journal::{Owner, Purpose};
use swapic_dex_core::ops::{self, CollectFeesArgs, Destination, SwapArgs};
use swapic_dex_core::replay::{ChainError, RerunFailure, StateDiff};
use swapic_dex_core::route::{self, PathKey, RouteRequest};
use swapic_dex_core::store::{ApplyError, Changes, Store};
use swapic_dex_core::types::{
    BuildVersion, EventId, Fee, FeeTier, PoolId, PositionId, TickSpacing, TokenId, TransferId,
};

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
                "controllers: [{}]; not checked against expected controllers (--expect-controllers)",
                testkit::governance()
            ),
            format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {events}:{}",
                outcome.log.tip
            ),
            format!(
                "rerun: {events} events run again (6 through the engine, {} by the rule of the code that wrote them), 0 divergences",
                events - 6
            ),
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
            "more than 3 rows (1 rebuilt rows plus one page of 2), so the listing stopped there"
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
            expected: Some(module_hash),
            ..testkit::code_check()
        },
        ..testkit::pins()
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
    // The run read the module hash before the command; verify reads it when the live
    // comparison ends, and once more after the last page.
    assert_eq!(source.count("read_state"), 2);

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
    let line = &outcome.lines()[3];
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
        outcome.lines()[3],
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
    let mut dex = FakeDex::empty();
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
        "more than 4 rows (2 rebuilt rows plus one page of 2), so the listing stopped there"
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
fn a_log_longer_than_the_cap_stops_the_run() {
    let source = FakeSource::session();
    let options = VerifyOptions {
        max_events: 3,
        ..VerifyOptions::default()
    };
    let error = run(verify(&source, &options, &testkit::pins())).unwrap_err();
    assert!(matches!(error, CommandError::TooLong { max_events: 3, .. }));
    assert_eq!(error.exit_code(), 2);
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
        None,
        DEFAULT_MAX_EVENTS,
        crate::source::CertTime(0),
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
    // A stand-in event writes the protocol's record. No code writes a record with a pause
    // that changes nothing, so the re-run names that event; the compare has no difference.
    let stand_in = dex.blocks.len();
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
    assert!(outcome.differences.is_empty(), "{:?}", outcome.differences);
    assert_eq!(
        outcome.rerun.divergences,
        vec![format!(
            "event {stand_in}: the operation is refused now: Change(ChangesNothing)"
        )]
    );
    assert_eq!(outcome.compared.transfers, 2);
    let log = run(crate::log::download(
        &source,
        None,
        DEFAULT_MAX_EVENTS,
        crate::source::CertTime(0),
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
    // Stand-in events write the records. No code writes a record with a pause that changes
    // nothing, so the re-run names each of them; the compare has no difference.
    let mut dex = FakeDex::session();
    let first = dex.blocks.len();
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
    assert!(outcome.differences.is_empty(), "{:?}", outcome.differences);
    let stand_ins: Vec<String> = (first..first + purposes.len())
        .map(|event| format!("event {event}: the operation is refused now: Change(ChangesNothing)"))
        .collect();
    assert_eq!(outcome.rerun.divergences, stand_ins);
    assert_eq!(outcome.compared.transfers, purposes.len());
}

#[test]
fn paused_tokens_are_compared() {
    use swapic_dex_core::types::TokenPauseBy;
    let mut dex = FakeDex::session();
    // The DEX pauses token 0 itself: the ledger refused a withdrawal for lack of funds.
    let refused = dex.withdraw(TokenId(0), account(1, None), 100, 10);
    dex.refuse_for_lack_of_funds(refused);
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
                &format!("Dex (transfer {})", refused.0),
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

/// `dex` with event `index` recorded as sent by `caller`, and every later event chained
/// again: a log the DEX could certify if it ran other code.
fn sent_by(dex: &FakeDex, index: usize, caller: Principal) -> FakeDex {
    let mut forged = FakeDex::empty();
    for (number, block) in dex.blocks.iter().enumerate() {
        let mut event: Event = events::decode(block).unwrap();
        if number == index {
            event.caller = caller;
        }
        event.parent_hash = forged.tip;
        forged.store(&event);
    }
    forged
}

#[test]
fn fix_rerun_refuses_events_without_authority() {
    // The session, plus one event of every other kind the DEX sends only for an authority.
    let mut dex = FakeDex::session();
    dex.set_guardians(vec![testkit::guardian(), user(8)]);
    dex.commit(testkit::governance(), |ov, _| {
        let mut config = ov.config();
        config.limits.settle_batch = 21;
        ov.set_config(config.clone());
        EventKind::LimitsSet {
            limits: config.limits,
        }
    });
    dex.commit(testkit::governance(), |ov, _| {
        let mut config = ov.config();
        config.protocol_fee_divisor = 6;
        ov.set_config(config);
        EventKind::ProtocolFeeSet { divisor: 6 }
    });
    let tier = FeeTier {
        fee: Fee::new(500).unwrap(),
        tick_spacing: TickSpacing::new(10).unwrap(),
    };
    let fee = Change::UpdateTokenFee {
        token: TokenId(1),
        fee: 12,
        by: TokenFeeBy::Sns,
    };
    for change in [Change::AddFeeTier(tier), fee] {
        dex.commit(testkit::governance(), |ov, commit| {
            governance::apply_change(ov, &change, commit.event).unwrap()
        });
    }
    let owner = account(1, None);
    dex.commit(owner.owner, |ov, commit| {
        let request = RouteRequest::ExactInput {
            token_in: ledger(1),
            path: vec![PathKey {
                intermediary_token: ledger(2),
                fee: testkit::POOL_FEE,
            }],
        };
        let route = route::validate(&request, &*ov).unwrap();
        let args = SwapArgs {
            from: owner,
            source: PaidFrom::DexBalance,
            to: Destination::DexBalance(owner),
            amount: 60_000,
            limit: 0,
            deadline: None,
            deposit: None,
        };
        EventKind::Swapped(Box::new(ops::swap(ov, &route, &args, commit).unwrap()))
    });
    dex.commit(owner.owner, |ov, commit| {
        let args = CollectFeesArgs {
            caller: owner.owner,
            position: PositionId(0),
            to: Destination::DexBalance(owner),
        };
        EventKind::FeesCollected(Box::new(ops::collect_fees(ov, &args, commit).unwrap()))
    });
    let to = account(2, None);
    dex.commit(testkit::governance(), |ov, commit| {
        let dex_id = testkit::dex_id();
        let amounts = governance::take_protocol_fees(ov, TokenId(0), None, &to, &dex_id).unwrap();
        let owner = (TokenId(0), to, Owner::Protocol);
        let record =
            ops::add_withdrawal_record(ov, owner, amounts, Purpose::ProtocolFees, commit).unwrap();
        EventKind::ProtocolFeesCollected {
            token: TokenId(0),
            amount: amounts.amount,
            to,
            transfer: record.id,
            fee: amounts.fee,
        }
    });
    dex.close_position(PositionId(0));
    dex.pause_token(TokenId(1), TokenPauseBy::Guardian);
    dex.pause_token(TokenId(0), TokenPauseBy::Sns);
    let honest = outcome(&FakeSource::new(sent_by(&dex, 0, testkit::governance())));
    assert!(honest.passed(), "{:?}", honest.rerun.divergences);

    // Each of those events, sent by a stranger instead: verify fails on exactly that event.
    let stranger = user(9);
    let mut kinds = Vec::new();
    for (index, block) in dex.blocks.iter().enumerate() {
        let event = events::decode(block).unwrap();
        let needs_authority = !matches!(
            event.kind,
            EventKind::Installed { .. }
                | EventKind::Deposited { .. }
                | EventKind::TransferSettled { .. }
                | EventKind::PoolCreated { .. }
        );
        if !needs_authority {
            continue;
        }
        let source = FakeSource::new(sent_by(&dex, index, stranger));
        let outcome = outcome(&source);
        assert!(!outcome.passed(), "event {index}: {:?}", event.kind);
        let refused = format!("event {index}: the operation is refused now: ");
        assert!(
            outcome
                .rerun
                .divergences
                .iter()
                .all(|text| text.starts_with(&refused)),
            "{:?}",
            outcome.rerun.divergences
        );
        let reason = &outcome.rerun.divergences[0][refused.len()..];
        match event.kind {
            // Removing liquidity and collecting fees run again as the recorded caller: the
            // engine refuses anyone but the owner.
            EventKind::LiquidityRemoved(_) | EventKind::FeesCollected(_) => {
                assert!(reason.starts_with("Liquidity(NotOwner"), "{reason}")
            }
            _ => assert_eq!(reason, format!("Unauthorized {{ caller: {stranger:?} }}")),
        }
        assert!(outcome.lines().contains(&"result: FAILED".to_owned()));
        kinds.push(event.kind.number());
    }
    kinds.sort_unstable();
    kinds.dedup();
    // Every kind that needs an authority: token approval, fee tier, limits, both pauses,
    // guardians, protocol fee, withdrawal, swap, liquidity added and removed, collected
    // fees, token fee, collected protocol fees, token pauses.
    assert_eq!(
        kinds,
        vec![2, 3, 4, 5, 6, 7, 10, 12, 13, 14, 15, 22, 23, 24]
    );

    // A guardian may pause, but never lift a pause.
    let mut dex = FakeDex::session();
    dex.pause_swaps(true);
    let lifted = dex.blocks.len();
    dex.commit(testkit::guardian(), |ov, _| {
        let mut config = ov.config();
        config.paused.swaps = false;
        ov.set_config(config.clone());
        EventKind::PauseChanged {
            by: PauseBy::Guardian,
            paused: config.paused,
        }
    });
    let outcome = outcome(&FakeSource::new(dex));
    assert_eq!(
        outcome.rerun.divergences,
        vec![format!(
            "event {lifted}: the operation is refused now: Unauthorized {{ caller: {:?} }}",
            testkit::guardian()
        )]
    );
}

/// The session plus a `LimitsSet` that certifies `max_page_size`.
fn dex_with_page_size(max_page_size: u32) -> FakeDex {
    let mut dex = FakeDex::session();
    dex.commit(testkit::governance(), |ov, _| {
        let mut config = ov.config();
        config.limits.max_page_size = max_page_size;
        ov.set_config(config.clone());
        EventKind::LimitsSet {
            limits: config.limits,
        }
    });
    dex
}

/// Every get_tokens page gets up to 100 more rows, each with a ledger never seen before,
/// until `budget` rows were served: a listing that never ends on its own.
fn stream_tokens(source: &FakeSource, budget: u32) -> std::rc::Rc<std::cell::Cell<u32>> {
    let served = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counter = std::rc::Rc::clone(&served);
    let template = std::cell::RefCell::new(None);
    source.edits.borrow_mut().tokens = Some(Box::new(move |page| {
        if template.borrow().is_none() {
            *template.borrow_mut() = page.first().cloned();
        }
        let Some(row) = template.borrow().clone() else {
            return;
        };
        for _ in 0..100 {
            let n = counter.get();
            if n >= budget {
                break;
            }
            let b = n.to_be_bytes();
            let mut extra = row.clone();
            extra.ledger = Principal::from_slice(&[0x5A, 0x23, b[0], b[1], b[2], b[3]]);
            page.push(extra);
            counter.set(n + 1);
        }
    }));
    served
}

#[test]
fn fix_listing_cap_is_clamped() {
    let out_of_range = |certified: u32| {
        difference(
            "config",
            "limits.max_page_size",
            &format!("{certified}, outside the range 1..=1000 of the DEX's code"),
            "listings capped with pages of 1000",
        )
    };
    // A DEX that certifies the largest page size and streams rows without end: the listing
    // stops 1000 rows past the 2 the rebuilt state expects, and the page size is named.
    let source = FakeSource::new(dex_with_page_size(u32::MAX));
    let served = stream_tokens(&source, 20_000);
    let streamed = outcome(&source);
    assert!(!streamed.passed());
    let kept = streamed
        .differences
        .iter()
        .filter(|difference| {
            difference.object.starts_with("token ") && difference.live == "present"
        })
        .count();
    assert_eq!(kept, 1_000);
    assert!(served.get() <= 1_100, "{} rows served", served.get());
    assert_eq!(streamed.differences[0], out_of_range(u32::MAX));
    assert!(streamed.differences.contains(&difference(
        "get_tokens listing",
        "rows",
        "2 rows",
        "more than 1002 rows (2 rebuilt rows plus one page of 1000), so the listing stopped there"
    )));

    // The same page size with honest listings fails on the page size alone.
    let honest = outcome(&FakeSource::new(dex_with_page_size(u32::MAX)));
    assert_eq!(honest.differences, vec![out_of_range(u32::MAX)]);
    assert_eq!(
        honest.lines()[honest.lines().len() - 2],
        format!("difference: {}", out_of_range(u32::MAX))
    );
    // Just past the range fails too; the top of the range passes.
    let past = outcome(&FakeSource::new(dex_with_page_size(1_001)));
    assert_eq!(past.differences, vec![out_of_range(1_001)]);
    assert!(outcome(&FakeSource::new(dex_with_page_size(1_000))).passed());
}

#[test]
fn fix_expect_init_compares_the_written_config() {
    let empty = || FakeDex::empty();
    // The install event states the argument's config, but writes one without guardians:
    // the DEX ran with what it wrote.
    let mut written = testkit::config();
    written.guardians.clear();
    let mut dex = empty();
    dex.commit(testkit::governance(), |ov, _| {
        ov.set_config(written.clone());
        EventKind::Installed {
            config: testkit::config(),
        }
    });
    let (passed, lines) = init_lines(&FakeSource::new(dex), test_init_args());
    assert!(!passed);
    assert_eq!(
        lines,
        vec![
            format!(
                "init argument: guardians: argument [{}], installed []: FAILED",
                testkit::guardian()
            ),
            "init argument: event 0: argument a payload equal to the config the event writes, installed a payload that differs from the config the event writes: FAILED".to_owned(),
        ]
    );
    // An install event that writes no config at all; a later event writes one, so the
    // log still reads in pages.
    let mut dex = empty();
    dex.commit(testkit::governance(), |_, _| EventKind::Installed {
        config: testkit::config(),
    });
    dex.commit(testkit::governance(), |ov, _| {
        ov.set_config(testkit::config());
        EventKind::LimitsSet {
            limits: testkit::config().limits,
        }
    });
    let (passed, lines) = init_lines(&FakeSource::new(dex), test_init_args());
    assert!(!passed);
    assert_eq!(
        lines,
        vec![
            "init argument: event 0: argument the install, installed an install event that writes no config: FAILED"
                .to_owned()
        ]
    );
}

#[test]
fn a_lagging_node_never_gives_verify_a_false_failure() {
    // After the comparison, the first node to answer is one event behind the log the run
    // holds, with an older certificate: it is asked again, and the run passes.
    let source = open_session();
    let mut asked = 0;
    source.on_call(move |source, method| {
        if method == "get_event_bytes" {
            asked += 1;
            // The pages of the download come first; the next one is the last page.
            if asked == source.dex.borrow().blocks.len().div_ceil(3) + 1 {
                source.behind.set(1);
            }
        }
    });
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(source.count("pause"), 1);
}

#[test]
fn a_failure_of_the_log_stands_when_a_later_read_stops_verify() {
    // A divergence, then a live read that fails: the run fails with the divergence first.
    let mut dex = FakeDex::session();
    dex.deposit_one_unit_too_many(TokenId(0), account(4, None), 100);
    let event = dex.blocks.len() - 1;
    let source = FakeSource::new(dex);
    source.failing.set(Some("get_config"));
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0].starts_with(&format!("divergence: event {event}: the state differs: ")),
        "{failed:?}"
    );
    assert!(
        matches!(**then, CommandError::Source(SourceError::Call { ref method, .. }) if method == "get_config")
    );
    assert!(error.to_string().ends_with(&format!(
        "; then the command stopped: the call get_config to {} failed: the fake network refused",
        testkit::dex_id()
    )));

    // A rewritten history, then a DEX that keeps writing: the pin's failure stands.
    let earlier = FakeDex::session();
    let pins = crate::pins::Pins {
        tip: Some(crate::pins::TipPin {
            events: u64::try_from(earlier.blocks.len()).unwrap(),
            tip: testkit::hash(0x99),
        }),
        ..testkit::pins()
    };
    let source = FakeSource::new(earlier);
    source.grow.set(u32::MAX);
    let error = run(verify(&source, &VerifyOptions::default(), &pins)).unwrap_err();
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert!(failed[0].starts_with("history: the first "), "{failed:?}");
    assert_eq!(**then, CommandError::KeptChanging { attempts: ATTEMPTS });
    assert_eq!(error.exit_code(), 1);

    // A broken invariant and a failed --expect-init stand too, after the divergence.
    let mut dex = FakeDex::session();
    dex.deposit_one_unit_too_many(TokenId(0), account(4, None), 100);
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
    source.failing.set(Some("get_tokens"));
    let mut args = test_init_args();
    args.test_mode = !args.test_mode;
    let options = VerifyOptions {
        expect_init: Some(args),
        ..VerifyOptions::default()
    };
    let error = run(verify(&source, &options, &testkit::pins())).unwrap_err();
    let CommandError::FailedThenStopped { failed, .. } = &error else {
        panic!("{error:?}");
    };
    let kinds: Vec<&str> = failed
        .iter()
        .map(|line| line.split(':').next().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "divergence",
            "divergence",
            "broken invariant",
            "init argument"
        ],
        "{failed:?}"
    );
}

#[test]
fn a_log_without_events_has_no_install_to_check() {
    assert_eq!(
        install_check(&test_init_args(), &[]),
        InitCheck::no_install_event()
    );
}

/// A resolution of the Stuck withdrawal `transfer` that did not execute: its record closes
/// and gives `amount + fee` back.
fn resolve_unexecuted(dex: &mut FakeDex, caller: Principal, transfer: TransferId) {
    let record = dex.live.transfer(transfer).unwrap();
    let version = dex.live.config().version;
    dex.commit(caller, |ov, _| {
        ov.set_transfer(transfer, None);
        let credit = record.closing_credit(false).unwrap().unwrap();
        let Owner::Account(owner) = credit.owner else {
            panic!("a user's withdrawal");
        };
        ov.add_balance(&owner, credit.token, credit.amount).unwrap();
        EventKind::TransferResolved {
            transfer,
            executed: false,
            block_index: None,
            version,
        }
    });
}

#[test]
fn review_a_resume_or_a_resolution_without_its_cause_fails_verify() {
    // A guardian pauses token 0; then an event says the DEX itself resumes it, with no
    // withdrawal it failed for lack of funds: verify fails, whoever sent it.
    for caller in [testkit::dex_id(), user(9)] {
        let mut dex = FakeDex::session();
        dex.pause_token(TokenId(0), TokenPauseBy::Guardian);
        let resumed = dex.blocks.len();
        dex.commit(caller, |ov, _| {
            let row = ov.token(TokenId(0)).unwrap().with_pause(None);
            ov.set_token(TokenId(0), row);
            EventKind::TokenPauseChanged {
                token: TokenId(0),
                paused: false,
                by: TokenPauseBy::Dex {
                    transfer: TransferId(0),
                },
            }
        });
        let result = outcome(&FakeSource::new(dex));
        assert_eq!(
            result.rerun.divergences,
            vec![format!(
                "event {resumed}: the operation is refused now: Unauthorized {{ caller: {caller:?} }}"
            )]
        );
        assert_eq!(result.lines().last().unwrap(), "result: FAILED");
    }

    // A Stuck withdrawal resolved outside an upgrade fails; resolved by the upgrade's own
    // message, it passes.
    let stuck = || {
        let mut dex = FakeDex::session();
        let transfer = dex.withdraw(TokenId(0), account(1, None), 100, 10);
        dex.stick(transfer);
        (dex, transfer)
    };
    let (mut dex, transfer) = stuck();
    dex.upgrade(
        BuildVersion {
            major: 1,
            minor: 3,
            patch: 0,
        },
        "next",
    );
    let resolved = dex.blocks.len();
    resolve_unexecuted(&mut dex, testkit::governance(), transfer);
    let result = outcome(&FakeSource::new(dex));
    assert_eq!(
        result.rerun.divergences,
        vec![format!(
            "event {resolved}: the operation is refused now: Unauthorized {{ caller: {:?} }}",
            testkit::governance()
        )]
    );
    let (mut dex, transfer) = stuck();
    dex.message(|dex| {
        dex.upgrade(
            BuildVersion {
                major: 1,
                minor: 3,
                patch: 0,
            },
            "next",
        );
        resolve_unexecuted(dex, testkit::governance(), transfer);
    });
    let result = outcome(&FakeSource::new(dex));
    assert!(result.passed(), "{:?}", result.lines());
}

/// Every live token row states another symbol than the log wrote: a difference that stays
/// the same however many events the DEX writes.
fn forge_symbols(source: &FakeSource) {
    source.edits.borrow_mut().tokens = Some(Box::new(|page| {
        for view in page.iter_mut() {
            view.symbol = "FORGED".to_owned();
        }
    }));
}

/// The difference lines of `forge_symbols` on a session, as a run with an unchanged log
/// reports them.
fn forged_symbol_lines() -> Vec<String> {
    let source = FakeSource::session();
    forge_symbols(&source);
    let lines: Vec<String> = differences(&source)
        .iter()
        .map(|difference| format!("difference: {difference}"))
        .collect();
    assert_eq!(lines.len(), 2);
    lines
}

#[test]
fn review_the_last_page_must_be_certified_after_the_live_queries() {
    // The DEX writes a deposit of an owner the tool compares while it compares the live
    // queries, so they show it.
    // The first node asked for the last page answers the log as certified before the
    // queries: as long as the log compared, with the first download's certificate.
    let source = FakeSource::session();
    let held = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    let mut written = false;
    source.on_call(move |source, method| {
        if method == "get_tokens" && !written {
            written = true;
            source
                .dex
                .borrow_mut()
                .deposit(TokenId(0), account(1, None), 3);
        }
    });
    let first = std::cell::RefCell::new(None::<GetEventBytesResult>);
    let lagged = std::cell::Cell::new(false);
    source.edits.borrow_mut().event_page = Some(Box::new(move |page| {
        if page.log_length == held {
            *first.borrow_mut() = Some(page.clone());
        } else if !lagged.get() {
            lagged.set(true);
            let old = first.borrow().clone().unwrap();
            page.blocks.clear();
            page.log_length = old.log_length;
            page.tip_hash = old.tip_hash;
            page.certificate = old.certificate;
        }
    }));
    let outcome = outcome(&source);
    assert!(outcome.passed(), "{:?}", outcome.differences);
    assert_eq!(outcome.log.events, held + 1);
    assert_eq!(source.count("pause"), 1);
}

#[test]
fn review_live_differences_stand_when_the_code_read_after_the_last_page_fails() {
    // Live rows differ from the log, and the log is unchanged after the comparison; then
    // the code cannot be read after the last page.
    let source = FakeSource::session();
    forge_symbols(&source);
    let mut compared = false;
    source.on_call(move |source, method| {
        compared |= method == "get_config";
        if method == "get_event_bytes" && compared {
            source.failing.set(Some("read_state"));
        }
    });
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(*failed, forged_symbol_lines());
    assert!(
        matches!(**then, CommandError::Source(SourceError::Call { ref method, .. }) if method == "read_state"),
        "{then:?}"
    );
}

#[test]
fn review_a_difference_on_every_attempt_stands_when_the_log_keeps_changing() {
    // The DEX writes an event during every attempt, and every attempt finds the same
    // forged rows: they stand as failures behind KeptChanging.
    let source = FakeSource::session();
    source.grow.set(u32::MAX);
    forge_symbols(&source);
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let CommandError::FailedThenStopped { failed, then } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(*failed, forged_symbol_lines());
    assert_eq!(**then, CommandError::KeptChanging { attempts: ATTEMPTS });

    // A row that differs in another way on each attempt may be traffic the comparison
    // caught: nothing stands, and the run stops as before.
    let source = FakeSource::session();
    source.grow.set(u32::MAX);
    let lists = std::cell::Cell::new(0);
    source.edits.borrow_mut().tokens = Some(Box::new(move |page| {
        lists.set(lists.get() + 1);
        for view in page.iter_mut() {
            view.symbol = format!("FORGED{}", lists.get());
        }
    }));
    let error = run(verify(&source, &VerifyOptions::default(), &testkit::pins())).unwrap_err();
    assert_eq!(error, CommandError::KeptChanging { attempts: ATTEMPTS });
    assert_eq!(error.exit_code(), 2);
}

/// The session, then three one-spacing positions of user 1 above the price and its swap of
/// token 1 for token 0 across them. Returns the DEX and the ticks the swap crossed, whose
/// rows its stored event leaves out.
fn crossing_session() -> (FakeDex, Vec<i32>) {
    let mut dex = FakeDex::session();
    let owner = account(1, None);
    for lower in [60, 120, 180] {
        dex.commit(owner.owner, |ov, commit| {
            let args = ops::OpenPositionArgs {
                owner,
                source: PaidFrom::DexBalance,
                pool: PoolId(0),
                tick_lower: lower,
                tick_upper: lower + 60,
                amounts: ops::LiquidityAmounts {
                    amount0_desired: 50_000,
                    amount1_desired: 0,
                    amount0_min: 0,
                    amount1_min: 0,
                },
                deadline: None,
                deposits: [None, None],
            };
            EventKind::LiquidityAdded(Box::new(ops::open_position(ov, &args, commit).unwrap()))
        });
    }
    let before = dex.live.scan_ticks();
    dex.commit(owner.owner, |ov, commit| {
        let request = RouteRequest::ExactInput {
            token_in: ledger(2),
            path: vec![PathKey {
                intermediary_token: ledger(1),
                fee: testkit::POOL_FEE,
            }],
        };
        let route = route::validate(&request, &*ov).unwrap();
        let args = SwapArgs {
            from: owner,
            source: PaidFrom::DexBalance,
            to: Destination::DexBalance(owner),
            amount: 200_000,
            limit: 0,
            deadline: None,
            deposit: None,
        };
        EventKind::Swapped(Box::new(ops::swap(ov, &route, &args, commit).unwrap()))
    });
    // A swap never adds or removes a tick: the rows that changed are the crossed ones.
    let crossed = dex
        .live
        .scan_ticks()
        .into_iter()
        .zip(before)
        .filter(|(after, before)| after != before)
        .map(|((_, tick, _), _)| tick)
        .collect();
    (dex, crossed)
}

/// A swap's event stores no crossed tick rows, and verify still checks them: a session whose
/// swap crosses two ticks passes, every live tick compared with the rows the swap's run
/// writes again. A live DEX that kept the old rows of the crossed ticks, as one that applied
/// the stored rows alone would, fails on each of them.
#[test]
fn fix_events_a_swap_across_ticks_verifies_and_its_ticks_are_checked() {
    let (dex, crossed) = crossing_session();
    assert_eq!(crossed, vec![60, 120]);
    let swap = dex.blocks.len() - 1;
    let stored: Event = events::decode(&dex.blocks[swap]).unwrap();
    assert!(matches!(stored.kind, EventKind::Swapped(_)));
    assert_eq!(stored.changes.ticks, Vec::new());
    let honest = outcome(&FakeSource::new(dex));
    assert!(honest.passed(), "{:?}", honest.lines());
    assert_eq!(honest.compared.ticks, 5);

    // The same log, with a live state that applied each event's stored rows alone.
    let (dex, _) = crossing_session();
    let mut stale = FakeDex::empty();
    for block in &dex.blocks {
        stale.store(&events::decode(block).unwrap());
    }
    assert_eq!(stale.tip, dex.tip);
    let outcome = outcome(&FakeSource::new(stale));
    assert!(!outcome.passed());
    assert_eq!(outcome.rerun.divergences, Vec::<String>::new());
    // Each crossed tick differs, and so do the fees the positions' views compute from them.
    let ticks: Vec<(String, String)> = outcome
        .differences
        .iter()
        .filter(|difference| difference.object.starts_with("tick "))
        .map(|difference| (difference.object.clone(), difference.field.clone()))
        .collect();
    let expected: Vec<(String, String)> = crossed
        .iter()
        .map(|tick| {
            let object = format!("tick {tick} of pool 0 ({} {} 3000)", ledger(1), ledger(2));
            (object, "fee_growth_outside1_x128".to_owned())
        })
        .collect();
    assert_eq!(ticks, expected);
    assert!(
        outcome.differences.iter().all(|difference| {
            difference.object.starts_with("tick ") || difference.field == "tokens_owed1"
        }),
        "{:?}",
        outcome.differences
    );
}

/// Commits an SNS pause event that also moves pool 0's active liquidity by `by`, which the
/// pause does not write: +1 breaks an invariant of the state, -1 then mends it.
fn move_active_liquidity(dex: &mut FakeDex, by: i8) {
    dex.commit(testkit::governance(), |ov, _| {
        let mut pool = ov.pool(PoolId(0)).unwrap();
        pool.liquidity = pool.liquidity.checked_add_signed(i128::from(by)).unwrap();
        ov.set_pool(PoolId(0), pool);
        EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: Default::default(),
        }
    });
}

/// Review R2: the first attempt finds an invariant broken; while it compares the live
/// queries the DEX writes an event that mends it, so the second attempt reads a longer log
/// whose state breaks none and matches the live queries. The broken invariant of the first
/// attempt stands: the run fails with exit 1. (The fake can break an invariant only with an
/// event that also diverges in the re-run, so the divergences fail this run too; the broken
/// invariant is what the fix keeps.)
#[test]
fn review_an_invariant_broken_on_an_earlier_attempt_stands() {
    let mut dex = FakeDex::session();
    move_active_liquidity(&mut dex, 1);
    let source = FakeSource::new(dex);
    let events = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    let mended = std::cell::Cell::new(false);
    source.on_call(move |source, method| {
        if method == "get_config" && !mended.replace(true) {
            move_active_liquidity(&mut source.dex.borrow_mut(), -1);
        }
    });
    let outcome = outcome(&source);
    assert_eq!(
        outcome.log.events,
        events + 1,
        "the second attempt read the mend"
    );
    assert!(outcome.differences.is_empty(), "{:?}", outcome.differences);
    assert_eq!(outcome.broken_invariants.len(), 1, "{outcome:?}");
    assert!(outcome.broken_invariants[0].starts_with("ActiveLiquidity"));
    assert!(!outcome.passed());
    assert_eq!(outcome.exit_code(), EXIT_FAILED);
    let lines = outcome.lines();
    assert!(lines.contains(&format!(
        "broken invariant: {}",
        outcome.broken_invariants[0]
    )));
    assert_eq!(lines.last().unwrap(), "result: FAILED");
}
