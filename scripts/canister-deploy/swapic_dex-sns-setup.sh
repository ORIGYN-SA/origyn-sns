#!/usr/bin/env bash

# The SNS steps of swapic_dex, run by manual jobs of scripts/ci-cd/.swapic_dex.yml, never by
# hand. The launch on ic is two rounds of votes, in the tag pipeline of
# swapic_dex-vX.Y.Z-install:
#   launch          Round 1. The production pipeline key, a controller of the empty canister,
#                   installs this tag's wasm with the Init argument, sets the freezing threshold
#                   (90 days) and the heap limit (1 GiB), adds SNS root as a controller, and
#                   proposes RegisterDappCanisters (once adopted, root is the only controller)
#                   and the SNS functions settings (2005) and safety (2006). Everything is
#                   checked before the first change.
#   approve-tokens  Round 2. Once the DEX is registered and the settings function exists,
#                   proposes the approval of the tokens of swapic_dex-tokens-ic.txt that the DEX
#                   has not approved yet, at most 20 per proposal. Its adoption opens the DEX. In
#                   the tag pipeline of a later release, it proposes the tokens added since.
#   functions       Proposes the SNS functions SWAPIC_DEX_FUNCTIONS names (default: settings
#                   safety) that are not registered yet, in any release tag pipeline: to repair
#                   the launch, or to add treasury (2007) the day the protocol fee is turned on.
# On staging, approve-tokens approves the tokens of swapic_dex-tokens-staging.txt directly: the
# staging pipeline key is the staging DEX's governance caller (deploy-swapic_dex.sh).
#
# Each step first checks on the IC that the step before it is done, and stops otherwise; a step
# that is already done, or whose proposal is still open, sends nothing, so a job may run again.
# Every ic proposal comes from the production proposer neuron.

set -o pipefail

STEP=$1
CHAIN_NETWORK=${2:-ic}

if [[ ! $STEP =~ ^(launch|functions|approve-tokens)$ || ! $CHAIN_NETWORK =~ ^(ic|staging)$ ]]; then
  echo "Usage: $0 launch|functions|approve-tokens [ic|staging]" >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "staging" && $STEP != "approve-tokens" ]]; then
  echo "Error: $STEP is a step of the ic launch only." >&2
  exit 2
fi
if [[ $CHAIN_NETWORK == "ic" && $STEP == "launch" && ! ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+-install$ ]]; then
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
WASM="backend/canisters/swapic_dex/target/wasm32-unknown-unknown/release/swapic_dex_canister.wasm.gz"
SETTINGS_FUNCTION_ID=2005

# Sets TAG_MODULE_HASH to 0x and the sha256 of this tag's production wasm, after checking it is
# the file the production build made. Call it as a command.
read_tag_module_hash() {
  sha256sum -c "$WASM.sha256" || exit 1
  TAG_MODULE_HASH="0x$(sha256sum "$WASM" | cut -d ' ' -f 1)"
}

# The SNS functions of the DEX, by name: id|name|target method|validator method|topic|description.
function_entry() {
  case $1 in
    settings) echo "$SETTINGS_FUNCTION_ID|Swapic DEX settings|settings_actions|validate_settings_actions|ApplicationBusinessLogic|Approves tokens, adds fee tiers, sets the protocol fee and the limits of the Swapic DEX, and has it read a token's ledger fee again." ;;
    safety) echo "2006|Swapic DEX safety|safety_actions|validate_safety_actions|ApplicationBusinessLogic|Sets the guardian keys of the Swapic DEX, pauses or unpauses one token, and turns its switches (deposits, withdrawals, swaps, adding and removing liquidity) on or off." ;;
    treasury) echo "2007|Swapic DEX treasury|treasury_actions|validate_treasury_actions|TreasuryAssetManagement|Sends protocol fees collected by the Swapic DEX to an account." ;;
    *)
      echo "Error: '$1' is not an SNS function of the DEX (settings, safety, treasury)." >&2
      exit 2
      ;;
  esac
}

# Sets FUNCTION_ENTRIES to the entries of the function names $1 (spaces or commas between them)
# that still need a proposal: not registered yet and not in an open proposal. Stops when an id is
# taken by another function. Needs read_sns_functions and read_open_proposals first.
pending_functions() {
  local name entry id target open
  FUNCTION_ENTRIES=()
  for name in $(tr ',' ' ' <<< "$1"); do
    entry=$(function_entry "$name") || exit 2
    IFS='|' read -r id _ target _ _ _ <<< "$entry"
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
    FUNCTION_ENTRIES+=("$entry")
  done
  if [[ ${#FUNCTION_ENTRIES[@]} -gt 0 ]] && ! quill_keeps_topics; then
    echo "Error: $(quill --version 2> /dev/null || echo 'no quill') would drop the topic of an SNS function, and SNS governance refuses the proposal without it: quill 0.5.4 or later is needed (the job's .include quill installs it)." >&2
    exit 1
  fi
}

# Whether the quill on the PATH keeps the topic of a GenericNervousSystemFunction: from 0.5.4
# on. An older quill drops the field from the proposal without a word (pipeline 66339).
quill_keeps_topics() {
  local version
  version=$(quill --version 2> /dev/null | grep -o '[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*' | head -n 1)
  [[ -n $version && $(printf '%s\n' 0.5.4 "$version" | sort -V | head -n 1) == 0.5.4 ]]
}

# Proposes AddGenericNervousSystemFunction for each entry of FUNCTION_ENTRIES.
propose_functions() {
  local entry id name target validator topic description summary
  for entry in "${FUNCTION_ENTRIES[@]}"; do
    IFS='|' read -r id name target validator topic description <<< "$entry"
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

# Round 1 of the launch (the header). Every check comes before the first change, and each change
# is skipped when it is done already, so the job may run again after a failure.
launch() {
  # Checks, before anything changes.
  . ./scripts/extract_commit_tag_data_and_commit_sha.sh swapic_dex ic
  . ./scripts/canister-deploy/swapic_dex-init-arg.sh
  swapic_dex_ic_init_argument
  swapic_dex_guardians_include_pipeline_key
  read_tag_module_hash
  command -v didc > /dev/null || {
    echo "Error: the Init argument needs didc." >&2
    exit 1
  }
  local init_hex changelog
  init_hex=$(didc encode -d "$DID_FILE" -t "(Args)" "$IC_INIT_ARGUMENT") || exit 1
  echo "The Init argument, encoded with didc as (Args): $init_hex"
  didc decode -d "$DID_FILE" -t "(Args)" "$init_hex" || exit 1
  ./scripts/parse_changelog.sh swapic_dex "$VERSION" backend || exit 1
  changelog=$(cat CHANGELOG.md)
  rm -f CHANGELOG.md

  local registered=false pipeline
  dex_registered && registered=true
  pipeline=$(dfx identity get-principal) || exit 1
  read_dex_info
  if [[ $DEX_MODULE_HASH != "None" && $DEX_MODULE_HASH != "$TAG_MODULE_HASH" ]]; then
    echo "Error: $DEX_ID runs $DEX_MODULE_HASH, not this tag's wasm $TAG_MODULE_HASH: a person must check it before anything is done." >&2
    exit 1
  fi
  if [[ $registered == false && " $DEX_CONTROLLERS " != *" $pipeline "* ]]; then
    echo "Error: the pipeline key $pipeline is not a controller of $DEX_ID (controllers: $DEX_CONTROLLERS)." >&2
    exit 1
  fi
  if [[ $registered == true && $DEX_MODULE_HASH == "None" ]]; then
    echo "Error: $DEX_ID is registered with the SNS but empty: only an SNS install proposal can install it now." >&2
    exit 1
  fi
  read_sns_functions
  read_open_proposals
  pending_functions "settings safety"
  local register_open
  register_open=$(open_proposals_where "(.RegisterDappCanisters?.canister_ids // []) | index(\"$DEX_ID\") != null")

  if [[ $registered == false ]]; then
    echo "The status of $DEX_ID before the launch:"
    dfx canister status "$DEX_ID" --network ic || exit 1

    # The install, only into the empty canister.
    if [[ $DEX_MODULE_HASH == "None" ]]; then
      echo "Installing this tag's wasm into $DEX_ID"
      dfx canister install "$DEX_ID" --network ic --mode install --wasm "$WASM" \
        --argument "$init_hex" --argument-type raw || exit 1
      read_dex_info
      if [[ $DEX_MODULE_HASH != "$TAG_MODULE_HASH" ]]; then
        echo "Error: after the install $DEX_ID runs $DEX_MODULE_HASH, not $TAG_MODULE_HASH." >&2
        exit 1
      fi
    else
      echo "$DEX_ID runs this tag's wasm already: no install."
    fi
    local config governance guardians_found guardians_expected
    config=$(dfx canister call "$DEX_ID" get_config '()' --query --network ic --output json --candid "$DID_FILE") || exit 1
    governance=$(jq -r '.sns_governance.ic // empty' canister_ids.json)
    guardians_found=$(jq -r '.guardians[]' <<< "$config" | sort | tr '\n' ' ')
    guardians_expected=$(grep -v '^ *//' "$SWAPIC_DEX_GUARDIANS_FILE" | grep -o 'principal "[^"]*"' | cut -d '"' -f 2 | sort | tr '\n' ' ')
    if [[ $(jq -r '.sns_governance' <<< "$config") != "$governance" || $guardians_found != "$guardians_expected" || $(jq -r '.commit_hash' <<< "$config") != "$COMMIT_SHA" ]]; then
      echo "Error: the config of $DEX_ID is not the Init argument of this tag: $config" >&2
      exit 1
    fi

    # 01-rollout 1.6: a freezing threshold of 90 days and a heap of at most 1 GiB, set after the
    # install, then SNS root as a controller.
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

    # The register vote is the vote on the code: its text names the wasm, the Init argument and
    # the changelog of this version.
    if [[ -n $register_open ]]; then
      echo "The proposal $register_open registering $DEX_ID is still open: it is not sent again."
    else
      local summary
      summary=$(candid_text "Registers the Swapic DEX canister $DEX_ID with the ORIGYN SNS. When this proposal executes, SNS root becomes the canister's only controller.

The canister already runs the release $CI_COMMIT_TAG, installed by the ORIGYN pipeline key into the empty canister: module hash ${TAG_MODULE_HASH#0x}, the sha256 of swapic_dex_canister.wasm.gz in the GitHub release of that tag, which anyone can rebuild reproducibly to check. It has no approved token, so nothing can be deposited, swapped or pooled until a later SNS vote approves tokens. Freezing threshold 90 days, heap limit 1 GiB.

Its Init argument:
$IC_INIT_ARGUMENT

$changelog")
      send_sns_proposal "(record {
    title = \"Register the Swapic DEX canister (release $VERSION)\";
    url = \"$URL\";
    summary = \"$summary\";
    action = opt variant { RegisterDappCanisters = record { canister_ids = vec { principal \"$DEX_ID\" } } };
  })"
    fi
  else
    echo "$DEX_ID is a dapp canister of the ORIGYN SNS already: no install and no register proposal."
  fi

  propose_functions
}

register_functions() {
  read_tag_module_hash
  read_dex_info
  if [[ $DEX_MODULE_HASH != "$TAG_MODULE_HASH" ]]; then
    echo "Error: $DEX_ID runs $DEX_MODULE_HASH, not this tag's wasm $TAG_MODULE_HASH: functions are proposed only for the code that runs." >&2
    exit 1
  fi
  read_sns_functions
  read_open_proposals
  pending_functions "${SWAPIC_DEX_FUNCTIONS:-settings safety}"
  propose_functions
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
    # The pipeline installed the code before the SNS took the canister over, so the DEX opens
    # only once the SNS alone controls it and it runs this tag's code: not while the register
    # vote is open or was rejected, and not if another controller changed the code meanwhile.
    if ! dex_registered; then
      echo "Error: $DEX_ID is not a dapp canister of the ORIGYN SNS yet: wait until the register proposal of the launch is adopted." >&2
      exit 1
    fi
    if [[ $DEX_CONTROLLERS != "$SNS_ROOT" ]]; then
      echo "Error: the controllers of $DEX_ID are '$DEX_CONTROLLERS', not SNS root $SNS_ROOT alone." >&2
      exit 1
    fi
    read_tag_module_hash
    if [[ $DEX_MODULE_HASH != "$TAG_MODULE_HASH" ]]; then
      echo "Error: $DEX_ID runs $DEX_MODULE_HASH, not this tag's wasm $TAG_MODULE_HASH." >&2
      exit 1
    fi
    read_sns_functions
    if [[ $(sns_function_of settings_actions) != "$SETTINGS_FUNCTION_ID" ]]; then
      echo "Error: settings_actions of $DEX_ID is not SNS function $SETTINGS_FUNCTION_ID yet: wait until its proposal from the launch is adopted (or run the job 'swapic_dex production register functions')." >&2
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
  launch) launch ;;
  functions) register_functions ;;
  approve-tokens) approve_tokens ;;
esac
