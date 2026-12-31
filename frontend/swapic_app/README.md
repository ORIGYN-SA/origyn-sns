# swapic_app

The Swapic web app: a Next.js static export served from two asset canisters on the Internet
Computer.

| Network | Canister | Site |
|---|---|---|
| `ic` | `dduc6-3yaaa-aaaal-ai63a-cai` | https://swapic.xyz |
| `preprod` | `ib67n-yiaaa-aaaao-qjwca-cai` | https://test.swapic.xyz |

Both are `swapic_app` in the repository's `canister_ids.json`. The app calls the API at
`api.swapic.xyz`. Preprod runs on the same servers as swapic.xyz, with the Swapic DEX pages on;
swapic.xyz has them off.

## Run it locally

Use pnpm (Node from `.nvmrc`):

```sh
pnpm install
pnpm dev          # http://localhost:3000, against the test environment
```

## Checks

```sh
pnpm typecheck
pnpm test         # vitest, then playwright
pnpm check:copy
pnpm check:sources
```

## Build

```sh
pnpm build:prod     # the static export for swapic.xyz, then the asset checks
pnpm build:preprod  # the same for test.swapic.xyz, with the Swapic DEX pages
```

## Release

The jobs are in `scripts/ci-cd/.swapic_app.yml` of the repository. A merge to `develop` deploys the
preprod build to test.swapic.xyz. A `swapic_app-vX.Y.Z` tag builds the release, and its manual job
"swapic app production" uploads the build to the canister of swapic.xyz as a proposed batch and
submits the SNS proposal that commits it, with the `### [X.Y.Z]` section of `CHANGELOG.md` as its
summary. The version goes live when the SNS adopts that proposal. Once, before the first release,
the manual job "swapic_app sns function" proposes the SNS function 2008 that those proposals use.
