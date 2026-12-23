#!/usr/bin/env bash

show_help() {
  cat << EOF
Builds the fake ICRC ledger of the Swapic DEX integration tests, a test canister that is
never deployed. Must be run from the repository's root folder.

Usage:
  scripts/build-fake-ledger.sh

The wasm lands in backend/integration_tests/test_canisters/fake_icrc_ledger/target/
wasm32-unknown-unknown/release/fake_icrc_ledger.wasm, where the integration tests read it.
EOF
}

if [[ "$1" == "-h" || "$1" == "--help" ]]; then
  show_help
  exit
fi

CRATE_PATH=backend/integration_tests/test_canisters/fake_icrc_ledger
RELEASE_PATH=$CRATE_PATH/target/wasm32-unknown-unknown/release

# The crate is a workspace of its own, with its own lock file. CANISTER_SHARED_TARGET_DIR (see
# scripts/build-canister.sh) lets it share compiled dependencies with the canister builds.
TARGET_DIR=${CANISTER_SHARED_TARGET_DIR:-$CRATE_PATH/target}

cargo build --manifest-path $CRATE_PATH/Cargo.toml --target wasm32-unknown-unknown \
  --target-dir "$TARGET_DIR" --release --locked || exit 1

if [[ "$TARGET_DIR" != "$CRATE_PATH/target" ]]; then
  mkdir -p $RELEASE_PATH
  cp "$TARGET_DIR/wasm32-unknown-unknown/release/fake_icrc_ledger.wasm" $RELEASE_PATH/ || exit 1
fi

echo "fake_icrc_ledger wasm: $RELEASE_PATH/fake_icrc_ledger.wasm"
