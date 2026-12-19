#!/usr/bin/env bash

# The SNS steps of swapic_dex, run by manual jobs of scripts/ci-cd/.swapic_dex.yml, never by
# hand.
#
# On ic, in the tag pipeline of swapic_dex-vX.Y.Z-install, in this order:
#   hand-over       The production pipeline key, a controller of the empty canister, sets its
#                   freezing threshold (90 days) and heap limit (1 GiB), adds SNS root as a
#                   controller and proposes RegisterDappCanisters. Once adopted, root is the
#                   only controller.
#   (then the job "swapic_dex production deploy" proposes the install, mode install, with the
#   Init argument: deploy-swapic_dex.sh)
#   functions       Once the install proposal has executed, proposes the three
#                   AddGenericNervousSystemFunction of the DEX (08-governance 8.5). It also
#                   runs in the pipeline of a later release tag, so a function still missing
#                   after an upgrade can be proposed with the wasm the DEX then runs.
#   approve-tokens  Once the settings function is registered, proposes the approval of the
#                   tokens of swapic_dex-tokens-ic.txt that the DEX has not approved yet, at most
#                   20 per proposal. Its adoption opens the DEX. In the tag pipeline of a later
#                   release, it proposes the tokens added to the file since.
# On staging, approve-tokens approves the tokens of swapic_dex-tokens-staging.txt directly: the
# staging pipeline key is the staging DEX's governance caller (deploy-swapic_dex.sh).
#
# Each step first checks on the IC that the step before it is done, and stops otherwise; a step
# that is already done, or whose proposal is still open, sends nothing. Every ic proposal comes
# from the production proposer neuron.

set -o pipefail

STEP=$1
CHAIN_NETWORK=${2:-ic}

if [[ ! $STEP =~ ^(hand-over|functions|approve-tokens)$ || ! $CHAIN_NETWORK =~ ^(ic|staging)$ ]]; then
  echo "Usage: $0 hand-over|functions|approve-tokens [ic|staging]" >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "staging" && $STEP != "approve-tokens" ]]; then
  echo "Error: $STEP is a step of the ic launch only." >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "ic" && $STEP == "hand-over" && ! ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+-install$ ]]; then
  echo "Error: $STEP runs only in the tag pipeline of swapic_dex-vX.Y.Z-install (found '${CI_COMMIT_TAG:-}')." >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "ic" && ! ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+(-install)?$ ]]; then
  echo "Error: the ic steps run only in the tag pipeline of a swapic_dex release (found '${CI_COMMIT_TAG:-}')." >&2
  exit 2
fi

. ./scripts/canister-deploy/swapic_dex-chain.sh

URL="https://github.com/ORIGYN-SA/origyn-sns/commit/${CI_COMMIT_SHA:-}"
DID_FILE="backend/canisters/swapic_dex/api/can.did"
SETTINGS_FUNCTION_ID=2005

hand_over() {
  if dex_registered; then
    echo "$DEX_ID is a dapp canister of the ORIGYN SNS already: nothing to do."
    return
  fi
  read_dex_info
  if [[ $DEX_MODULE_HASH != "None" ]]; then
    echo "Error: $DEX_ID is not empty and not registered with the SNS: a person must check it before anything is proposed." >&2
    exit 1
  fi
  # The pipeline key loses control of the canister when this proposal executes, so everything
  # the install proposal of this tag needs is checked first: its Init argument (the guardians
  # file) and its summary (the CHANGELOG section of this version).
  . ./scripts/extract_commit_tag_data_and_commit_sha.sh swapic_dex ic
  . ./scripts/canister-deploy/swapic_dex-init-arg.sh
  swapic_dex_ic_init_argument
  swapic_dex_guardians_include_pipeline_key
  ./scripts/parse_changelog.sh swapic_dex "$VERSION" backend || exit 1
  rm -f CHANGELOG.md

  read_open_proposals
  local open
  open=$(open_proposals_where "(.RegisterDappCanisters?.canister_ids // []) | index(\"$DEX_ID\") != null")
  if [[ -n $open ]]; then
    echo "The proposal $open registering $DEX_ID is still open: nothing is sent. Wait until it is decided."
    return
  fi

  local pipeline
  pipeline=$(dfx identity get-principal) || exit 1
  if [[ " $DEX_CONTROLLERS " != *" $pipeline "* ]]; then
    echo "Error: the pipeline key $pipeline is not a controller of $DEX_ID (controllers: $DEX_CONTROLLERS), so it can neither set nor check the canister's settings." >&2
    exit 1
  fi
  # 01-rollout 1.6: a freezing threshold of 90 days and a heap of at most 1 GiB, set while the
  # pipeline key may, so no ManageDappCanisterSettings vote is needed; then SNS root as a
  # controller.
  echo "Setting the freezing threshold and the heap limit of $DEX_ID"
  dfx canister update-settings "$DEX_ID" --network ic \
    --freezing-threshold 7776000 --wasm-memory-limit 1073741824 || exit 1
  if [[ " $DEX_CONTROLLERS " != *" $SNS_ROOT "* ]]; then
    echo "Adding SNS root $SNS_ROOT as a controller of $DEX_ID"
    dfx canister update-settings "$DEX_ID" --network ic --add-controller "$SNS_ROOT" || exit 1
  fi
  local status freezing heap
  status=$(dfx canister status "$DEX_ID" --network ic) || exit 1
  freezing=$(sed -n 's/^Freezing threshold: \([0-9_]*\).*/\1/p' <<< "$status" | tr -d '_')
  heap=$(sed -n 's/^Wasm memory limit: \([0-9_]*\).*/\1/p' <<< "$status" | tr -d '_')
  if [[ $freezing != "7776000" || $heap != "1073741824" ]]; then
    echo "Error: $DEX_ID has the freezing threshold '$freezing' and the heap limit '$heap', not 7776000 and 1073741824." >&2
    exit 1
  fi
  read_dex_info
  if [[ " $DEX_CONTROLLERS " != *" $SNS_ROOT "* ]]; then
    echo "Error: SNS root is still not a controller of $DEX_ID (controllers: $DEX_CONTROLLERS)." >&2
    exit 1
  fi

  local summary
  summary=$(candid_text "Registers the Swapic DEX canister $DEX_ID with the ORIGYN SNS.

When this proposal executes, SNS root becomes the canister's only controller. The canister is empty, with a freezing threshold of 90 days and a heap limit of 1 GiB. Its code is installed by a later proposal (UpgradeSnsControlledCanister, mode install) built from the tag $CI_COMMIT_TAG, whose wasm hash voters can check against the reproducible build.")
  send_sns_proposal "(record {
    title = \"Register the Swapic DEX canister\";
    url = \"$URL\";
    summary = \"$summary\";
    action = opt variant { RegisterDappCanisters = record { canister_ids = vec { principal \"$DEX_ID\" } } };
  })"
}

# The three functions: id, name, target method, validator method, topic, description.
FUNCTIONS=(
  "$SETTINGS_FUNCTION_ID|Swapic DEX settings|settings_actions|validate_settings_actions|ApplicationBusinessLogic|Approves tokens, adds fee tiers, sets the protocol fee and the limits of the Swapic DEX, and has it read a token's ledger fee again."
  "2006|Swapic DEX safety|safety_actions|validate_safety_actions|ApplicationBusinessLogic|Sets the guardian keys of the Swapic DEX, pauses or unpauses one token, and turns its switches (deposits, withdrawals, swaps, adding and removing liquidity) on or off."
  "2007|Swapic DEX treasury|treasury_actions|validate_treasury_actions|TreasuryAssetManagement|Sends protocol fees collected by the Swapic DEX to an account."
)

register_functions() {
  read_dex_info
  local wasm=backend/canisters/swapic_dex/target/wasm32-unknown-unknown/release/swapic_dex_canister.wasm.gz
  sha256sum -c "$wasm.sha256" || exit 1
  local expected
  expected="0x$(sha256sum "$wasm" | cut -d ' ' -f 1)"
  if [[ $DEX_MODULE_HASH != "$expected" ]]; then
    echo "Error: $DEX_ID runs $DEX_MODULE_HASH, not this tag's wasm $expected: the install proposal has not executed yet." >&2
    exit 1
  fi
  read_sns_functions
  read_open_proposals

  local entry id name target validator topic description summary open
  for entry in "${FUNCTIONS[@]}"; do
    IFS='|' read -r id name target validator topic description <<< "$entry"
    if [[ -n $(sns_function_of "$target") ]]; then
      echo "$target of $DEX_ID is registered already, as function $(sns_function_of "$target")."
      continue
    fi
    open=$(open_proposals_where ".AddGenericNervousSystemFunction? // empty
      | ((.id | tostring | gsub(\"_\"; \"\")) == \"$id\"
        or (.function_type[0].GenericNervousSystemFunction?.target_method_name[0] == \"$target\"
          and .function_type[0].GenericNervousSystemFunction?.target_canister_id[0] == \"$DEX_ID\"))")
    if [[ -n $open ]]; then
      echo "The proposal $open adding $target or the function id $id is still open: nothing is sent for it."
      continue
    fi
    if jq -e --arg id "$id" '.functions[] | select((.id | tostring | gsub("_"; "")) == $id)' <<< "$SNS_FUNCTIONS" > /dev/null; then
      echo "Error: the function id $id is taken by another function: choose another id for $target in $0." >&2
      exit 1
    fi
    summary=$(candid_text "Adds the function $id, \"$name\", to the ORIGYN SNS: $description

Target: $target of the Swapic DEX canister $DEX_ID. Validator: $validator of the same canister, which checks each proposal's payload and describes it before the vote. Topic: $topic.")
    echo "Proposing the function $id ($target)"
    send_sns_proposal "(record {
      title = \"Add the SNS function $name\";
      url = \"$URL\";
      summary = \"$summary\";
      action = opt variant { AddGenericNervousSystemFunction = record {
        id = $id : nat64;
        name = \"$name\";
        description = opt \"$description\";
        function_type = opt variant { GenericNervousSystemFunction = record {
          topic = opt variant { $topic };
          target_canister_id = opt principal \"$DEX_ID\";
          target_method_name = opt \"$target\";
          validator_canister_id = opt principal \"$DEX_ID\";
          validator_method_name = opt \"$validator\";
        } };
      } };
    })"
  done
}

# The ledgers the DEX has approved, one per line.
approved_ledgers() {
  local after="null" page count
  while true; do
    page=$(dfx canister call "$DEX_ID" get_tokens "(record { start_after = $after; limit = opt (500 : nat32) })" --query --network ic --output json) || {
      echo "Error: get_tokens of $DEX_ID failed." >&2
      exit 1
    }
    jq -e 'type == "array"' <<< "$page" > /dev/null || {
      echo "Error: get_tokens of $DEX_ID gave no list: $page" >&2
      exit 1
    }
    jq -r '.[].ledger' <<< "$page"
    count=$(jq 'length' <<< "$page")
    [[ $count -eq 0 ]] && break
    after="opt principal \"$(jq -r '.[-1].ledger' <<< "$page")\""
  done
}

# Sets ACTION to the Candid text of the ApproveToken action of the ledger $1 of kind $2, whose
# symbol must be $3: the symbol, decimals and fee as the ledger reports them now, and its module
# hash and controllers as canister_info reports them now; and appends a line to TOKEN_LINES.
# Call it as a command, not in $(...), so that a failed read stops the job.
approve_action() {
  local ledger=$1 kind=$2 symbol=$3 reported decimals fee hash controllers principal
  reported=$(dfx canister call "$ledger" icrc1_symbol '()' --query --network ic --output json | jq -r '.') || exit 1
  if [[ $reported != "$symbol" ]]; then
    echo "Error: the ledger $ledger reports the symbol '$reported', not $symbol as the token list says." >&2
    exit 1
  fi
  # dfx prints a nat with digit separators, such as "10_000"
  decimals=$(dfx canister call "$ledger" icrc1_decimals '()' --query --network ic --output json | jq -r '.' | tr -d '_') || exit 1
  fee=$(dfx canister call "$ledger" icrc1_fee '()' --query --network ic --output json | jq -r '.' | tr -d '_') || exit 1
  if [[ ! $decimals =~ ^[0-9]+$ || ! $fee =~ ^[0-9]+$ ]]; then
    echo "Error: the ledger $ledger reports the decimals '$decimals' and the fee '$fee'." >&2
    exit 1
  fi
  read_canister_info "$ledger"
  hash=${CANISTER_MODULE_HASH#0x}
  if [[ ! $hash =~ ^[0-9a-f]{64}$ ]]; then
    echo "Error: the ledger $ledger has the module hash '$CANISTER_MODULE_HASH'." >&2
    exit 1
  fi
  controllers=""
  for principal in $CANISTER_CONTROLLERS; do
    controllers="$controllers principal \"$principal\";"
  done
  TOKEN_LINES="$TOKEN_LINES
- $symbol: ledger $ledger, $kind ledger code, $decimals decimals, fee $fee, module hash $hash, controllers ${CANISTER_CONTROLLERS:-none}"
  ACTION="variant { ApproveToken = record {
    ledger = principal \"$ledger\";
    ledger_kind = variant { $kind };
    symbol = \"$symbol\";
    decimals = $decimals : nat8;
    fee = $fee : nat;
    ledger_module_hash = blob \"$(sed 's/../\\&/g' <<< "$hash")\";
    ledger_controllers = vec {$controllers };
  } }"
}

# Sends or applies one batch of approvals: $1 the Candid text of the actions (a vec), $2 the
# batch number, $3 the number of batches.
approve_batch() {
  local hex
  hex=$(didc encode -d "$DID_FILE" -t "(vec SettingsAction)" "($1)") || exit 1
  didc decode -d "$DID_FILE" -t "(vec SettingsAction)" "$hex" || exit 1
  if [[ $CHAIN_NETWORK == "staging" ]]; then
    local validation
    validation=$(dfx canister call "$DEX_ID" validate_settings_actions "$hex" --type raw --network ic --output json --candid "$DID_FILE") || exit 1
    if ! jq -e '.Ok' <<< "$validation" > /dev/null; then
      echo "Error: the staging DEX refused the batch: $validation" >&2
      exit 1
    fi
    echo "The staging DEX's own check of the batch:"
    jq -r '.Ok' <<< "$validation"
    dfx canister call "$DEX_ID" settings_actions "$hex" --type raw --network ic --candid "$DID_FILE" || exit 1
    return
  fi
  local summary
  summary=$(candid_text "Approves $(grep -c '^- ' <<< "$TOKEN_LINES") tokens on the Swapic DEX $DEX_ID (batch $2 of $3). When this proposal executes, each token can be deposited, swapped and pooled.

Each token as its ledger reported it when this proposal was made; the DEX checks the module hash and the controllers again when it executes:
$TOKEN_LINES

Ledger code Dfinity: a transfer whose reply was lost is sent again. Other: it waits for an SNS upgrade.")
  send_sns_proposal "(record {
    title = \"Approve tokens on the Swapic DEX ($2 of $3)\";
    url = \"$URL\";
    summary = \"$summary\";
    action = opt variant { ExecuteGenericNervousSystemFunction = record {
      function_id = $SETTINGS_FUNCTION_ID : nat64;
      payload = blob \"$(sed 's/../\\&/g' <<< "$hex")\";
    } };
  })"
}

approve_tokens() {
  local file="scripts/canister-deploy/swapic_dex-tokens-$CHAIN_NETWORK.txt"
  [[ -s $file ]] || {
    echo "Error: $file is missing." >&2
    exit 1
  }
  command -v didc > /dev/null || {
    echo "Error: the approvals need didc." >&2
    exit 1
  }
  read_dex_info
  if [[ $DEX_MODULE_HASH == "None" ]]; then
    echo "Error: $DEX_ID is empty: it is installed before its tokens are approved." >&2
    exit 1
  fi
  if [[ $CHAIN_NETWORK == "ic" ]]; then
    read_sns_functions
    if [[ $(sns_function_of settings_actions) != "$SETTINGS_FUNCTION_ID" ]]; then
      echo "Error: settings_actions of $DEX_ID is not SNS function $SETTINGS_FUNCTION_ID yet: run the job 'swapic_dex production register functions' and wait until its proposals are adopted." >&2
      exit 1
    fi
    # A settings proposal still open may approve some of the same tokens: wait until it is
    # decided, so that no token is proposed twice and no batch fails on one already approved.
    read_open_proposals
    local open
    open=$(open_proposals_where "(.ExecuteGenericNervousSystemFunction?.function_id // \"\" | tostring | gsub(\"_\"; \"\")) == \"$SETTINGS_FUNCTION_ID\"")
    if [[ -n $open ]]; then
      echo "Error: the settings proposal $open is still open: run this job again once it is decided." >&2
      exit 1
    fi
  else
    local governance pipeline
    governance=$(dfx canister call "$DEX_ID" get_config '()' --query --network ic --output json | jq -r '.sns_governance') || exit 1
    pipeline=$(dfx identity get-principal) || exit 1
    if [[ $governance != "$pipeline" ]]; then
      echo "Error: the staging DEX's governance caller is $governance, not the pipeline key $pipeline: run a pipeline with REINSTALL_STAGING=swapic_dex first." >&2
      exit 1
    fi
  fi

  local approved
  approved=$(approved_ledgers) || exit 1
  local -a pending=()
  local ledger kind symbol
  while read -r ledger kind symbol; do
    [[ -z $ledger || $ledger == \#* ]] && continue
    if [[ ! $ledger =~ ^[a-z0-9]{5}(-[a-z0-9]{5})*-[a-z0-9]{3}$ || ! $kind =~ ^(Dfinity|Other)$ || ! $symbol =~ ^[A-Za-z0-9]{1,32}$ ]]; then
      echo "Error: '$ledger $kind $symbol' in $file is not 'ledger Dfinity|Other SYMBOL'." >&2
      exit 1
    fi
    if grep -qx "$ledger" <<< "$approved"; then
      echo "$symbol ($ledger) is approved already."
      continue
    fi
    pending+=("$ledger $kind $symbol")
  done < "$file"

  local total=${#pending[@]}
  if [[ $total -eq 0 ]]; then
    echo "Every token of $file is approved already: nothing to do."
    return
  fi
  # At most 20 actions per proposal (MAX_ACTIONS in the DEX), in batches of even size.
  local batches=$(((total + 19) / 20))
  local size=$(((total + batches - 1) / batches))
  local batch=1 start actions entry
  for ((start = 0; start < total; start += size)); do
    actions="vec {"
    TOKEN_LINES=""
    for entry in "${pending[@]:start:size}"; do
      read -r ledger kind symbol <<< "$entry"
      approve_action "$ledger" "$kind" "$symbol"
      actions="$actions
  $ACTION;"
    done
    actions="$actions
}"
    echo "Batch $batch of $batches:$TOKEN_LINES"
    approve_batch "$actions" "$batch" "$batches"
    batch=$((batch + 1))
  done
}

case $STEP in
  hand-over) hand_over ;;
  functions) register_functions ;;
  approve-tokens) approve_tokens ;;
esac
