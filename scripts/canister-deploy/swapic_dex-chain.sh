#!/usr/bin/env bash

# Shared by deploy-swapic_dex.sh and swapic_dex-sns-setup.sh, which source it: what the IC says
# about the swapic_dex canister and the ORIGYN SNS, and the sending of an SNS proposal. Every
# read is a query or canister_info, so it changes nothing.
#
# CHAIN_NETWORK names the column of canister_ids.json: ic (the default) or staging. Both
# canisters live on the IC, so every call goes to it by canister id (--network ic); on staging
# only the key that signs differs.

CHAIN_NETWORK=${CHAIN_NETWORK:-ic}
DEX_ID=$(jq -r --arg network "$CHAIN_NETWORK" '.swapic_dex[$network] // empty' canister_ids.json)
if [[ -z $DEX_ID ]]; then
  echo "Error: canister_ids.json has no swapic_dex id on $CHAIN_NETWORK." >&2
  exit 1
fi
if [[ $CHAIN_NETWORK == "ic" ]]; then
  SNS_ROOT=$(jq -r '.sns_root.ic // empty' canister_ids.json)
  SNS_GOVERNANCE=$(jq -r '.sns_governance.ic // empty' canister_ids.json)
  if [[ -z $SNS_ROOT || -z $SNS_GOVERNANCE ]]; then
    echo "Error: canister_ids.json lacks the ic id of sns_root or sns_governance." >&2
    exit 1
  fi
fi

# Reads the canister's canister_info into DEX_MODULE_HASH ("None" while it is empty, else
# 0x...) and DEX_CONTROLLERS (sorted, one space between them). Call it as a command, not in
# $(...), so that a failed read stops the job.
read_dex_info() {
  read_canister_info "$DEX_ID"
  DEX_MODULE_HASH=$CANISTER_MODULE_HASH
  DEX_CONTROLLERS=$CANISTER_CONTROLLERS
}

# The same for any canister $1, into CANISTER_MODULE_HASH and CANISTER_CONTROLLERS.
read_canister_info() {
  local info
  info=$(dfx canister info "$1" --network ic) || {
    echo "Error: canister_info of $1 failed." >&2
    exit 1
  }
  CANISTER_MODULE_HASH=$(sed -n 's/^Module hash: //p' <<< "$info")
  CANISTER_CONTROLLERS=$(sed -n 's/^Controllers: //p' <<< "$info" | tr ' ' '\n' | sed '/^$/d' | sort | tr '\n' ' ' | sed 's/ $//')
  if [[ -z $CANISTER_MODULE_HASH ]]; then
    echo "Error: could not read the module hash of $1 from: $info" >&2
    exit 1
  fi
}

# Succeeds when SNS root lists the canister among its dapp canisters (ic only).
dex_registered() {
  local dapps
  dapps=$(dfx canister call "$SNS_ROOT" list_sns_canisters '(record {})' --query --network ic --output json) || {
    echo "Error: list_sns_canisters of SNS root $SNS_ROOT failed." >&2
    exit 1
  }
  jq -e '.dapps | type == "array"' <<< "$dapps" > /dev/null || {
    echo "Error: SNS root's answer has no list of dapp canisters: $dapps" >&2
    exit 1
  }
  jq -e --arg dex "$DEX_ID" '.dapps | index($dex) != null' <<< "$dapps" > /dev/null
}

# Reads SNS governance's functions into SNS_FUNCTIONS, as JSON (ic only).
read_sns_functions() {
  SNS_FUNCTIONS=$(dfx canister call "$SNS_GOVERNANCE" list_nervous_system_functions '()' --query --network ic --output json) || {
    echo "Error: list_nervous_system_functions of SNS governance failed." >&2
    exit 1
  }
  jq -e '.functions | type == "array"' <<< "$SNS_FUNCTIONS" > /dev/null || {
    echo "Error: SNS governance's answer has no list of functions: $SNS_FUNCTIONS" >&2
    exit 1
  }
}

# The id of the SNS function whose target is the DEX's method $1, or nothing.
sns_function_of() {
  jq -r --arg dex "$DEX_ID" --arg target "$1" '.functions[]
    | select((.function_type[0].GenericNervousSystemFunction? // empty)
        | .target_canister_id[0] == $dex and .target_method_name[0] == $target)
    | .id | tostring | gsub("_"; "")' <<< "$SNS_FUNCTIONS" | head -n 1
}

# Reads into OPEN_PROPOSALS (JSON) the SNS proposals that are open, or adopted and not yet
# executed: a step must not send a second proposal for what one of them already does (ic only).
read_open_proposals() {
  OPEN_PROPOSALS=$(dfx canister call "$SNS_GOVERNANCE" list_proposals '(record {
    include_reward_status = vec {};
    before_proposal = null;
    limit = 100 : nat32;
    exclude_type = vec {};
    include_status = vec { 1 : int32; 3 : int32 };
  })' --query --network ic --output json) || {
    echo "Error: list_proposals of SNS governance failed." >&2
    exit 1
  }
  jq -e '.proposals | type == "array"' <<< "$OPEN_PROPOSALS" > /dev/null || {
    echo "Error: SNS governance's answer has no list of proposals: $OPEN_PROPOSALS" >&2
    exit 1
  }
  if [[ $(jq '.proposals | length' <<< "$OPEN_PROPOSALS") -ge 100 ]]; then
    echo "Error: 100 or more SNS proposals are open, more than this check reads: check them by hand." >&2
    exit 1
  fi
}

# The ids of the open proposals (read_open_proposals) that the jq filter $1 selects, one space
# between them. The filter gets each proposal's action, the Action variant of its payload.
open_proposals_where() {
  jq -r "[.proposals[] | select(.proposal[0].action[0] | $1) | .id[0].id | tostring] | join(\" \")" <<< "$OPEN_PROPOSALS"
}

# Candid text escaping for a summary: backslashes, double quotes and line breaks.
candid_text() {
  sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' <<< "$1" | awk 'BEGIN { ORS = "\\n" } { print }'
}

# Sends the SNS proposal $1 (Candid text of a Proposal) from the production proposer neuron,
# and stops the job unless governance answers with a new proposal id.
send_sns_proposal() {
  local response status
  . ./scripts/prepare_sns_canister_ids.sh ic > /dev/null || exit 1
  rm -f message.json
  quill sns --canister-ids-file sns_canister_ids.json --pem-file "$PEM_FILE" \
    make-proposal "$SNS_PROPOSER_NEURON_ID_PRODUCTION" --proposal "$1" > message.json || {
    echo "Error: quill could not sign the proposal." >&2
    exit 1
  }
  status=0
  response=$(quill send message.json --yes 2>&1) || status=$?
  rm -f message.json
  echo "$response" | cut -c1-500
  # quill exits with 0 even when governance refuses the proposal: only this line means it exists.
  if [[ $status -ne 0 ]] || ! grep -q "Successfully created new proposal with ID" <<< "$response"; then
    echo "Error: SNS governance did not report a new proposal (exit $status). Check the SNS proposals before you run this job again." >&2
    exit 1
  fi
}
