#!/usr/bin/env bash

# Runs the swapic_dex check tool against the live DEX, from the jobs "swapic_dex production
# check" and "swapic_dex staging check" (scripts/ci-cd/.swapic_dex.yml). It only reads: no key,
# no call that changes anything.
#   verify    the certified event log, the state it rebuilds and every live query;
#   solvency  each token's ledger balance against the DEX's books;
#   ledgers   each approved ledger's code and controllers against what was approved.
# On ic, in the tag pipeline of a release, the DEX must also run this tag's wasm with SNS root
# as its only controller, and after the first install (an -install tag) its config must equal
# the Init argument the install proposal carried. It fails when any check fails.

NETWORK=$1
TOOL=${SWAPIC_DEX_CHECK:-target/release/swapic_dex_check}

if [[ ! $NETWORK =~ ^(staging|ic)$ ]]; then
  echo "Usage: $0 staging|ic" >&2
  exit 2
fi
DEX_ID=$(jq -r --arg network "$NETWORK" '.swapic_dex[$network] // empty' canister_ids.json)
if [[ -z $DEX_ID ]]; then
  echo "Error: canister_ids.json has no swapic_dex id on $NETWORK." >&2
  exit 1
fi
[[ -x $TOOL ]] || {
  echo "Error: $TOOL is not built." >&2
  exit 1
}

OPTIONS=(--dex "$DEX_ID")
VERIFY_OPTIONS=()
if [[ $NETWORK == "ic" && -n ${CI_COMMIT_TAG:-} ]]; then
  if [[ ! $CI_COMMIT_TAG =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+(-install)?$ ]]; then
    echo "Error: $CI_COMMIT_TAG is not a swapic_dex release tag." >&2
    exit 2
  fi
  WASM=backend/canisters/swapic_dex/target/wasm32-unknown-unknown/release/swapic_dex_canister.wasm.gz
  sha256sum -c "$WASM.sha256" || exit 1
  OPTIONS+=(--expect-module-hash "$(sha256sum "$WASM" | cut -d ' ' -f 1)")
  OPTIONS+=(--expect-controllers "$(jq -r '.sns_root.ic' canister_ids.json)")
  if [[ $CI_COMMIT_TAG == *-install ]]; then
    . ./scripts/extract_commit_tag_data_and_commit_sha.sh swapic_dex ic
    . ./scripts/canister-deploy/swapic_dex-init-arg.sh
    swapic_dex_ic_init_argument
    echo "$IC_INIT_ARGUMENT" > install_argument.did
    VERIFY_OPTIONS=(--expect-init install_argument.did)
  fi
fi

FAILED=0
"$TOOL" "${OPTIONS[@]}" verify "${VERIFY_OPTIONS[@]}" || FAILED=1
"$TOOL" "${OPTIONS[@]}" solvency || FAILED=1
"$TOOL" "${OPTIONS[@]}" ledgers || FAILED=1
exit $FAILED
