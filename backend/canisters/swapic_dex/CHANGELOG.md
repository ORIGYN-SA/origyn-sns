# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Versions

### [unreleased]

### [1.0.0]

The first release (tag `swapic_dex-v1.0.0-install`). The ORIGYN pipeline key installs it into the empty canister `gcykj-wiaaa-aaaam-qjw7q-cai`, and a RegisterDappCanisters vote, which names its module hash, hands the canister to the ORIGYN SNS.

#### Added

- **The canister.** Swapic DEX, a Uniswap v3 style DEX with concentrated liquidity and all pools in one canister, controlled by the ORIGYN SNS once that vote passes. It installs with every switch running and no approved token, so nothing can trade until an SNS vote approves tokens; the pipeline proposes that vote only once SNS root alone controls the canister.
- **Install argument.** `test_mode = false`, so the install traps unless `sns_governance` is ORIGYN's governance canister `lnxxh-yaaaa-aaaaq-aadha-cai`; one guardian key, the production pipeline key of `scripts/canister-deploy/swapic_dex-guardians-ic.did`, which only the pipeline's pause button uses; the fee tiers 0.01%, 0.05%, 0.3% and 1% (tick spacings 1, 10, 60 and 200); the default limits. Every later version is an upgrade with the `Upgrade` argument. An upgrade reads the stored layout version before anything else; when it does not know that layout it traps, so the old code keeps running.
- **Swaps.** `swap` along a route of one to four pools, exact input or exact output, with a minimum out or maximum in and an optional deadline. The input comes from the caller's wallet (ICRC-2 approval) or the caller's DEX balance; the output goes to a wallet or a DEX balance. A swap that cannot run after its deposit landed sends the deposit back. `quote` and `quote_many` price routes without trading.
- **Liquidity.** `create_pool` (two approved tokens, a fee tier, a starting price), `open_position`, `add_liquidity`, `remove_liquidity` and `collect_fees`, with Uniswap v3's math. Positions have numbers that are never used twice.
- **DEX balances.** `deposit` and `withdraw`. Every ledger call is recorded before it is made. A transfer whose reply was lost is sent again when the token's ledger runs DFINITY's code, and otherwise waits until an upgrade argument (`resolve_transfers`) records its outcome, as voters checked it on the ledger. A ledger that stops answering closes only its own token until it answers again.
- **SNS actions.** Three functions, each with a validator that checks the payload and writes the text voters read: settings (approve tokens, add fee tiers, set the protocol fee and the limits, read a token's fee again), safety (guardian keys, pause or unpause one token or the switches) and treasury (send protocol fees). The launch registers settings and safety; treasury is registered the day the protocol fee is turned on. An action refused at execution writes nothing, so the proposal shows as failed.
- **Guardian keys.** Zero to three keys that can pause the switches or one token, and do nothing else. Only an SNS vote unpauses.
- **Cost limits.** Each call's work is capped (swap steps, quote steps, routes, pages, transfers in flight). User calls are checked before they run, for free: queries sent as updates are refused, and a swap that would fail or would cost more than its budget is refused before it runs.
- **Every row in stable memory.** Nothing is kept on the heap between calls, so an upgrade has no state to save or load. When the event log is nearly full, swaps, deposits, new pools, new positions, added liquidity and partial removals are refused, while withdrawals, full removals and fee collections still work.
- **Event log.** Every change appends one event that names the hash of the one before it. The hash of the last event is the canister's certified data, so anyone can download the log with `get_event_bytes`, check the chain against the certified hash and rebuild the state from it. `get_events` shows the same events decoded.
- **Queries:** `get_config`, `get_tokens`, `get_pool`, `get_pools`, `get_position`, `get_positions`, `get_ticks`, `get_balances`, `get_transfer`, `get_transfers`, `get_events` and `get_event_bytes`. Lists are paged; a page of events also stops at about 1.5 MB. ICRC-21 consent messages describe the DEX's calls before a wallet signs them.
- **Metrics and logs** at `/metrics` and `/logs` through `http_request`.
- **Check tool** (`backend/canisters/swapic_dex/check`, outside the canister): `verify` rebuilds the state from the certified event log and compares it with every live query, `solvency` compares each token's ledger balance with the DEX's books, and `ledgers` checks each approved ledger's code and controllers.
