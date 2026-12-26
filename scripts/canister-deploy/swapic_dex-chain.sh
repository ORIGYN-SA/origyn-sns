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

# Sends the SNS proposal $1 (Candid text of a Proposal record) from the production proposer
# neuron, with the job's dfx identity (the production pipeline key, a hotkey of that neuron), and
# stops the job unless governance answers with a new proposal id. Needs didc.
#
# The text is encoded with SNS governance's own Candid interface, read from the canister, and
# the job sends those bytes as they are. quill typed it with the Rust types of an older IC, and
# the repo's sns_governance can.did (dfx.json) is as old: neither knows the topic of a function,
# Candid drops what the type lacks without a word, and SNS governance refused the function
# (pipelines 66339 and 66342, 2026-12-24 and 25).
send_sns_proposal() {
  local neuron interface hex decoded response status id
  neuron=$SNS_PROPOSER_NEURON_ID_PRODUCTION
  if [[ ! $neuron =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "Error: SNS_PROPOSER_NEURON_ID_PRODUCTION is not an SNS neuron id (64 hex digits)." >&2
    exit 1
  fi
  interface=$(mktemp) || exit 1
  dfx canister metadata "$SNS_GOVERNANCE" candid:service --network ic > "$interface" && [[ -s $interface ]] || {
    echo "Error: could not read the Candid interface of SNS governance $SNS_GOVERNANCE." >&2
    exit 1
  }
  hex=$(didc encode -d "$interface" -t '(ManageNeuron)' "(record {
    subaccount = blob \"$(sed 's/../\\&/g' <<< "$neuron")\";
    command = opt variant { MakeProposal = $1 };
  })") || exit 1
  decoded=$(didc decode -d "$interface" -t '(ManageNeuron)' "$hex") || exit 1
  echo "SNS governance receives:"
  echo "$decoded" | cut -c1-500
  if grep -q 'topic = opt variant' <<< "$1" && ! grep -q 'topic = opt variant' <<< "$decoded"; then
    echo "Error: SNS governance's Candid interface dropped the topic of the function: nothing was sent." >&2
    exit 1
  fi
  status=0
  response=$(dfx canister call "$SNS_GOVERNANCE" manage_neuron "$hex" --type raw --candid "$interface" --network ic --output json) || status=$?
  rm -f "$interface"
  echo "$response" | cut -c1-500
  # dfx exits with 0 when governance answers with an error: only a proposal id means it exists.
  id=$(jq -r '.command[0].MakeProposal.proposal_id[0].id // empty | tostring | gsub("_"; "")' <<< "$response" 2> /dev/null)
  if [[ $status -ne 0 || ! $id =~ ^[0-9]+$ ]]; then
    jq -r '.command[0].Error.error_message // empty' <<< "$response" 2> /dev/null
    echo "Error: SNS governance did not report a new proposal (exit $status). Check the SNS proposals before you run this job again." >&2
    exit 1
  fi
  echo "Created the SNS proposal $id."
}
