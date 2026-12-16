//! The events of the fix round, on PocketIC: a swap's event leaves out the tick rows of the
//! ticks it crosses, while the DEX's state keeps them, and the check every test ends with
//! rebuilds them by running the swap again. /metrics shows the bytes of the event log.

use std::collections::BTreeMap;

use serde_bytes::ByteBuf;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::store::Snapshot;
use swapic_dex_core::types::{PoolId, TickInfo};
use types::{HttpRequest, HttpResponse};

use crate::swapic_dex_suite::invariants::download_event_log;
use crate::swapic_dex_suite::setup::custody::{alice, with_custody, CustodyEnv};
use crate::swapic_dex_suite::setup::trading::{
    exact_output, from_dex, swap_args, to_dex, FEE_LOWEST,
};

/// One-tick positions `[k, k + 1]` from tick 0 up.
const RUNGS: i32 = 1_000;

/// The most bytes the stored event of a swap across `RUNGS` ticks takes.
const MAX_SWAP_EVENT_BYTES: usize = 400;

/// The tick rows of the DEX's state.
fn tick_rows(c: &CustodyEnv) -> BTreeMap<(PoolId, i32), TickInfo> {
    let state = Snapshot::decode(&c.dex.state_dump()).expect("the state dump does not decode");
    state
        .ticks
        .into_iter()
        .map(|(pool, tick, info)| ((pool, tick), info))
        .collect()
}

/// The number /metrics shows for `name`.
fn metric(c: &CustodyEnv, name: &str) -> u64 {
    let request = HttpRequest {
        method: "GET".to_string(),
        url: "/metrics".to_string(),
        headers: Vec::new(),
        body: ByteBuf::new(),
    };
    let response: HttpResponse = c.query("http_request", &request);
    assert_eq!(response.status_code, 200);
    let metrics: serde_json::Value =
        serde_json::from_slice(&response.body).expect("the metrics are not JSON");
    metrics[name]
        .as_u64()
        .unwrap_or_else(|| panic!("no {name} in the metrics: {metrics}"))
}

/// A swap up a ladder of one-tick positions crosses about a thousand ticks. Its stored event
/// holds no tick rows and stays small, while the DEX's state holds a new row for every tick
/// it crossed. /metrics counts the log's index and every stored event, and the end check
/// rebuilds the state from the log, tick rows included.
#[test]
fn fix_events_a_swap_across_a_thousand_ticks_stores_no_tick_rows() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_LOWEST);
        c.fund_provider(&pool, 1_000 * RUNGS as u128, 1_000);
        let ranges: Vec<(i32, i32)> = (0..RUNGS).map(|k| (k, k + 1)).collect();
        c.ladder(&pool, &ranges, 1_000, 1_000);
        let payer = alice();
        c.deposit_ok(pool.token1, payer, 10_000_000_000);
        let before = tick_rows(c);
        let first = c.event_count();

        let route = exact_output(
            pool.token0,
            &[(pool.token1, FEE_LOWEST)],
            990 * 1_000,
            c.balance(payer, pool.token1),
        );
        let ok = c
            .swap(
                payer.owner,
                &swap_args(route, from_dex(payer), to_dex(payer)),
            )
            .expect("the swap up the ladder failed");
        let crossed = ok.hops[0].initialized_ticks_crossed as usize;
        assert!(crossed > 900, "{crossed} ticks crossed");

        // One event, a swap, which stores no tick rows.
        let events = c.events_since(first);
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(events[0].kind, EventKind::Swapped(_)));
        assert_eq!(events[0].changes.ticks, vec![]);
        assert_eq!(events[0].changes.pools.len(), 1);
        let log = download_event_log(&c.dex);
        let stored = log.blocks[first as usize].len();
        println!("a swap across {crossed} ticks stores {stored} bytes");
        assert!(stored <= MAX_SWAP_EVENT_BYTES, "{stored} bytes");

        // The state holds a new row for every tick crossed, and only for those.
        let after = tick_rows(c);
        assert_eq!(after.len(), before.len());
        let changed = after
            .iter()
            .filter(|(key, info)| before.get(key) != Some(info))
            .count();
        assert_eq!(changed, crossed);

        // The log's index takes 8 bytes an event after a header of 40; its data, 32 bytes of
        // header and every stored event.
        let events = log.blocks.len() as u64;
        let data: u64 = log.blocks.iter().map(|block| block.len() as u64).sum();
        let bytes = metric(c, "event_log_bytes");
        assert_eq!(bytes, 40 + 8 * events + 32 + data);
        assert!(bytes < metric(c, "stable_memory_bytes"));
    });
}
