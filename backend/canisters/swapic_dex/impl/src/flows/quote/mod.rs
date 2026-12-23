//! The `quote` and `quote_many` calls: what a swap of each route would take and give, from
//! the route checks of `swap` and the same engine, which `ops::quote` runs on the store as
//! it is, writing nothing. They change nothing, so they answer as queries and as replicated
//! calls alike; the step budgets cap what one call costs the DEX.

use swapic_dex_api_canister::quote::{QuoteOk, Response as QuoteResponse};
use swapic_dex_api_canister::quote_many::Response as QuoteManyResponse;
use swapic_dex_api_canister::{QuoteArgs, SwapFailure};
use swapic_dex_core::ops;
use swapic_dex_core::pool::StepBudget;
use swapic_dex_core::store::Store;

use super::checks::{check_quote, Refusal};
use crate::wire::{hop_results, internal_error, nat_from_u128, swap_failure};

/// The `quote` method: one route, with the steps of one swap (`max_swap_steps`).
pub fn quote(store: &impl Store, args: &QuoteArgs) -> QuoteResponse {
    let mut budget = StepBudget::new(store.config().limits.max_swap_steps);
    price(store, args, &mut budget)
}

/// The `quote_many` method: one entry per route, in order. The first `max_quote_routes`
/// routes share `max_quote_steps`, and each also gets at most `max_swap_steps`, so a quote
/// never prices a route that a swap would refuse. A route that needs more than
/// `max_swap_steps` gets `TooManySteps`, as its swap would; one that runs out of the shared
/// steps left gets `QuoteStepsUsedUp`. A list longer than its byte cap
/// (`limits::ArgClass::QuoteMany`, twice twenty four-hop routes, the most `max_quote_routes`
/// may be) is refused whole before this runs; in a list within it, every route past
/// `max_quote_routes` gets `TooManyRoutes`.
pub fn quote_many(store: &impl Store, routes: &[QuoteArgs]) -> QuoteManyResponse {
    let limits = store.config().limits;
    let priced = usize::try_from(limits.max_quote_routes).unwrap_or(usize::MAX);
    let too_many = SwapFailure::TooManyRoutes {
        max: limits.max_quote_routes,
        len: u64::try_from(routes.len()).unwrap_or(u64::MAX),
    };
    let mut steps_left = limits.max_quote_steps;
    let mut answers: Vec<_> = routes
        .iter()
        .take(priced)
        .map(|route| {
            let shared_short = steps_left < limits.max_swap_steps;
            let mut budget = StepBudget::new(steps_left.min(limits.max_swap_steps));
            let answer = price(store, route, &mut budget);
            steps_left = steps_left.saturating_sub(budget.used());
            match answer {
                Err(SwapFailure::TooManySteps { .. }) if shared_short => {
                    Err(SwapFailure::QuoteStepsUsedUp {
                        limit: limits.max_quote_steps,
                    })
                }
                answer => answer,
            }
        })
        .collect();
    let past_cap = routes.len().saturating_sub(answers.len());
    answers.extend(std::iter::repeat_n(Err(too_many), past_cap));
    answers
}

/// One route priced with `budget`.
fn price(
    store: &impl Store,
    args: &QuoteArgs,
    budget: &mut StepBudget,
) -> Result<QuoteOk, SwapFailure> {
    let checked = check_quote(store, args).map_err(Refusal::into_failure)?;
    let quote = ops::quote(store, &checked.route, checked.amount, budget)
        .map_err(|failure| swap_failure(failure, store))?;
    let hops = hop_results(&quote.hops, store)
        .ok_or_else(|| internal_error::<SwapFailure>(&("a quoted pool has no row", &quote)))?;
    Ok(QuoteOk {
        amount_in: nat_from_u128(quote.amount_in),
        amount_out: nat_from_u128(quote.amount_out),
        hops,
    })
}

#[cfg(test)]
mod tests;
