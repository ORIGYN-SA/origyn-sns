# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Versions

### [unreleased]

#### Added

- **The canister.** Swapic DEX, a Uniswap-style DEX with all pools in one canister, controlled by the ORIGYN SNS from its first install. This first part holds the state and the public interface; trading comes in later releases.
- **Install and upgrade by SNS proposal.** The first install takes the `Init` argument: the SNS governance canister (with `test_mode = false` it must be ORIGYN's, or the install traps), zero to three guardian keys, one to sixteen fee tiers, the limits and a commit hash of at most 64 bytes. Every later version is an upgrade with the `Upgrade` argument. An upgrade reads the stored layout version before anything else; when it does not know that layout it traps, so the old code keeps running.
- **Every row in stable memory.** Nothing is kept on the heap between calls, so an upgrade has no state to save or load.
- **Event log.** Every change appends one event that names the hash of the one before it. The hash of the last event is the canister's certified data, so anyone can download the log with `get_event_bytes`, check the chain against the certified hash and rebuild the state from it. `get_events` shows the same events decoded.
- **Queries:** `get_config`, `get_tokens`, `get_ticks`, `get_balances`, `get_transfer`, `get_transfers`, `get_events` and `get_event_bytes`. Lists are paged; a page of events also stops at about 1.5 MB.
- **Metrics and logs** at `/metrics` and `/logs` through `http_request`.
