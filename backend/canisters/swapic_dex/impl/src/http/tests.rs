use swapic_dex_core::store::Overlay;
use swapic_dex_core::types::{EventId, PauseState};

use super::*;
use crate::testing::{add_pool, add_token, installed_state, ledger, TestEnv};

fn runtime() -> Runtime {
    Runtime {
        now: 5,
        cycles: 6,
        stable_memory_bytes: 7,
        heap_memory_bytes: 8,
    }
}

#[test]
fn metrics_show_the_runtime_the_version_and_the_counts() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let token0 = add_token(&mut state, &env, ledger(1));
    let token1 = add_token(&mut state, &env, ledger(2));
    add_pool(&mut state, &env, (token0, token1), 500, 10);
    let mut overlay = Overlay::new(&state.store);
    overlay.alloc_position_id().unwrap();
    let mut config = state.store.config();
    config.paused = PauseState {
        swaps: true,
        add_liquidity: false,
        remove_liquidity: true,
        deposits: false,
        withdrawals: true,
    };
    overlay.set_config(config);
    let changes = overlay.into_changes();
    state
        .commit(
            &env,
            swapic_dex_core::events::EventKind::ProtocolFeeSet { divisor: 0 },
            changes,
        )
        .unwrap();

    // The log's index (a 40 byte header and 8 bytes per event) and its data (a 32 byte
    // header and the stored events).
    let stored: usize = (0..5)
        .map(|id| state.log.get(EventId(id)).unwrap().len())
        .sum();
    let event_log_bytes = 40 + 8 * 5 + 32 + u64::try_from(stored).unwrap();
    assert_eq!(
        metrics(&state, &runtime()),
        Metrics {
            version: "0.1.0".to_string(),
            commit_hash: "test".to_string(),
            now: 5,
            cycles: 6,
            stable_memory_bytes: 7,
            event_log_bytes,
            event_log_free_bytes: state.log.free_bytes(),
            event_log_nearly_full: false,
            heap_memory_bytes: 8,
            event_count: 5,
            token_count: 2,
            pool_count: 1,
            positions_opened: 1,
            open_transfers: 0,
            damaged_waiting_deposits: 0,
            guardians: 3,
            paused_swaps: true,
            paused_add_liquidity: false,
            paused_remove_liquidity: true,
            paused_deposits: false,
            paused_withdrawals: true,
        }
    );
}

#[test]
fn the_metrics_route_answers_with_json() {
    let env = TestEnv::new();
    let state = installed_state(&env);
    let response = respond("/metrics", &state, &runtime());
    assert_eq!(response.status_code, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["event_count"], 1);
    assert_eq!(body["stable_memory_bytes"], 7);
    assert_eq!(body["event_log_bytes"], state.log.bytes());
    assert_eq!(body["event_log_free_bytes"], state.log.free_bytes());
    assert_eq!(body["event_log_nearly_full"], false);
    assert_eq!(body["guardians"], 3);
    assert_eq!(body["version"], "0.1.0");
}

#[test]
fn the_log_and_trace_routes_answer() {
    let env = TestEnv::new();
    let state = installed_state(&env);
    for url in ["/logs", "/logs/0", "/trace", "/trace/5"] {
        assert_eq!(respond(url, &state, &runtime()).status_code, 200, "{url}");
    }
}

#[test]
fn every_other_route_is_not_found() {
    let env = TestEnv::new();
    let state = installed_state(&env);
    for url in ["/", "/stats", "/events", "/metrics2"] {
        assert_eq!(respond(url, &state, &runtime()).status_code, 404, "{url}");
    }
}
