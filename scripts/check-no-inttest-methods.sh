#!/usr/bin/env bash
# Usage: check-no-inttest-methods.sh <CANISTER> <WASM_PATH>
#
# Fails when the wasm exports a method of backend/canisters/<CANISTER>/impl/src/inttest: it is
# an integration-test build (build-canister.sh -it), never to be proposed or installed.

CANISTER=$1
WASM_PATH=$2
INTTEST_DIR=backend/canisters/$CANISTER/impl/src/inttest

if [[ -z $CANISTER || -z $WASM_PATH ]]; then
  echo "Usage: $0 <CANISTER> <WASM_PATH>" >&2
  exit 2
fi
if [[ ! -f $WASM_PATH ]]; then
  echo "Error: no wasm at $WASM_PATH" >&2
  exit 1
fi
if [[ ! -d $INTTEST_DIR ]]; then
  exit 0
fi

if [[ $WASM_PATH == *.gz ]]; then
  read_wasm() { gunzip -c "$WASM_PATH"; }
else
  read_wasm() { cat "$WASM_PATH"; }
fi

# the function after each #[update] or #[query] of the test-only modules
METHODS=$(grep -h -A2 -E '#\[(update|query)' "$INTTEST_DIR"/*.rs \
  | sed -n -E 's/^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]+([A-Za-z0-9_]+).*/\3/p' \
  | sort -u)

for METHOD in $METHODS; do
  if read_wasm | LC_ALL=C grep -aqE "canister_(update|query|composite_query) $METHOD"; then
    echo "Error: $WASM_PATH exports the test-only method $METHOD: it is an integration-test build. Build $CANISTER again without -it." >&2
    exit 1
  fi
done
