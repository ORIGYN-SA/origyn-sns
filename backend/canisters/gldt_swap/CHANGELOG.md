# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Versions

### [2.2.1] - 2026-12-11

#### Fixed

- **The swap log's archive job no longer makes other calls trap (audit finding A1).** The ICRC-3 library's archive job held the swap log's lock across each call to the archive canister, every 10 minutes while blocks waited. On the IC a second attempt to take that lock traps, so meanwhile a swap that logged trapped, after its mint or burn, and was left to the settlement and an SNS resolution; the hourly cleanup of the log trapped; and the log queries trapped. gldt_swap now runs its own archive job, one block at a time, and takes the lock only for the steps that read or change the log, never across a call. The archive manager stays in the log; the calls go through a copy of it, made once per run, and after each block what the copy changed (a new archive canister, the block ranges) is written back and the archived block leaves the log. A block stays in the log until it is archived, so reads of the log stay right during the call. One run goes at a time. A run that traps after a call still writes back what its copy changed, so an archive canister it made is not lost; the block stays in the log for the next run. The cleanup job is the library's, which takes the lock only while it runs. In a PocketIC test across 3 hours, gldt_swap's timers trapped 20 times before and not once now, and across the gldt_swap test suite 47 times before and not once now.

### [2.2.0] - 2026-12-11

#### Upgrade note

- **Swaps from 2.1.2 that reserve their NFT wait for a person, once, on this upgrade.** 2.1.2 set a reverse swap `Burned` once its fee was taken, before the burn, and a failed burn left it `Burned`: `Burned` did not mean burned. Each such swap, active or failed, goes back to `Init`. And 2.1.2 reserved no NFT of a failed swap, so another swap may have taken it, and who holds it no longer tells whether the swap's user got it. So every swap that reserves its NFT after the upgrade waits for an SNS resolution, with its reason, listed in `get_bridge_status`, and the upgrade raises one critical alert for all of them. On 2026-12-08 mainnet had none: its 15 failed swaps are reverse swaps whose fee transfer failed (`BurnFailed`), which reserve nothing. Count them again with `get_failed_swaps` right before the upgrade proposal.
- **Every upgrade reads the last `confirmations` blocks below each scraper cursor again.** 2.1.2 moved the cursor with the head of one node, so a reorg may have put a burn into a block the cursor had passed. Each upgrade moves the cursor of every open chain back `confirmations` blocks, never below its start block, and the next scrape reads them again. It asks for the burn ids from the next one not saved, so saved burns do not come back. A window 2.1.2 left open is dropped: the burns it saved stay saved, and the next scrape goes on from the next burn id.

#### Fixed

- **The supply balancer no longer mints the value of a stuck swap's NFT (audit finding M.1).** A swap can end half way: a forward swap whose NFT came in but whose GLDT was neither minted nor the NFT given back, or a reverse swap whose GLDT was burned but whose NFT was neither sent nor the GLDT given back. gldt_swap then holds an NFT with no GLDT out for it, and the balancer counted it as gold and minted its value to the fee account, up to 100 GLDT a run. Such a swap now reserves its NFT until it is settled: the balancer leaves it out of the gold, `get_available_nfts` and `get_available_nfts_for_canister` no longer list it, and no swap may take it, as no swap may take the NFT of a swap still active. A swap that ended in `Init` reserves its NFT too: it ends there only when its call trapped after sending a transfer, so what moved is not known. The 15 failed swaps on mainnet are reverse swaps whose fee transfer failed, so nothing moved and none reserves its NFT.
- **A burn on Ethereum or Base is read only once both providers show it confirmed (audit finding M.3).** The head block comes from one node asking one endpoint, so a head reported up to the confirmations too high moved the scraper onto the newest block, where a reorg can still undo a burn that would then have been minted on ICP. The head now only picks the block a scrape reads, `head` minus a margin: 2 blocks on Ethereum (24 s), 50 on Base (10 s at 0.2 s a block), never more than half the confirmations. Every call through the EVM RPC canister names a fixed block, never the newest one. The scrape reads `bridgeInfo()` at its block through Multicall3's `tryBlockAndAggregate`, whose answer also names the block the call ran in, and goes on only if both providers name the block asked for: the block exists, so the block `confirmations` below it is confirmed. This does not rest on how a provider treats a block it does not have: one that refuses the call (geth answers "header not found", the OP Stack nodes of Base "block not found") fails the scrape, and one that ran it in another block fails it with a critical alert at most once a day, as does a chain with no Multicall3. With no new burn, the cursor moves to the confirmed block and the supply reading to the block read. With new burns, `eth_getLogs` reads them from the block after the cursor to the block read, and the burns at or below the confirmed block are saved; a newer one is saved by a later scrape, and until then the supply reading counts it as not burned. A scrape whose block the providers do not have yet, or whose logs miss a burn the count shows, fails and doubles an extra margin, up to about 2 minutes of blocks (10 on Ethereum, 600 on Base); an hour after the last such failure the extra margin halves. A burn waits the margin longer than before. The calls are those of 2.1.2: one `eth_call` a scrape with no new burn, plus one `eth_getLogs` per 50 new burns; a scrape more than 500 blocks past the cursor with new burns makes one more `eth_call`, the same Multicall3 read at the block 500 past the cursor, and reads up to there.
- **Burns saved by a scrape that stops early count once in the supply guard (audit finding A5).** A scrape saves burns up to the first one that is not confirmed yet and keeps the supply reading it had unless it read every new burn id. That reading still counted the burns it saved, and the unminted total counted them again, so about 50 burns waiting at once, or more than one scrape reads, held every mint on both chains until a scrape read them all: anyone could keep that going with 1 GLDT burns. 2.1.2 did the same while a window spanned scrapes, after about 1,000 burns. A scrape now reads every new burn id, in up to 20 logs calls of `log_batch_size` ids (50 on mainnet), past the first burn that is not confirmed, and takes a new reading. It makes extra logs calls only when the new ids fill more than one batch and a batch before the last holds a burn that is not confirmed: each costs about 6B cycles, and a burn's logs are read at most twice. A batch read only for its amounts that fails ends the reading, not the scrape. A burn saved by a scrape that takes no new reading leaves the reading only when the reading counted it as not saved, at or below its block. A burn after that block stays in it: it may burn GLDT claimed after the reading, which the reading never counted, and taking it off would let the guard see less than there is. Only more than 20 batches of new burns at once (1,000 on mainnet), or a failed batch read only for its amounts, still hold mints, until a scrape reads every id.
- **A mint or burn whose answer was lost is sent again, and runs once (audit finding A2).** A swap call took any failed call as nothing done. When the ledger had minted or burned and only the answer was lost, a forward swap gave the NFT back to a user who also had the GLDT, and a reverse swap ended `BurnFailed` with the user's GLDT burned and no NFT sent. A forward swap now mints, and a reverse swap burns, one transfer per swap, with the memo `GLDT-MT` or `GLDT-BN` and the swap index, and a `created_at_time` stored in the step that sends it. A transfer with no answer that settles it leaves the swap `NftTransferredFrom` or `Init`, holding its NFT, and the settlement sends the same transfer again: the ledger answers `Duplicate` if the first one went through. The forward swap is then `Complete`; the reverse swap is `Burned` and refunded, as its NFT was not sent, or `BurnFailed` when the ledger refuses the burn. A swap whose call trapped after its mint or burn is settled the same way, where it waited for a person before. The swap fee is one transfer per ledger for all of a call's swaps, and is kept when a swap fails after its burn was sent. An answer of the NFT canister that does not say whether a forward swap's NFT moved, one error for the whole batch or no result for the NFT, now leaves the swap `Init`, holding the NFT, and the settlement asks the NFT canister who holds it. It ended `NftTransferFromFailed`, closed, though the NFT may have come in.
- **An argument over 4 KB is refused before it is read (audit finding A4).** Candid reads a `nat` in time that grows with the square of its length, and nothing limited it: one free call with a 100 KB NFT id cost gldt_swap about 100B cycles and the canister about 20 rounds, and a method with no argument read an extra one the same way. `inspect_message` now refuses a user's message whose argument is over 4 KB before the canister accepts it, at no cost to it, and every method open to all callers has a guard that refuses the same argument from another canister or in a replicated query, before reading it. Authorized principals and the bridge's SNS governance may send more. A swap of 100 NFTs takes about 1.5 KB. A caller's NFTs of an unknown canister are no longer written to the log.
- **Made-up NFT ids no longer block swaps (audit finding A7).** A call held its NFTs before asking whether they existed, and at most 100 NFTs could be held at once: a free call naming 100 made-up NFTs made every other swap, `recover_stuck_swap` and the settlement job fail with "too busy" while it ran. There is no such limit now, only one call per NFT. A reverse swap now takes its fee first, before it holds an NFT or records a swap, and refuses an NFT another call holds before taking it. When the swap then stops before any GLDT is burned, because another call took one of its NFTs meanwhile or gldt_swap does not hold one, the fee is refunded less the refund's ledger fee, with the memo `GLDT-FR` and the fee's id; the fee has the memo `GLDT-FE` and the same id. A fee or refund call with no answer is sent once more with the same arguments; one whose outcome is still not known raises a critical alert. The swap fee job moves the fee account's balance less every fee a swap may still refund. At most 100 reverse swap calls ask the ledger for their fee at once; another is told to try again in a few seconds. The 100 bridge calls at once stay, for the same reason as the 100 fee calls: without such a limit, enough free calls could take every slot gldt_swap has for calls to the ledger.
- **A swap that moved nothing leaves no record (audit finding A17).** A reverse swap with no allowance, and a forward swap of an NFT gldt_swap may not take, ended `BurnFailed` or `NftTransferFromFailed` and stayed among the failed swaps for good: anyone could add them at no cost, 15 are on mainnet. A reverse swap whose fee the ledger refuses now records nothing, and a forward swap whose NFT the NFT canister refuses to move is removed and left out of the ids the call returns. A swap stopped by an owner check or an ICRC-3 transaction that could not be prepared is removed too.
- **Stuck swaps are undone (audit finding M.2).** Nothing ever retried a swap that ended half way, so its user waited for a manual fix. A settlement job now runs every hour on the failed swaps that are not settled and undoes each one: a forward swap gives the NFT back to its user, a reverse swap refunds the GLDT it burned. The swap fee is kept, as when a reverse swap fails in its own call. Each attempt first asks the NFT canister who owns the NFT. A reserved NFT can leave gldt_swap only through its own swap's transfer to the user: when the user holds it, the swap is closed with nothing sent; when anyone else does, the swap waits for a person, who finds out where it went. After 12 of its own attempts that did not settle a swap, the job stops retrying it with a critical alert; `recover_stuck_swap` calls do not count towards them. Swaps that trapped calls left active are swept into the failed swaps first, so the job and `recover_stuck_swap` see them. The settlement never brings an NFT in, and a burn it sends again only takes the GLDT of an NFT the balancer already leaves out, so during a balancer run it can only make the balancer mint less.
- **A refund is never paid twice.** A refund is an `icrc1_transfer` from the minting account with the memo `GLDT-RF` and the swap index, and a `created_at_time` fixed in the step that sets the swap `NftTransferFailed`, before any call. A call with no answer, or a trap after it, is retried with the same arguments, and the ledger answers `Duplicate` if it minted. A reverse swap's own refund now goes the same way, one transfer per swap, instead of one transfer per ledger with no memo and no `created_at_time`. It also asks the NFT canister first who owns the NFT, as the settlement does: an error reply to a batch transfer fails every NFT of the batch, including one that moved, and such a swap is now `Complete` when its user holds the NFT, instead of refunded on top of it. A refund records that its call went out, apart from its timestamp: a timestamp fixed before any call is not a refund, so the first call's refusal takes a new timestamp next time, and an NFT found with its user closes the swap. The job's 12 hourly attempts stay inside the ledger's 24 hour deduplication window; a refund whose outcome is still unknown when the window passes waits for a person.
- **Some swaps wait for a person, with one critical alert each, and are listed in `get_bridge_status` until settled**: a forward swap in `NftTransferredFrom` or a reverse swap in `Init` with no stored mint or burn timestamp, whose mint, fee or burn may have been sent and whose outcome a trap hid (a swap from 2.1.2, or a reverse swap whose call trapped after its fee and before its burn); a reverse swap in `NftTransferFailed` whose refund 2.1.2 sent without a fixed timestamp; a swap whose mint, burn or refund outcome is still unknown when the ledger's deduplication window passes; and a reverse swap whose NFT reached its user while a refund may also have been minted. Such a call sent one transfer per ledger for all its swaps, with no memo, and calls of one user in the same round share their time, so the alert names that user's swaps made at the same time in the same status and their total, to find as one or more transfers in the ledger, and they are resolved together. An NFT found with anyone but gldt_swap or the swap's user waits for a person too. An SNS proposal then settles them with `ResolveSwaps`.
- **A swap that stops before sending anything ends settled.** When its ICRC-3 transaction could not be prepared, a swap ended in `Init`, which now reads as a trap. It is removed instead, and a reverse swap's fee refunded.
- **A reverse swap is `Burned` only once its GLDT is burned.** It was set after the fee transfer, before the burn, and a failed burn left it `Burned`. A swap whose fee was taken stays `Init` until the burn, and ends `BurnFailed` if the burn fails.
- **A reverse swap takes its NFTs' guards before it checks that gldt_swap owns them.** It checked first, one NFT canister at a time, and took the guards after: another reverse swap could take one of the NFTs during the later checks, and this swap then burned the user's GLDT, failed to send the NFT, and found it with the other swap's user. Before this release that refunded the user; with the settlement's owner check it would have read as the user's own NFT and closed the swap with no refund.
- **A reverse swap burns GLDT only once it took every fee.** With swap configs on two ledgers, a fee that failed on one ledger left its swaps `BurnFailed`, and the burn on that ledger still went out, with nothing to pay it back. Now a fee that fails on one ledger stops the call, and the fees taken on the others are refunded. Mainnet configs use one ledger.
- **A swap call whose NFTs the configs cannot all value creates no swap.** It created the swaps of the NFTs before the one it could not value, and returned with them left active, holding their NFTs until a sweep.
- **`get_available_nfts` and `get_available_nfts_for_canister` leave out an NFT in use whoever holds it.** A reserved NFT back with its user was listed, and then refused by the swap.

#### Added

- **`recover_stuck_swap`.** The swap's user, or an authorized principal, can run the settlement of one failed swap at once instead of waiting for the hourly job, at most once every 10 minutes per swap. It returns the swap as the attempt left it, or why it did not settle it.
- **`ResolveSwaps` in `bridge_sns_action`.** An SNS proposal settles failed swaps the canister cannot decide alone. Each resolution names the swap, the status the proposal saw and the status it moves to, and records a fact a person checked: for example, that a forward swap's mint never happened, so the settlement gives the NFT back, or that a reverse swap's refund was minted, so the swap is closed. Only the moves in the table of `SwapInfo::sns_resolution` are allowed, among them giving a forward swap's NFT back when a person checked that gldt_swap holds it for that swap alone and no GLDT was minted for it, and `validate_bridge_sns_action` shows voters the swap, the move, the fact, why it waits for a person and, for a refund, its memo and `created_at_time`. A new refund of a swap whose refund has a timestamp is refused until the swap waits for a person, so it never races the job's retry with the old timestamp. A proposal raises one Info alert, whatever its size.
- **`settlement` in `get_bridge_status`**: the failed swaps not settled, the oldest 50 that wait for an SNS resolution with what to look for, the oldest 50 the job stopped retrying, and the supply balancer's known gaps.

#### Changed

- **`skip_to_head` changes nothing.** A scrape with no new burn moves the cursor to the confirmed block however far behind it was, so a chain catches up in one scrape on its own. An upgrade argument that names chains in `skip_to_head` is still accepted. `window` in `get_bridge_status` is always empty.
- **The stale cursor alert fires whenever the cursor has not moved for 30 minutes.** A healthy chain moves it every scrape. It fired only while the confirmed head was past the cursor, so a head endpoint stuck on an old block, which fails no scrape, never raised it.
- **A `ChainReset` applies to a stopped chain or to one that failed 5 scrapes in a row.** It applied to a stopped chain or to an open window that failed 5 ticks in a row; there are no windows any more.
- **A forward swap refuses an NFT in use.** `swap_nft_for_tokens` and `swap_nft_for_evm` refuse an NFT that an active swap is on or that a failed swap reserves, with `AlreadyProcessing`, until that swap is settled. A user whose NFT came back to them can swap it again once the settlement sees it, within the hour or at once with `recover_stuck_swap`.
- **The balancer mints only fee dust.** It mints what the shortfall grew by past the ledger's known gap, when that is below half the value of the smallest NFT the swap configs value on the ledger, at most 100 GLDT: 50 GLDT a run on mainnet, where the smallest NFT is 1 g. Fee dust stays far below: the most approve fees in 12 hours in the last 1,808 mainnet blocks were 0.8 GLDT, and the largest refill so far was 26.2 GLDT. An NFT moves the shortfall by its whole value, so a jump of half that or more is never minted: the balancer raises one critical alert and keeps the whole shortfall as the known gap, then goes on minting the fee dust past it. GLDT sent to the minting account, or an NFT sent to gldt_swap, no longer stops the refills for good. The gap moves only by half the smallest NFT or more: up on such a jump, down when the shortfall drops that much; a smaller drop leaves it. A run also skips when the bridge moved GLDT across its reads, or may have: a `bridge_to_evm` call in flight, even one whose burn the ledger refuses, raises `out_pending` by an amount its caller picks, and reads that low could move the gap down and let what it holds be minted in pieces. Before, the balancer minted up to 100 GLDT a run and warned only when the shortfall was larger, so a 1 g NFT was minted in full without a warning. NFTs valued at 0 no longer count as the smallest NFT. The balancer also raises a critical alert when gldt_swap no longer holds the NFT of a failed swap that never sent it away: a forward swap in `NftTransferredFrom` or a reverse swap in `Init`, at most once a day.
- **Fewer alerts.** A refund and a swap the settlement closes are logged, not alerted: the 100 alerts `get_bridge_status` keeps are for what a person must act on. A swap the settlement or an SNS resolution closes `Complete` leaves the failed swaps and gets its ICRC-3 block, as a swap call does.

### [2.1.2] - 2026-11-20

#### Fixed

- **Base scraping keeps up.** Base now makes a block every 0.2 seconds, 900 blocks in the 180 seconds between two scrapes, while one scrape reads at most 500. Base fell further behind on every scrape. The upgrade argument (`scripts/canister-deploy/gldt_swap-bridge/ic-2.1.2.did`) scrapes Base every 60 seconds instead, up to 500 of the 300 blocks Base makes in that time, and waits 120 confirmations instead of 12, the 24 seconds the bridge was set up for. Ethereum, the tokens and every other setting stay as 2.1.1 set them.
- **Authorized principals.** The list still held Gold DAO SNS governance (`tr3th-kiaaa-aaaaq-aab6q-cai`) from before the handover. The upgrade argument (`scripts/canister-deploy/gldt_swap-authorized-principals/ic-2.1.2.did`) replaces it with ORIGYN SNS governance (`lnxxh-yaaaa-aaaaq-aadha-cai`) alone. Authorized principals can call `bridge_pause`, `set_buyback_canister` and the manual fee and supply jobs.

#### Added

- **Skip to the head, once.** An upgrade argument can name chains in `skip_to_head`. Their next scrape reads `bridgeInfo()` at the confirmed head: with no burn since the last block read, the scraper moves straight there, past the 500-block window, since there is nothing to read in between. With a burn in between it scrapes on as usual, so no burn is skipped. This upgrade names Ethereum and Base, so Base does not have to read the blocks it fell behind on. Later upgrades skip nothing unless their argument names a chain.
- **Authorized principals in the upgrade argument.** `authorized_principals` replaces the whole list; an empty list or the anonymous principal is refused.

### [2.1.1] - 2026-11-19

This release replaces 2.1.0, which was never installed: its proposal (207) carried the integration-test build of the wasm instead of the production build. The code is the same.

This upgrade turns the bridge on. Its argument sets the bridge config (`scripts/canister-deploy/gldt_swap-bridge/ic-2.1.1.did`): Ethereum and Base, the GLDT token `0x084B8b9819573A5EBc92b834e06608E0f41F383B` on both (deployed on 2026-11-18 and verified on Etherscan and Basescan), 12 confirmations each, the EVM RPC canister's built-in providers Alchemy and PublicNode on Ethereum and Alchemy and BlockPi on Base, and the threshold ECDSA key `key_1`. Later upgrades leave the config as it is.

#### Added

- **GLDT bridge to Ethereum and Base.** `bridge_to_evm` burns GLDT on ICP and signs an EIP-712 claim voucher with threshold ECDSA. A scraper reads `BurnedToIcp` burns on each chain through the EVM RPC canister, and a mint processor mints them on ICP under the supply guard. The bridge config is set only by init and upgrade arguments.
- **SNS control of the bridge.** `bridge_sns_action`, for ORIGYN SNS governance only, signs admin actions for the GLDT token contracts, sets the ICP pause flags and resolves transfers the bridge cannot settle by itself. `validate_bridge_sns_action` returns the text voters see. Authorized principals can pause either direction with `bridge_pause`.
- **Gold NFTs straight to Ethereum or Base.** `swap_nft_for_evm` takes the caller's gold NFTs as `swap_nft_for_tokens` does and returns a signed claim voucher for Ethereum or Base instead of GLDT on ICP. Nothing is minted or burned on ICP: the NFTs back the EVM GLDT and count in `bridged_out`. The voucher's `icp_burn_index` is 2^63 plus the outbound id, so it never meets a GLDT ledger block index.
- **Bridge queries:** `get_bridge_status`, `get_bridge_evm_signers`, `get_bridge_transfer_out`, `get_bridge_transfers_out_by_account`, `get_bridge_transfer_in`, `get_bridge_transfers_in_by_tx`, `get_bridge_transfers_in_by_account`, `get_bridge_admin_action` and `get_bridge_admin_actions`.

#### Change

- Moved from the gold-dao repository to origyn-sns as part of the GLDT handover to ORIGYN DAO. Moved into the origyn-sns Cargo workspace and its shared dependency versions, except `bity-ic-icrc3`, which stays on 0.5 to keep the serialized ICRC-3 state of the deployed canister.
- The supply balancer counts GLDT bridged out to Ethereum and Base, so it never mints it again on ICP. The hidden `manual_toggle_supply_balancer_var` endpoint is removed.

#### Fixed

- Each swap is decided by its own NFT's transfer result. Before, an error for one NFT of a batch failed every swap of that batch: a reverse swap minted GLDT back for NFTs that were delivered, and a forward swap left the moved NFTs with no GLDT.
- A swap call finalizes only its own swaps, plus swaps older than 3 minutes whose NFT guard is no longer held. Before, it moved every active swap, including other calls' swaps still in flight, to `failed_swaps`, which also let the supply balancer run during a swap.
- Swap fees are taken on the ledger of each NFT's own config, and a reverse swap refund pays back the GLDT the swap recorded instead of reading the current config.
- `ReimburseFailed` is now recorded, and failure texts carry the real reason: `MintFailed` has the mint's own error, and a forward swap whose NFT return failed is `ReimburseFailed`.

### [2.0.1] - 2025-11-27

#### Change

- Update swap canister config with relevant parameters


### [2.0.0] - 2025-11-25

#### Change

- Update swap canister to run with new NFT release

### [1.1.6] - 2025-07-18

#### Added

- **Support of ICRC10 standard**: ICRC-10 is a standard aimed at simplifying the discovery of supported standards by canisters on the Internet Computer. By providing a unified method, icrc10_supported_standards, canisters can easily expose the standards they implement, enhancing interoperability and easing integration efforts across the ecosystem.
- **Support of ICRC21 standard**: Added support for retrieving human-readable consent messages from canisters before executing calls. This enables wallet signers (such as OISY) to prompt users with clear, canister-defined explanations of requested actions, improving transparency and user trust.

### [1.1.5] - 2025-03-11

#### Add

- Include set_buy_back_canister_validate in order to be able to call via SNS proposals

#### Change

- Unhide set_buy_back_canister on candid

### [1.1.4] - 2025-03-11

#### Add

- Include buyback burn account in /metrics endpoint

### [1.1.3] - 2025-02-25

#### Feature

- **Transfer GLDT Fees for GOLDAO Buy back and burn**: Ledger fees and Swap fees for GLDT will accure to 100 GLDT and then be transferred to the buyback and burn canister upon which it will be converted to GOLDAO and burned.

### [1.1.2] - 2025-02-21

#### Updates

- **Use new GLDT Ledger fee**: The GLDT fee was recently increased. Internally we reference a global variable for the tx fee and so we have updated it here in the swap canister as well as fixing any tests that may have broken.

### [1.1.1] - 2024-12-02

#### Updates

- **ICRC10 && ICRC28 Delegation support**: Add support for these new standards to enable NFID wallets to work correctly.

### [1.1.0] - 2024-11-18

#### Description

This version incorporates a few minor changes and new features.

#### New changes

- **GLDT Supply balancer**: the GLDT ledger is configured to not burn fees and instead all transaction fees should end up in the ledger fee account. However, Dfinity has not fully finished this feature and as such the fee generated by an approved call is burned. Because we want to maintain a ratio of 1g : 100 GLDT we have added a feature to periodically check the total gram quantity of GLD NFTs that are locked by the swap canister and mint any outstanding GLDT that got burned via the approve calls to the ledger fee account which is controlled by the DAO.

#### Improvements

- **OGY fee account balancer**: Transferring NFTs costs OGY during the forward or reverse swap and is paid for by the swap canister on behalf of the user. Each GLD NFT canister ( 1g, 10g, 100g, 1kg) has a dedicated fee account that the swap canister distributes OGY to periodically. Previously, we had a high threshold for triggering logs and stopping the swap process even though there was still OGY to facilitate swaps. The swap process is now no longer stopped and instead we log and alert when the developers need to top up the canister with more OGY.

- **Metrics endpoint**: Some of the metrics endpoint was not fully JSON compliant. This change makes the endpoint fully compliant such that other services can use it correctly without needing to parse to JSON.

### [1.0.0] - 2024-10-28

#### Description

This marks the beginning of the GLDT swap canister initial deployment. This canister allows for the swapping of GLD NFT and GLDT.
