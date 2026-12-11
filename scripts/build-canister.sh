#!/usr/bin/env bash
set -euo pipefail

show_help() {
  cat << EOF
Canister build and did generation script.
Must be run from the repository's root folder.

Usage:
  scripts/build-canister.sh [options] <CANISTER>

Options:
  -h, --help                Show this message and exit
  -w, --wasmonly            Only produce a non-optimized wasm file (used for did generation)
  -it, --integration-test   Include the integration test code. Never deploy such a build.
  --checksum                Compute sha256 evidence
  --verify                  Verify sha256 evidence of existing build
EOF
}

BASE_CANISTER_PATH="backend/canisters"

# Every option starts from its default here, so a variable of the same name in the caller's
# environment never changes the build: an exported INTTEST would otherwise build the
# integration-test wasm without -it.
INTTEST=""
WASMONLY=0
EVIDENCE=0
VERIFY=0

while [[ $# -gt 0 && "$1" =~ ^- && "$1" != "--" ]]; do
  case $1 in
    -h | --help )
      show_help
      exit
      ;;
    -w | --wasmonly )
      WASMONLY=1
      ;;
    -it | --integration-test )
      echo "Building for integration testing"
      INTTEST="--features inttest"
      ;;
    --checksum )
      EVIDENCE=1
      ;;
    --verify )
      VERIFY=1
      ;;
    * )
      echo "Error: unknown option $1" >&2
      exit 1
      ;;
  esac
  shift
done
if [[ $# -gt 0 && "$1" == '--' ]]; then shift; fi
if [[ $# -eq 0 ]]; then
  echo "Error: missing <CANISTER> argument" >&2
  exit 1
fi
CANISTER=$1

RELEASE_PATH="$BASE_CANISTER_PATH/$CANISTER/target/wasm32-unknown-unknown/release"
WASM="$RELEASE_PATH/$CANISTER.wasm"
CANISTER_WASM="$RELEASE_PATH/${CANISTER}_canister.wasm"
CANISTER_WASM_GZ="$CANISTER_WASM.gz"
CHECKSUM_PATH="$RELEASE_PATH/$CANISTER.checksum"

if [[ $VERIFY == 1 ]]; then
  sha256sum -c "$CHECKSUM_PATH"
  exit 0
fi

if [[ -n $INTTEST && $EVIDENCE == 1 ]]; then
  echo "Error: an integration-test build never makes release evidence; drop -it or --checksum" >&2
  exit 1
fi

# A failed build must not leave the wasm files of an earlier one, which could be an
# integration-test build, where the files of this build are expected. The checksum file goes
# only when this build writes a new one: a plain rebuild keeps it, so --verify can check the
# rebuild against it.
rm -f "$CANISTER_WASM" "$CANISTER_WASM_GZ"
if [[ $EVIDENCE == 1 ]]; then
  rm -f "$CHECKSUM_PATH"
fi

if [[ $WASMONLY == 1 ]]; then
  echo "" > "$BASE_CANISTER_PATH/$CANISTER/api/can.did"
fi

echo "$INTTEST"
./scripts/canister-prebuilds.sh "$CANISTER" "$BASE_CANISTER_PATH" "$INTTEST"

# CANISTER_SHARED_TARGET_DIR makes several canisters compile into one cargo
# target dir, so the dependencies they have in common are built once. The wasm
# is then copied to this canister's own target dir, where the rest of this
# script, generate-did.sh and the integration tests expect it. Leave it unset
# for builds that get deployed: they keep a target dir of their own.
# INTTEST is either empty or "--features inttest", two words, so it stays unquoted.
if [[ -n ${CANISTER_SHARED_TARGET_DIR:-} ]]; then
  # shellcheck disable=SC2086
  cargo build --target wasm32-unknown-unknown --target-dir "$CANISTER_SHARED_TARGET_DIR" --release --locked $INTTEST -p "$CANISTER"
  mkdir -p "$RELEASE_PATH"
  cp "$CANISTER_SHARED_TARGET_DIR/wasm32-unknown-unknown/release/$CANISTER.wasm" "$WASM"
else
  # shellcheck disable=SC2086
  cargo build --target wasm32-unknown-unknown --target-dir "$BASE_CANISTER_PATH/$CANISTER/target" --release --locked $INTTEST -p "$CANISTER"
fi

if [[ $WASMONLY == 1 ]]; then
  rm -f "$BASE_CANISTER_PATH/$CANISTER/api/can.did"
  echo "$CANISTER wasm file created and ready for did generation"
else
  # The name section only maps function numbers to names in crash traces. gldt_swap drops it
  # to stay well under the 2 MB limit of an SNS upgrade proposal.
  KEEP_NAME_SECTION="--keep-name-section"
  if [[ "$CANISTER" == "gldt_swap" ]]; then
    KEEP_NAME_SECTION=""
  fi

  # shellcheck disable=SC2086
  ic-wasm "$WASM" -o "$WASM" shrink $KEEP_NAME_SECTION

  # shellcheck disable=SC2086
  ic-wasm "$WASM" \
    -o "$CANISTER_WASM" \
    metadata candid:service \
      -f "$BASE_CANISTER_PATH/$CANISTER/api/can.did" \
      -v public \
      $KEEP_NAME_SECTION

  gzip --no-name -9 -v -c "$CANISTER_WASM" > "$CANISTER_WASM_GZ"
  gzip -v -t "$CANISTER_WASM_GZ"
fi

if [[ $EVIDENCE == 1 ]]; then
  sha256sum "$WASM" | tee "$CHECKSUM_PATH"
  if [[ $WASMONLY == 0 ]]; then
    sha256sum "$CANISTER_WASM" | tee -a "$CHECKSUM_PATH"
    sha256sum "$CANISTER_WASM_GZ" | tee -a "$CHECKSUM_PATH"
  fi
fi
