use candid::Principal;

use super::*;
use crate::store::testing::{fee, ledger, spacing, token_info};
use crate::store::{apply, Changes, MemStore};
use crate::types::{Config, EventId, FeeTier, IdCounters, PoolState};

const A: u8 = 1;
const B: u8 = 2;
const C: u8 = 3;
const D: u8 = 4;
const E: u8 = 5;
/// Not approved.
const X: u8 = 9;

fn t(token: u8) -> Principal {
    ledger(token)
}

fn id(token: u8) -> TokenId {
    TokenId(u32::from(token) - 1)
}

/// Pools A-B 0.3%, B-C 0.3%, C-D 0.05%, D-E 0.3% and A-C 0.05%, all without liquidity.
const POOLS: [(u8, u8, u32); 5] = [
    (A, B, 3_000),
    (B, C, 3_000),
    (C, D, 500),
    (D, E, 3_000),
    (A, C, 500),
];

fn store() -> MemStore {
    let tiers = [(500, 10), (3_000, 60), (10_000, 200)];
    let config = Config {
        fee_tiers: tiers
            .iter()
            .map(|(pips, s)| FeeTier {
                fee: fee(*pips),
                tick_spacing: spacing(*s),
            })
            .collect(),
        ..Config::default()
    };
    let pools = POOLS
        .iter()
        .zip(0u32..)
        .map(|((a, b, pips), n)| {
            let key = PoolKey::sorted((id(*a), t(*a)), (id(*b), t(*b)), fee(*pips)).unwrap();
            let tier = config.fee_tier(*pips).unwrap();
            let pool = PoolState {
                token0: key.token0,
                token1: key.token1,
                fee: key.fee,
                tick_spacing: tier.tick_spacing,
                sqrt_price_x96: alloy_primitives::U256::ONE << 96,
                tick: 0,
                liquidity: 0,
                fee_growth_global0_x128: alloy_primitives::U256::ZERO,
                fee_growth_global1_x128: alloy_primitives::U256::ZERO,
                reserve0: 0,
                reserve1: 0,
                created_event: EventId(0),
            };
            (PoolId(n), pool)
        })
        .collect();
    let changes = Changes {
        config: Some(config),
        counters: Some(IdCounters {
            next_token_id: TokenId(5),
            next_pool_id: PoolId(5),
            ..IdCounters::default()
        }),
        tokens: [A, B, C, D, E]
            .iter()
            .map(|x| (id(*x), token_info(t(*x))))
            .collect(),
        pools,
        ..Changes::default()
    };
    let mut store = MemStore::default();
    apply(&mut store, &changes).unwrap();
    store
}

fn path(hops: &[(u8, u32)]) -> Vec<PathKey> {
    hops.iter()
        .map(|(token, fee)| PathKey {
            intermediary_token: t(*token),
            fee: *fee,
        })
        .collect()
}

fn exact_in(token_in: u8, hops: &[(u8, u32)]) -> RouteRequest {
    RouteRequest::ExactInput {
        token_in: t(token_in),
        path: path(hops),
    }
}

fn exact_out(hops: &[(u8, u32)], token_out: u8) -> RouteRequest {
    RouteRequest::ExactOutput {
        token_out: t(token_out),
        path: path(hops),
    }
}

fn check(request: &RouteRequest) -> Result<ValidatedRoute, RouteError> {
    validate(request, &store())
}

/// The forward chain A, B, C, D, E as hops of exact input from A.
const FORWARD: [(u8, u32); 4] = [(B, 3_000), (C, 3_000), (D, 500), (E, 3_000)];

#[test]
fn routes_of_1_to_4_hops_in_both_modes() {
    for hops in 1..=4 {
        let route = check(&exact_in(A, &FORWARD[..hops])).unwrap();
        let tokens: Vec<_> = [A, B, C, D, E][..=hops].iter().map(|x| id(*x)).collect();
        assert_eq!(route.tokens(), tokens.as_slice());
        assert_eq!(route.mode(), SwapMode::ExactInput);
        assert_eq!(route.hops().len(), hops);
        for (n, hop) in route.hops().iter().enumerate() {
            assert_eq!(hop.pool, PoolId(u32::try_from(n).unwrap()));
            assert!(hop.zero_for_one);
            assert_eq!((hop.token_in, hop.token_out), (tokens[n], tokens[n + 1]));
        }
        // The same tokens backwards: exact output into A, every hop selling token1.
        let back: Vec<(u8, u32)> = (0..hops)
            .rev()
            .map(|n| ([A, B, C, D, E][n + 1], FORWARD[n].1))
            .collect();
        let route = check(&exact_out(&back, A)).unwrap();
        assert_eq!(route.mode(), SwapMode::ExactOutput);
        let reversed: Vec<_> = tokens.iter().rev().copied().collect();
        assert_eq!(route.tokens(), reversed.as_slice());
        assert!(route.hops().iter().all(|hop| !hop.zero_for_one));
    }
}

#[test]
fn route_through_a_second_pool_of_the_same_tokens_uses_its_fee() {
    let route = check(&exact_in(A, &[(C, 500)])).unwrap();
    assert_eq!(route.hops()[0].pool, PoolId(4));
    assert_eq!(
        check(&exact_in(A, &[(C, 3_000)])),
        Err(RouteError::PoolNotFound {
            token0: t(A),
            token1: t(C),
            fee: 3_000,
        })
    );
}

#[test]
fn empty_path_is_refused() {
    assert_eq!(check(&exact_in(A, &[])), Err(RouteError::EmptyPath));
    assert_eq!(check(&exact_out(&[], A)), Err(RouteError::EmptyPath));
}

#[test]
fn five_hops_are_refused() {
    let hops = [(B, 3_000), (C, 3_000), (D, 500), (E, 3_000), (X, 3_000)];
    assert_eq!(
        check(&exact_in(A, &hops)),
        Err(RouteError::TooManyHops { hops: 5 })
    );
    assert_eq!(
        check(&exact_out(&hops, A)),
        Err(RouteError::TooManyHops { hops: 5 })
    );
}

/// The old swap check compared `len() as u8`, so 256 hops counted as 0, 257 as 1 and 260
/// as 4. The count here is the full length.
#[test]
fn hardening_60_hop_count_compared_as_usize() {
    for hops in [256usize, 257, 260, 1_000] {
        let long: Vec<(u8, u32)> = (0..hops).map(|_| (B, 3_000)).collect();
        assert_eq!(
            check(&exact_in(A, &long)),
            Err(RouteError::TooManyHops { hops })
        );
        assert_eq!(
            check(&exact_out(&long, A)),
            Err(RouteError::TooManyHops { hops })
        );
    }
}

/// The old quote had the same `as u8` check and let 257 to 260 hops through. Quotes use
/// this one validator, so every such length is refused in both modes, whatever the tokens.
#[test]
fn hardening_68_257_to_260_hops_refused() {
    let cycle = [(B, 3_000), (C, 3_000), (D, 500), (E, 3_000), (A, 3_000)];
    for hops in 257..=260 {
        let long: Vec<(u8, u32)> = cycle.iter().copied().cycle().take(hops).collect();
        assert_eq!(
            check(&exact_in(A, &long)),
            Err(RouteError::TooManyHops { hops })
        );
        assert_eq!(
            check(&exact_out(&long, A)),
            Err(RouteError::TooManyHops { hops })
        );
    }
}

#[test]
fn every_token_must_be_approved() {
    assert_eq!(
        check(&exact_in(X, &[(B, 3_000)])),
        Err(RouteError::TokenNotApproved(t(X)))
    );
    assert_eq!(
        check(&exact_in(A, &[(X, 3_000)])),
        Err(RouteError::TokenNotApproved(t(X)))
    );
    assert_eq!(
        check(&exact_in(A, &[(B, 3_000), (X, 3_000), (C, 3_000)])),
        Err(RouteError::TokenNotApproved(t(X)))
    );
    assert_eq!(
        check(&exact_out(&[(X, 3_000)], A)),
        Err(RouteError::TokenNotApproved(t(X)))
    );
    assert_eq!(
        check(&exact_out(&[(A, 3_000)], X)),
        Err(RouteError::TokenNotApproved(t(X)))
    );
    // Approval is checked before repeats.
    assert_eq!(
        check(&exact_in(X, &[(X, 3_000)])),
        Err(RouteError::TokenNotApproved(t(X)))
    );
}

#[test]
fn fee_must_be_a_tier() {
    assert_eq!(
        check(&exact_in(A, &[(B, 3_001)])),
        Err(RouteError::FeeTierNotFound { fee: 3_001 })
    );
    assert_eq!(
        check(&exact_out(&[(A, 3_000), (B, 100)], C)),
        Err(RouteError::FeeTierNotFound { fee: 100 })
    );
}

#[test]
fn pool_must_exist() {
    // The 1% tier exists, but no pool uses it.
    assert_eq!(
        check(&exact_in(B, &[(A, 10_000)])),
        Err(RouteError::PoolNotFound {
            token0: t(A),
            token1: t(B),
            fee: 10_000,
        })
    );
    assert_eq!(
        check(&exact_out(&[(E, 3_000)], A)),
        Err(RouteError::PoolNotFound {
            token0: t(A),
            token1: t(E),
            fee: 3_000,
        })
    );
}

#[test]
fn liquidity_is_not_checked_here() {
    let route = check(&exact_in(A, &[(B, 3_000)])).unwrap();
    assert_eq!(store().pool(route.hops()[0].pool).unwrap().liquidity, 0);
}

/// Looping routes (the input token comes back) are refused in both modes, 2 to 4 hops.
#[test]
fn finding_1_cyclic_route_rejected() {
    let loops: [&[(u8, u32)]; 3] = [
        &[(B, 3_000), (A, 3_000)],
        &[(B, 3_000), (C, 3_000), (A, 500)],
        &[(B, 3_000), (C, 3_000), (B, 3_000), (A, 3_000)],
    ];
    for hops in loops {
        let looped = check(&exact_in(A, hops)).unwrap_err();
        assert!(matches!(looped, RouteError::RepeatedToken(_)), "{hops:?}");
    }
    let out_loops: [&[(u8, u32)]; 3] = [
        &[(A, 3_000), (B, 3_000)],
        &[(A, 3_000), (B, 3_000), (C, 500)],
        &[(A, 3_000), (B, 3_000), (C, 500), (D, 3_000)],
    ];
    for hops in out_loops {
        assert_eq!(
            check(&exact_out(hops, A)),
            Err(RouteError::RepeatedToken(t(A))),
            "{hops:?}"
        );
    }
    assert_eq!(
        check(&exact_in(A, &[(B, 3_000), (A, 3_000)])),
        Err(RouteError::RepeatedToken(t(A)))
    );
}

/// A pool used twice, the second time in the other direction, repeats a token.
#[test]
fn finding_c2_same_pool_twice_rejected() {
    let there_and_back = [(B, 3_000), (C, 3_000), (B, 3_000)];
    assert_eq!(
        check(&exact_in(A, &there_and_back)),
        Err(RouteError::RepeatedToken(t(B)))
    );
    let out = [(A, 3_000), (B, 3_000), (C, 3_000)];
    assert_eq!(
        check(&exact_out(&out, B)),
        Err(RouteError::RepeatedToken(t(B)))
    );
    // The same pair through two different pools also repeats a token.
    assert_eq!(
        check(&exact_in(A, &[(C, 500), (B, 3_000), (A, 3_000)])),
        Err(RouteError::RepeatedToken(t(A)))
    );
    // Any repeat, at any place, for every length and in both modes: every list of 2 to 5
    // tokens out of five.
    let store = store();
    for len in 2..=5 {
        for tokens in token_lists(len) {
            let repeat = tokens
                .iter()
                .enumerate()
                .find(|&(i, x)| tokens[..i].contains(x))
                .map(|(_, x)| t(*x));
            let forward: Vec<(u8, u32)> = tokens[1..].iter().map(|x| (*x, 3_000)).collect();
            let backward: Vec<(u8, u32)> = tokens[..len - 1].iter().map(|x| (*x, 3_000)).collect();
            let results = [
                validate(&exact_in(tokens[0], &forward), &store),
                validate(&exact_out(&backward, tokens[len - 1]), &store),
            ];
            for result in results {
                match repeat {
                    Some(token) => {
                        assert_eq!(result, Err(RouteError::RepeatedToken(token)), "{tokens:?}")
                    }
                    None => assert!(
                        !matches!(result, Err(RouteError::RepeatedToken(_))),
                        "{tokens:?}"
                    ),
                }
            }
        }
    }
}

/// Every list of `len` tokens out of A to E.
fn token_lists(len: usize) -> Vec<Vec<u8>> {
    (0..len).fold(vec![Vec::new()], |lists, _| {
        lists
            .into_iter()
            .flat_map(|list| {
                [A, B, C, D, E].into_iter().map(move |x| {
                    let mut longer = list.clone();
                    longer.push(x);
                    longer
                })
            })
            .collect()
    })
}

/// For exact output, the route's output token is the token the caller asked for, never the
/// input token, for every length.
#[test]
fn finding_c1_exact_output_token_out() {
    let chain = [A, B, C, D, E];
    for hops in 1..=4 {
        let entries: Vec<(u8, u32)> = (0..hops).map(|n| (chain[n], FORWARD[n].1)).collect();
        let route = check(&exact_out(&entries, chain[hops])).unwrap();
        assert_eq!(route.token_out(), id(chain[hops]));
        assert_eq!(route.token_in(), id(A));
        assert_ne!(route.token_in(), route.token_out());
        assert_eq!(route.hops().last().unwrap().token_out, route.token_out());
        assert_eq!(route.hops()[0].token_in, route.token_in());
    }
}

/// The route's ends are exactly the tokens the arguments name.
#[test]
fn finding_c1_route_ends_match_args() {
    let request = exact_in(E, &[(D, 3_000), (C, 500)]);
    let route = check(&request).unwrap();
    assert_eq!((route.token_in(), route.token_out()), (id(E), id(C)));
    assert_eq!(request.mode(), SwapMode::ExactInput);
    assert_eq!(request.path().len(), 2);
    let request = exact_out(&[(D, 500), (C, 3_000)], B);
    let route = check(&request).unwrap();
    assert_eq!((route.token_in(), route.token_out()), (id(D), id(B)));
    assert_eq!(route.tokens(), &[id(D), id(C), id(B)]);
    assert_eq!(request.mode(), SwapMode::ExactOutput);
    let hops: Vec<(PoolId, bool)> = route
        .hops()
        .iter()
        .map(|hop| (hop.pool, hop.zero_for_one))
        .collect();
    assert_eq!(hops, vec![(PoolId(2), false), (PoolId(1), false)]);
}

#[test]
fn swap_mode_round_trips_and_refuses_damage() {
    for mode in [SwapMode::ExactInput, SwapMode::ExactOutput] {
        assert_eq!(
            minicbor::decode::<SwapMode>(&minicbor::to_vec(mode).unwrap()).unwrap(),
            mode
        );
        crate::store::testing::refuses_damaged_copies(&mode);
    }
}

/// The old uniqueness check compared (pool, direction), so a pool used once each way passed.
#[test]
fn hardening_7_a_pool_in_both_directions_is_refused() {
    assert_eq!(
        check(&exact_in(A, &[(B, 3_000), (A, 3_000)])),
        Err(RouteError::RepeatedToken(t(A)))
    );
    assert_eq!(
        check(&exact_out(&[(B, 3_000), (A, 3_000)], B)),
        Err(RouteError::RepeatedToken(t(B)))
    );
}

/// A route that ends on its own input token is refused, so a debit and a credit of one
/// balance never come from the same route.
#[test]
fn hardening_11_route_back_to_its_input_token_is_refused() {
    assert_eq!(
        check(&exact_in(A, &[(A, 3_000)])),
        Err(RouteError::RepeatedToken(t(A)))
    );
    assert_eq!(
        check(&exact_out(&[(B, 3_000)], B)),
        Err(RouteError::RepeatedToken(t(B)))
    );
    assert_eq!(
        check(&exact_in(A, &[(B, 3_000), (C, 3_000), (A, 500)])),
        Err(RouteError::RepeatedToken(t(A)))
    );
}

/// The old builder took every hop's direction from the route's first token and never
/// checked that a hop starts where the one before ended. Here each hop's direction comes
/// from its own input, and the hops form one chain.
#[test]
fn hardening_63_each_hop_direction_comes_from_its_own_input() {
    let store = store();
    // B to A sells token1 of pool A-B; A to C then sells token0 of pool A-C.
    let route = validate(&exact_in(B, &[(A, 3_000), (C, 500)]), &store).unwrap();
    let directions: Vec<bool> = route.hops().iter().map(|hop| hop.zero_for_one).collect();
    assert_eq!(directions, vec![false, true]);
    for hop in route.hops() {
        let pool = store.pool(hop.pool).unwrap();
        assert_eq!(hop.zero_for_one, hop.token_in == pool.token0);
    }
    for pair in route.hops().windows(2) {
        assert_eq!(pair[0].token_out, pair[1].token_in);
    }
}

/// The old quote skipped checks the swap made, so a router could plan a route the swap then
/// refused. Quote and swap share this validator, and it reads only tokens, tiers and pools:
/// the live store and a scratch overlay of it give the same answer.
#[test]
fn hardening_67_quote_and_swap_share_one_validator() {
    let store = store();
    let overlay = crate::store::Overlay::new(&store);
    let requests = [
        exact_in(A, &FORWARD),
        exact_out(&[(A, 3_000), (B, 3_000)], C),
        exact_in(A, &[(B, 3_000), (A, 3_000)]),
        exact_in(A, &[(B, 3_000), (C, 3_000), (B, 3_000)]),
        exact_in(A, &[(E, 3_000)]),
    ];
    for request in &requests {
        assert_eq!(validate(request, &overlay), validate(request, &store));
    }
    // A pool without liquidity is a valid hop: liquidity is the engine's business.
    assert!(validate(&requests[0], &store).is_ok());
}

/// token in and token out are the ends of the validated token list and match the tokens the
/// caller named, in both modes and for every length.
#[test]
fn hardening_85_token_in_and_out_come_from_the_route_ends() {
    let chain = [A, B, C, D, E];
    for hops in 1..=4 {
        let forward = check(&exact_in(A, &FORWARD[..hops])).unwrap();
        let entries: Vec<(u8, u32)> = (0..hops).map(|n| (chain[n], FORWARD[n].1)).collect();
        let backward = check(&exact_out(&entries, chain[hops])).unwrap();
        for route in [&forward, &backward] {
            assert_eq!(Some(&route.token_in()), route.tokens().first());
            assert_eq!(Some(&route.token_out()), route.tokens().last());
            assert_eq!(
                route.hops().first().map(|hop| hop.token_in),
                Some(route.token_in())
            );
            assert_eq!(
                route.hops().last().map(|hop| hop.token_out),
                Some(route.token_out())
            );
        }
        assert_eq!(forward.token_in(), id(A));
        assert_eq!(backward.token_out(), id(chain[hops]));
    }
}

/// The old swap took the output's withdrawal fee once per hop. Each hop here names the two
/// tokens it moves, which are exactly its pool's tokens in its direction, so any lookup by
/// token (the ledger fee of the output token) uses the token that moves.
#[test]
fn hardening_86_each_hop_names_the_tokens_it_moves() {
    let store = store();
    for request in [
        exact_in(A, &FORWARD),
        exact_out(&[(E, 3_000), (D, 500), (C, 3_000)], B),
    ] {
        let route = validate(&request, &store).unwrap();
        for hop in route.hops() {
            let pool = store.pool(hop.pool).unwrap();
            let moved = if hop.zero_for_one {
                (pool.token0, pool.token1)
            } else {
                (pool.token1, pool.token0)
            };
            assert_eq!((hop.token_in, hop.token_out), moved);
        }
    }
}
