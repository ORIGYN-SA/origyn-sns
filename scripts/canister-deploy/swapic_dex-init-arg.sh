#!/usr/bin/env bash

# Shared by swapic_dex-sns-setup.sh, whose launch installs the Init argument on ic,
# deploy-swapic_dex.sh, which installs it on staging, and swapic_dex-check.sh, which checks that
# the installed config equals it. Both source it after
# scripts/extract_commit_tag_data_and_commit_sha.sh, which sets BUILD_VERSION and COMMIT_SHA.

# The fee tiers of the first install (01-rollout 1.4): 0.01%, 0.05%, 0.3% and 1%.
SWAPIC_DEX_FEE_TIERS='vec {
    record { fee = 100 : nat32; tick_spacing = 1 : int32 };
    record { fee = 500 : nat32; tick_spacing = 10 : int32 };
    record { fee = 3000 : nat32; tick_spacing = 60 : int32 };
    record { fee = 10000 : nat32; tick_spacing = 200 : int32 };
  }'

# The guardian keys of the first install on ic: one to three principals, reviewed in the merge
# request that changes the file. The production pipeline key must be one of them, since the pause
# button (swapic_dex-pause.sh) signs with it.
SWAPIC_DEX_GUARDIANS_FILE="scripts/canister-deploy/swapic_dex-guardians-ic.did"

# Prints the Init argument: $1 test_mode, $2 the governance principal, $3 the guardians (a vec).
swapic_dex_init_argument() {
  echo "(variant { Init = record {
  test_mode = $1;
  sns_governance = principal \"$2\";
  guardians = $3;
  fee_tiers = $SWAPIC_DEX_FEE_TIERS;
  limits = null;
  version = $BUILD_VERSION;
  commit_hash = \"$COMMIT_SHA\";
} })"
}

# Sets IC_INIT_ARGUMENT to the Init argument of the first install on ic: test_mode false, the
# ORIGYN SNS governance canister of canister_ids.json and the guardians of the file above.
# Call it as a command, not in $(...), so that a missing or wrong file stops the job.
swapic_dex_ic_init_argument() {
  local governance guardians count
  governance=$(jq -r '.sns_governance.ic // empty' canister_ids.json)
  if [[ -z $governance ]]; then
    echo "Error: canister_ids.json has no sns_governance id on ic." >&2
    exit 1
  fi
  if [[ ! -s $SWAPIC_DEX_GUARDIANS_FILE ]]; then
    echo "Error: $SWAPIC_DEX_GUARDIANS_FILE is missing: it names the guardian keys of the first install." >&2
    exit 1
  fi
  guardians=$(grep -v '^ *//' "$SWAPIC_DEX_GUARDIANS_FILE")
  if [[ ! $(tr -d ' \n' <<< "$guardians") =~ ^vec\{(principal\"[a-z0-9-]+\";?)+\}$ ]]; then
    echo "Error: $SWAPIC_DEX_GUARDIANS_FILE is not a vec { principal \"...\"; ... }." >&2
    exit 1
  fi
  count=$(grep -o 'principal "' <<< "$guardians" | wc -l | tr -d ' ')
  if [[ ! $count =~ ^[1-3]$ ]]; then
    echo "Error: $SWAPIC_DEX_GUARDIANS_FILE names $count guardian keys, not one to three." >&2
    exit 1
  fi
  IC_INIT_ARGUMENT=$(swapic_dex_init_argument false "$governance" "$guardians")
}

# Stops unless the guardians file names the key this job signs with, the production pipeline
# key: without it the DEX would have no pause the pipeline can press. Call it as a command.
swapic_dex_guardians_include_pipeline_key() {
  local pipeline
  pipeline=$(dfx identity get-principal) || exit 1
  if ! grep -v '^ *//' "$SWAPIC_DEX_GUARDIANS_FILE" | grep -qF "principal \"$pipeline\""; then
    echo "Error: $SWAPIC_DEX_GUARDIANS_FILE does not name the pipeline key $pipeline, which the pause button signs with." >&2
    exit 1
  fi
}
