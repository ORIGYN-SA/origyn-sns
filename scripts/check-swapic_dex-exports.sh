#!/usr/bin/env bash
set -euo pipefail

show_help() {
  cat << EOF
The export gate of swapic_dex: fails unless the wasm exports exactly the functions of a
release build. An integration-test build (feature inttest) also exports its test hooks, so
it fails here and never reaches a proposal.
Must be run from the repository's root folder.

Usage:
  scripts/check-swapic_dex-exports.sh <WASM> [<CAN_DID>]

  WASM      a swapic_dex wasm, gzipped (.gz) or not
  CAN_DID   the release interface, by default backend/canisters/swapic_dex/api/can.did

A release build exports each method of CAN_DID, as a query or as an update, and the
functions in RELEASE_ONLY below. Any other export, or a missing one, fails the gate.
EOF
}

if [[ $# -eq 0 || $# -gt 2 || $1 == -h || $1 == --help ]]; then
  show_help
  [[ $# -eq 1 ]] && exit 0
  exit 2
fi
WASM=$1
CAN_DID=${2:-backend/canisters/swapic_dex/api/can.did}

# What a release build exports beyond the methods of can.did: its two hidden queries, the
# method of the timer library, and the system functions.
RELEASE_ONLY=(
  "canister_query http_request"
  "canister_query __get_candid_interface_tmp_hack"
  "canister_update <ic-cdk internal> timer_executor"
  "canister_global_timer"
  "canister_init"
  "canister_inspect_message"
  "canister_post_upgrade"
  "get_candid_pointer"
)

# The test hooks of an integration-test build. They fail the gate even if CAN_DID listed them.
INTTEST_ONLY='^canister_(update|query) (debug_[A-Za-z0-9_]*|lose_next_ledger_reply|trap_after_next_ledger_call)$'

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
export LC_ALL=C

if [[ $WASM == *.gz ]]; then
  gzip -dc "$WASM" > "$WORK/module.wasm"
else
  cp "$WASM" "$WORK/module.wasm"
fi

# ic-wasm prints the exported functions as a list, one quoted name a line.
ic-wasm "$WORK/module.wasm" info > "$WORK/info.txt"
sed -n '/^Exported methods: \[$/,/^\]$/p' "$WORK/info.txt" \
  | sed -n -E 's/^ +"(.*)",?$/\1/p' \
  | sort > "$WORK/exported.txt"
if [[ ! -s $WORK/exported.txt ]]; then
  echo "Error: ic-wasm listed no exported function of $WASM. Did the format of 'ic-wasm info' change? $(ic-wasm --version)" >&2
  exit 1
fi

# Each method of the service in can.did, one a line: "name : (args) -> (results)", with
# " query;" at the end of a query. Comment lines start with "//".
{
  awk '
    /^service : / { in_service = 1; next }
    in_service && /^}/ { exit }
    in_service && $1 != "//" && $2 == ":" {
      print (/ query;$/ ? "canister_query " : "canister_update ") $1
    }
  ' "$CAN_DID"
  printf '%s\n' "${RELEASE_ONLY[@]}"
} | sort > "$WORK/expected.txt"

grep -E "$INTTEST_ONLY" "$WORK/exported.txt" > "$WORK/hooks.txt" || true
# The hooks are listed on their own lines, never again as extras.
comm -13 "$WORK/expected.txt" "$WORK/exported.txt" | { grep -v -E "$INTTEST_ONLY" || true; } > "$WORK/extra.txt"
comm -23 "$WORK/expected.txt" "$WORK/exported.txt" > "$WORK/missing.txt"

if [[ ! -s $WORK/hooks.txt && ! -s $WORK/extra.txt && ! -s $WORK/missing.txt ]]; then
  echo "$WASM exports exactly the $(wc -l < "$WORK/expected.txt" | tr -d ' ') functions of a swapic_dex release build."
  exit 0
fi

echo "Error: $WASM does not export what a swapic_dex release build exports." >&2
if [[ -s $WORK/hooks.txt ]]; then
  echo "It is an integration-test build: it exports test hooks. Never release it." >&2
  sed 's/^/  hook:    /' "$WORK/hooks.txt" >&2
fi
sed 's/^/  extra:   /' "$WORK/extra.txt" >&2
sed 's/^/  missing: /' "$WORK/missing.txt" >&2
exit 1
