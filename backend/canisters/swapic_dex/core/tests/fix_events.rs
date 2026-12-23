//! A swap's event stores every row the swap wrote but the tick rows of the ticks it crossed,
//! so a swap that crosses thousands of ticks stays small in the log. The state still gets
//! every row, and the replay runs each swap again to write the crossed tick rows.
//!
//! The swaps here run on a ladder: `RUNGS` one-tick positions side by side above the price,
//! so a swap that takes the token0 of `k` rungs and half of the next crosses exactly `k`
//! initialized ticks.

mod pool_support;

use alloy_primitives::U256;
use pool_support::account;
use pool_support::dex::{balance_swap, exact_input, exact_output, Dex};
use swapic_dex_core::events::{self, Event, EventKind, Swapped};
use swapic_dex_core::ops::{self, SwapArgs};
use swapic_dex_core::replay::{self, RerunFailure};
use swapic_dex_core::route::RouteRequest;
use swapic_dex_core::store::{Changes, Overlay, Store, StoreScan};
use swapic_dex_core::types::{Account, EventId, PoolId, TickInfo};

/// The fee tier of the ladder: 0.01%, tick spacing 1.
const FEE: u32 = 100;

/// One-tick positions on the ladder: enough for the 4,999 crossings of a swap at the
/// canister's 5,000 step cap.
const RUNGS: usize = 5_000;

/// The token0 each rung is opened with.
const RUNG_AMOUNT: u128 = 1_000_000;

/// The most bytes a swap's stored changes may take, however many ticks it crosses.
const MAX_SWAP_CHANGES_BYTES: usize = 300;

struct Ladder {
    dex: Dex,
    pool: PoolId,
    trader: Account,
    /// The token0 each rung holds, from the lowest.
    rungs: Vec<u128>,
}

/// Pool 1/2 at price 1 (tick 0) with `rungs` one-tick positions over ticks 0 to `rungs`,
/// each holding only token0; the trader holds plenty of token1.
fn ladder(rungs: usize) -> Ladder {
    let mut dex = Dex::new(&[(FEE, 1)], 2);
    let provider = account(1);
    let trader = account(2);
    let count = u128::try_from(rungs).unwrap();
    dex.deposit(provider, dex.token(1), RUNG_AMOUNT * count);
    dex.deposit(trader, dex.token(2), RUNG_AMOUNT * count * 4);
    let pool = dex.create_pool(1, 2, FEE, U256::ONE << 96).unwrap();
    let mut held = Vec::with_capacity(rungs);
    for lower in 0..i32::try_from(rungs).unwrap() {
        let added = dex.open_with(provider, pool, (lower, lower + 1), RUNG_AMOUNT, 0);
        assert_eq!(added.amount1, 0);
        held.push(added.amount0);
    }
    Ladder {
        dex,
        pool,
        trader,
        rungs: held,
    }
}

/// Token1 in for token0 out, from and to the trader's DEX balance.
fn up_request() -> RouteRequest {
    exact_output(&[(2, FEE)], 1)
}

/// The exact output swap that takes the token0 of the first `crossed` rungs and half of the
/// next one: the price ends inside rung `crossed`, past exactly `crossed` initialized ticks.
fn crossing(ladder: &Ladder, crossed: usize) -> SwapArgs {
    let taken: u128 = ladder.rungs[..crossed].iter().sum::<u128>() + ladder.rungs[crossed] / 2;
    let limit = ladder.dex.balance(ladder.trader, ladder.dex.token(2));
    balance_swap(ladder.trader, taken, limit)
}

/// The rows the swap writes to the state, its payload, and the event the log stores for it.
struct Committed {
    swapped: Swapped,
    written: Changes,
    stored: Event,
}

/// Runs the swap once on an overlay to see every row it writes, then through the log.
fn commit_swap(dex: &mut Dex, request: &RouteRequest, args: SwapArgs) -> Committed {
    let route = dex.route(request);
    let mut overlay = Overlay::new(&dex.live);
    let expected = ops::swap(&mut overlay, &route, &args, dex.next_commit()).unwrap();
    let written = overlay.into_changes();
    let swapped = dex.swap(request, args).unwrap();
    assert_eq!(swapped, expected);
    let stored = dex.events.last().unwrap().clone();
    Committed {
        swapped,
        written,
        stored,
    }
}

/// The stored bytes of a swap's event before this fix, with every row its commit wrote, and
/// now, and the bytes of the changes it stores now.
fn sizes(committed: &Committed) -> (usize, usize, usize) {
    let whole = Event {
        changes: committed.written.clone(),
        ..committed.stored.clone()
    };
    (
        minicbor::to_vec(&whole).unwrap().len(),
        events::encode(&whole).unwrap().len(),
        minicbor::to_vec(&committed.stored.changes).unwrap().len(),
    )
}

/// The measured sizes, in bytes, of a swap's event that crosses 0, 1, 100 and 4,999 ticks:
/// the whole event before this fix and now, and the changes it stores now.
const MEASURED: [(usize, (usize, usize, usize)); 4] = [
    (0, (243, 243, 102)),
    (1, (277, 243, 102)),
    (100, (3_816, 249, 104)),
    (4_999, (187_127, 280, 110)),
];

/// The crossed tick rows are left out of the log, and only they: a 4,999-crossing swap's
/// event stores at most 300 bytes of changes, as a swap that crosses no tick does.
#[test]
fn fix_events_a_swap_event_stores_no_crossed_tick_rows() {
    let base = ladder(RUNGS);
    let mut measured = Vec::new();
    for (crossed, _) in MEASURED {
        let mut ladder = Ladder {
            dex: base.dex.clone(),
            pool: base.pool,
            trader: base.trader,
            rungs: base.rungs.clone(),
        };
        let args = crossing(&ladder, crossed);
        let committed = commit_swap(&mut ladder.dex, &up_request(), args);
        assert_eq!(committed.written.ticks.len(), crossed);
        assert!(committed
            .written
            .ticks
            .iter()
            .all(|(pool, _, row)| *pool == ladder.pool && row.is_some()));
        assert_eq!(committed.stored.changes.ticks, Vec::new());
        let without_ticks = Changes {
            ticks: Vec::new(),
            ..committed.written.clone()
        };
        assert_eq!(committed.stored.changes, without_ticks);
        assert_eq!(
            committed.stored.kind,
            EventKind::Swapped(Box::new(committed.swapped.clone()))
        );
        let size = sizes(&committed);
        assert!(
            size.2 <= MAX_SWAP_CHANGES_BYTES,
            "{crossed} crossings: {size:?}"
        );
        measured.push((crossed, size));
    }
    println!("crossings: (whole event before, stored event now, stored changes now)");
    for (crossed, size) in &measured {
        println!("{crossed}: {size:?}");
    }
    assert_eq!(measured, MEASURED);
}

/// A session of big swaps up and down the ladder, and swaps that cross no tick: the state
/// rebuilt from the log equals the live state, crossed tick rows included, and every event
/// runs again with no divergence.
#[test]
fn fix_events_a_rebuild_with_big_swaps_equals_the_live_state() {
    let mut ladder = ladder(RUNGS);
    let ticks_before = ladder.dex.live.scan_ticks();
    let up = crossing(&ladder, 4_999);
    let committed = commit_swap(&mut ladder.dex, &up_request(), up);
    // Every crossed tick row changed in the live state, though the log stores none.
    for (pool, tick, row) in &committed.written.ticks {
        assert_eq!(ladder.dex.live.tick(*pool, *tick), *row);
        assert_ne!(*row, find_tick(&ticks_before, *pool, *tick));
    }
    // Back down across most of the ladder, exact input of token0.
    let back = balance_swap(ladder.trader, ladder.rungs[..4_000].iter().sum(), 0);
    let down = commit_swap(&mut ladder.dex, &exact_input(1, &[(2, FEE)]), back);
    assert!(down.written.ticks.len() > 3_900);
    assert_eq!(down.stored.changes.ticks, Vec::new());
    // A small swap that stays inside its rung crosses nothing.
    let small = commit_swap(
        &mut ladder.dex,
        &exact_input(2, &[(1, FEE)]),
        balance_swap(ladder.trader, 1_000, 0),
    );
    assert_eq!(small.written.ticks, Vec::new());
    let stored = events::encode(&small.stored).unwrap();
    assert_eq!(events::decode(&stored).unwrap(), small.stored);
    assert!(ladder.dex.live.scan_ticks() != ticks_before);
    let rebuilt = replay::rebuild(ladder.dex.events.clone()).unwrap();
    assert_eq!(rebuilt.scan_ticks(), ladder.dex.live.scan_ticks());
    assert_eq!(rebuilt.scan_pools(), ladder.dex.live.scan_pools());
    // The rebuild, the re-run with no divergence, the invariants and the books.
    ladder.dex.check();
}

fn find_tick(rows: &[(PoolId, i32, TickInfo)], pool: PoolId, tick: i32) -> Option<TickInfo> {
    rows.iter()
        .find(|(at, index, _)| (*at, *index) == (pool, tick))
        .map(|(_, _, row)| *row)
}

/// A swap that crosses no tick writes no tick row, so its event stores every row it wrote
/// and reads back as it was.
#[test]
fn fix_events_a_swap_that_crosses_no_tick_round_trips() {
    let mut ladder = ladder(3);
    let args = crossing(&ladder, 0);
    let committed = commit_swap(&mut ladder.dex, &up_request(), args);
    assert_eq!(committed.written.ticks, Vec::new());
    assert_eq!(committed.stored.changes, committed.written);
    let bytes = events::encode(&committed.stored).unwrap();
    assert_eq!(bytes, minicbor::to_vec(&committed.stored).unwrap());
    assert_eq!(events::decode(&bytes).unwrap(), committed.stored);
    ladder.dex.check();
}

/// The one divergence of `events`, which must be at their last event, run again with nothing
/// refused.
fn last_divergence(events: &[Event]) -> replay::Divergence {
    let report = replay::rerun(events).unwrap();
    let [divergence] = &report.divergences[..] else {
        panic!("one divergence: {:?}", report.divergences);
    };
    let last = u64::try_from(events.len() - 1).unwrap();
    assert_eq!((divergence.event.0, &divergence.refused), (last, &None));
    divergence.clone()
}

/// A swap's event whose stored pool row, balance, tick rows or payload are not what the
/// engine writes diverges at that event, naming what differs. The rebuild judges nothing: it
/// applies the stored rows and the crossed tick rows the swap writes again.
#[test]
fn fix_events_a_forged_swap_event_diverges() {
    let mut ladder = ladder(200);
    let args = crossing(&ladder, 150);
    let committed = commit_swap(&mut ladder.dex, &up_request(), args);
    let events = ladder.dex.events.clone();
    let last = events.len() - 1;
    assert_eq!(replay::rerun(&events).unwrap().divergences, Vec::new());

    let mut pool_row = events.clone();
    pool_row[last].changes.pools[0].1.liquidity += 1;
    let divergence = last_divergence(&pool_row);
    assert_eq!(divergence.payload, None);
    assert_eq!(divergence.state.pools, vec![ladder.pool]);
    assert!(divergence.state.balances.is_empty());

    let token0 = ladder.dex.token(1);
    let mut balance = events.clone();
    let row = balance[last]
        .changes
        .balances
        .iter_mut()
        .find(|(account, token, _)| (*account, *token) == (ladder.trader, token0))
        .unwrap();
    row.2 += 1;
    let credited = row.2;
    let divergence = last_divergence(&balance);
    assert_eq!(divergence.payload, None);
    let expected = replay::BalanceDiff {
        account: ladder.trader,
        token: token0,
        left: credited,
        right: credited - 1,
    };
    assert_eq!(divergence.state.balances, vec![expected]);
    assert!(divergence.state.pools.is_empty());
    // The rebuild applies the forged balance with the crossed tick rows of the swap's run.
    let rebuilt = replay::rebuild(balance).unwrap();
    assert_eq!(rebuilt.balance(&ladder.trader, token0), credited);
    assert_eq!(rebuilt.scan_ticks(), ladder.dex.live.scan_ticks());

    // An event that stores the crossed tick rows is not in the form the DEX stores.
    let mut with_ticks = events.clone();
    with_ticks[last].changes.ticks = committed.written.ticks.clone();
    let divergence = last_divergence(&with_ticks);
    assert_eq!(divergence.state.pools, vec![ladder.pool]);

    let mut payload = events.clone();
    let EventKind::Swapped(swapped) = &mut payload[last].kind else {
        panic!("a swap");
    };
    swapped.hops[0].steps += 1;
    let divergence = last_divergence(&payload);
    assert!(divergence.payload.is_some());
    assert!(divergence.state.is_empty());
}

/// A swap whose request no longer runs stops the rebuild at that event, naming why, as only
/// its run can write its crossed tick rows: here a pool the log never created.
#[test]
fn fix_events_a_swap_that_does_not_run_stops_the_rebuild() {
    let mut ladder = ladder(3);
    let args = crossing(&ladder, 1);
    commit_swap(&mut ladder.dex, &up_request(), args);
    let mut events = ladder.dex.events.clone();
    let last = events.len() - 1;
    let EventKind::Swapped(swapped) = &mut events[last].kind else {
        panic!("a swap");
    };
    swapped.hops[0].pool = PoolId(7);
    let refused = replay::ReplayError::SwapRefused {
        event: EventId(u64::try_from(last).unwrap()),
        failure: Box::new(RerunFailure::MissingPool(PoolId(7))),
    };
    assert_eq!(replay::rebuild(events.clone()), Err(refused.clone()));
    assert_eq!(replay::rerun(&events), Err(refused.clone()));
    let mut store = replay::rebuild(events[..last].to_vec()).unwrap();
    let id = EventId(u64::try_from(last).unwrap());
    assert_eq!(
        replay::apply_event(&mut store, &events[last], id),
        Err(refused)
    );
}
