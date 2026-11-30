# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## Versions

### [2.1.0] - 2026-11-26

### Added

- Mint to Ethereum or Base: the Wallet's Mint swaps GLD NFTs for GLDT on Ethereum or Base, with no fee. The GLDT is then claimed on that network, paid in ETH. GLDT on Ethereum and on Base has a Mint button that opens it for that network

### Changed

- The Explorer and the Bridge's transactions leave out GLDT to NFT swaps and transfers to Ethereum or Base that gldt_swap refused before anything moved, because the account had not approved the GLDT or did not hold it. The Explorer's pages and kind counts leave them out too
- Internet Identity and NFID derive principals from https://gldt.org, which lists the app's canister URL and the preprod canister as alternative origins. Principals on gldt.org stay the same, and the canister URL now gives the same principal as gldt.org. A login on the canister URL while 2.0.0 was live had that URL's own principal, which this version no longer gives

### Removed

- The Bridge's "Pay with GLD NFTs" option, which moved to the Wallet's Mint

### [2.0.0] - 2026-11-24

### Added

- The GLDT app on gldt.org, with desktop and phone layouts
- Wallet at /wallet: GLDT on ICP, Ethereum and Base, GLD NFTs, ICP, and ETH, USDC and USDT on Ethereum and Base. Send and receive tokens, swap GLD NFTs for GLDT and GLDT for GLD NFTs, send GLD NFTs and see their details
- Bridge at /bridge: move GLDT from ICP to Ethereum or Base (paid with GLDT or with GLD NFTs), from Ethereum or Base to ICP, and between Ethereum and Base over LayerZero
- Ethereum wallets connect through a browser wallet or WalletConnect

### Changed

- The Explorer at /explorer lists every GLDT operation on ICP, Ethereum and Base, with filters, search, wallet balances, top holders and supply. Links to the old explorer pages open the matching new ones
- Login with Internet Identity, NFID or OISY uses gldt.org's own origin. Principals on gldt.org differ from the ones on app.gold-dao.org: GLDT and GLD NFTs held under an app.gold-dao.org principal stay there and show on app.gold-dao.org
- Launch App and Buy GLDT open the Wallet

### Removed

- The /swap pages, which called a gldt_swap interface that mainnet no longer serves. /swap now opens the Wallet, where GLD NFTs and GLDT are swapped

### [1.2.3] - 2026-11-16

### Changed

- The OGY balance on the account page takes its USD value from the GLDT analytics API (`api.gldt.org`) instead of `api.origyn.com`. The Content-Security-Policy blocked the old request, so the USD value was not shown

### [1.2.2] - 2026-10-27

### Changed

- Explorer top 100 holders now come from the GLDT analytics API (`api.gldt.org`) instead of the GLDT super_stats canister
- Subaccount holders in the top 100 list now link to the right account page
- Content-Security-Policy `connect-src` allows `https://api.gldt.org`, without which the browser blocks the top holders request

### [1.2.1] - 2026-02-17

### Changed

- Minor UI improvements and wordings

### [1.2.0] - 2026-01-22

### Changed

- Refined landing page messaging to align with GLDT’s current direction following the move to Origyn

### [1.1.10] - 2025-12-05

### Changed

- Update twitter link

### [1.1.9] - 2025-11-12

### Changed

- New Landing page & redirect to new swap app https://app.gldt.org/advanced/gldt

### [1.1.8] - 2025-07-14

### Changed

- Update text in partners section

### [1.1.7] - 2025-07-11

### Changed

- Partners section on landing page

### [1.1.6] - 2025-07-09

### Fix

- Hero animation not loading
- GLDT USD price not fetched from API

### [1.1.5] - 2025-07-03

#### Fix

- Security policy issue

### [1.1.4] - 2025-07-03

### Changed

- Links now redirect to the new Gold DAO dApp

### [1.1.3] - 2025-02-24

#### Changed

- GLDT transaction fee from 0.01 to 0.1

### [1.1.2] - 2025-01-20

#### Fix

- Set correct canisterId for super stats canister (e.g. display correct data on GLDT Explorer top holders table).

### [1.1.1] - 2025-01-13

#### Changed

- Update NFID identityKit to version 1.0.7
- Enable Plug wallet on mobile device (for in-browser Plug app)

### [1.1.0] - 2024-12-06

#### Description

This version integrate Explorer view, also fix small issues.

#### Added

- Explorer view, users can now follow transactions, top 100 GLDT holders and token infos.

### [1.0.8] - 2024-11-19

#### Fix

- Improve handling onError state reverse swap.

### [1.0.7] - 2024-11-14

#### Fix

- Retry on reverse/forward swap errors.

### [1.0.6] - 2024-11-12

#### Changed

- Improve retry on reverse/forward swap errors.

### [1.0.5] - 2024-11-06

#### Changed

- Handling errors on reverse swap.

#### Fix

- User can't reconnect after manually disconnect.

### [1.0.4] - 2024-11-04

#### Description

This update fixes ledger's transfer issues.

#### Fix

- Ledger transfer issues (incorrect amount/fees calculation).

### [1.0.3] - 2024-11-01

#### Description

This update fixes a few bugs and adds some minor improvements to the user interface.

#### Added

- Update displayed data on account page on success transactions.

#### Changed

- Notation for numbers > 1000 improving readability.

#### Fix

- Responsive issue on landing page.


### [1.0.2] - 2024-10-30

#### Description

This version mostly improve wordings on landing page and frequently asked questions page, also improve authentication.

#### Changed

- Wording landing page and FAQ's.

#### Fix

- start_date on price-history.api.bity that ensure it correctly fetch gold price of the current day.
- remove derivationOrigin for staging canister.
- isInitializing state for useIdentityKit.

### [1.0.1] - 2024-10-29

#### Description

This version improve global UI of app, also improve authentication and fix small issues.

#### Changed

- Loading state UI on transaction details page.
- Version of identity kit from 1.0.0 to 1.0.1 fixing NFIDW not working when derivationOrigin setted.
- "refetchInterval" for pooling data on account page from 10 to 5 seconds.
- Declaration files for swap canisters.
- Removed isConnecting dialog on landing page.
- Derivation origin from gldt swap to gld dashboard, for consistency between Gold related apps.

#### Fix

- Wording on forward swap confirm.
- Wording on landing page.
- Transfer fee and amount sended on Ledger transfer.
- Correctly reset state swap on errors.

### [1.0.0] - 2024-10-28

#### Description

This marks the initial release of Swap App. It allows users to swap GLD NFT to GLDT and vice versa.  
It allows also transfer of GLD NFT, GLDT and OGY.
