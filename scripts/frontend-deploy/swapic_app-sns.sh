#!/usr/bin/env bash

# The SNS steps of the Swapic app (swapic_app), run by manual jobs of scripts/ci-cd/.swapic_app.yml
# in the tag pipeline of swapic_app-vX.Y.Z, never by hand:
#   function  Proposes the SNS function of frontend_config.json (2008) that commits a proposed
#             batch of the app's asset canister, the way 2004 does for the GLDT swap app. It is
#             needed once, before the first release. Sends nothing when the function is
#             registered already or an open proposal adds it, so the job may run again.
#   check     Run by the release job before anything is uploaded. Stops unless that function is
#             registered with the app's canister as its target, SNS governance holds the Commit
#             permission there (so that the release proposal can be executed) and the job's key
#             the Prepare permission, the job's key is not a controller of that canister, and no
#             one else but a controller may commit, prepare or manage permissions: a key left from
#             an earlier way of deploying, or a pipeline key made a controller, could otherwise
#             put a build live with no vote.
# Everything else is a read. The proposal comes from the production proposer neuron.

set -o pipefail

STEP=$1
CANISTER_NAME=${CANISTER_NAME:-swapic_app}

if [[ ! $STEP =~ ^(function|check)$ ]]; then
  echo "Usage: $0 function|check" >&2
  exit 2
fi

# SNS governance's id, the reads of its functions and proposals, and send_sns_proposal
CHAIN_NETWORK=ic
. ./scripts/canister-deploy/swapic_dex-chain.sh

CONFIG_FRONTEND="scripts/frontend-deploy/frontend_config.json"
APP_ID=$(jq -r --arg fe "$CANISTER_NAME" '.[$fe].ic // empty' canister_ids.json)
FID=$(jq -r --arg fe "$CANISTER_NAME" '.[$fe].sns_function_id // empty' $CONFIG_FRONTEND)
NAME=$(jq -r --arg fe "$CANISTER_NAME" '.[$fe].name // empty' $CONFIG_FRONTEND)
APP_URL=$(jq -r --arg fe "$CANISTER_NAME" '.[$fe].url // empty' $CONFIG_FRONTEND)
if [[ -z $APP_ID || ! $FID =~ ^[0-9]+$ || -z $NAME || -z $APP_URL ]]; then
  echo "Error: canister_ids.json or $CONFIG_FRONTEND lacks the ic id, the sns_function_id, the name or the url of $CANISTER_NAME." >&2
  exit 1
fi

# The SNS function $FID as JSON, or nothing. Needs read_sns_functions first.
function_by_id() {
  jq -c --arg id "$FID" '.functions[] | select((.id | tostring | gsub("_"; "")) == $id)' <<< "$SNS_FUNCTIONS"
}

# The id of the SNS function that commits batches of the app's canister, or nothing.
function_of_app() {
  jq -r --arg app "$APP_ID" '.functions[]
    | select((.function_type[0].GenericNervousSystemFunction? // empty)
        | .target_canister_id[0] == $app and .target_method_name[0] == "commit_proposed_batch")
    | .id | tostring | gsub("_"; "")' <<< "$SNS_FUNCTIONS" | head -n 1
}

propose_function() {
  local registered open summary
  read_sns_functions
  read_open_proposals
  registered=$(function_of_app)
  if [[ -n $registered ]]; then
    if [[ $registered != "$FID" ]]; then
      echo "Error: SNS governance has commit_proposed_batch of $APP_ID as the function $registered, and $CONFIG_FRONTEND names $FID." >&2
      exit 1
    fi
    echo "commit_proposed_batch of $APP_ID is registered already, as the function $FID: nothing is sent."
    return
  fi
  if [[ -n $(function_by_id) ]]; then
    echo "Error: the function id $FID is taken by another function: choose another sns_function_id for $CANISTER_NAME in $CONFIG_FRONTEND." >&2
    exit 1
  fi
  open=$(open_proposals_where ".AddGenericNervousSystemFunction? // empty
    | ((.id | tostring | gsub(\"_\"; \"\")) == \"$FID\"
      or (.function_type[0].GenericNervousSystemFunction?.target_method_name[0] == \"commit_proposed_batch\"
        and .function_type[0].GenericNervousSystemFunction?.target_canister_id[0] == \"$APP_ID\"))")
  if [[ -n $open ]]; then
    echo "The proposal $open adding the function $FID or commit_proposed_batch of $APP_ID is still open: nothing is sent."
    return
  fi
  summary=$(candid_text "Adds the function $FID, \"Upgrade $NAME.\", to the ORIGYN SNS. An adopted proposal of this function puts a new version of the Swapic app live on $APP_URL: it commits the build that the release pipeline uploaded to the app's asset canister as a proposed batch, the way the function 2004 does for the GLDT swap app.

Target: commit_proposed_batch of the asset canister $APP_ID. Validator: validate_commit_proposed_batch of the same canister, which checks the batch and its evidence before the vote. Topic: DappCanisterManagement.")
  echo "Proposing the function $FID (commit_proposed_batch of $APP_ID)"
  send_sns_proposal "record {
    title = \"Add the SNS function Upgrade $NAME\";
    url = \"https://github.com/ORIGYN-SA/origyn-sns/commit/${CI_COMMIT_SHA:-}\";
    summary = \"$summary\";
    action = opt variant { AddGenericNervousSystemFunction = record {
      id = $FID : nat64;
      name = \"Upgrade $NAME.\";
      description = opt \"Proposal to upgrade the $NAME to a new version.\";
      function_type = opt variant { GenericNervousSystemFunction = record {
        topic = opt variant { DappCanisterManagement };
        target_canister_id = opt principal \"$APP_ID\";
        target_method_name = opt \"commit_proposed_batch\";
        validator_canister_id = opt principal \"$APP_ID\";
        validator_method_name = opt \"validate_commit_proposed_batch\";
      } };
    } };
  }"
}

# The principals that hold the permission $1 on the app's canister, as a JSON array.
holders_of() {
  local holders
  holders=$(dfx canister call "$APP_ID" list_permitted "(record { permission = variant { $1 } })" --network ic --output json) || {
    echo "Error: list_permitted $1 of $APP_ID failed. Nothing was uploaded." >&2
    exit 1
  }
  if ! jq -e 'type == "array"' <<< "$holders" > /dev/null; then
    echo "Error: list_permitted $1 of $APP_ID answered $holders. Nothing was uploaded." >&2
    exit 1
  fi
  echo "$holders"
}

check_release() {
  local function target method key holders permission allowed extra
  read_sns_functions
  function=$(function_by_id)
  if [[ -z $function ]]; then
    echo "Error: the SNS function $FID is not registered yet: run the job \"swapic_app sns function\" and wait for its vote. Nothing was uploaded." >&2
    exit 1
  fi
  target=$(jq -r '.function_type[0].GenericNervousSystemFunction.target_canister_id[0] // empty' <<< "$function")
  method=$(jq -r '.function_type[0].GenericNervousSystemFunction.target_method_name[0] // empty' <<< "$function")
  if [[ $target != "$APP_ID" || $method != "commit_proposed_batch" ]]; then
    echo "Error: the SNS function $FID calls '$method' of '$target', not commit_proposed_batch of $APP_ID. Nothing was uploaded." >&2
    exit 1
  fi
  read_canister_info "$APP_ID"
  key=$(dfx identity get-principal) || exit 1
  if [[ " $CANISTER_CONTROLLERS " == *" $key "* ]]; then
    echo "Error: this job's key $key is a controller of $APP_ID, so it could change the app with no vote: remove it from the controllers first. Nothing was uploaded." >&2
    exit 1
  fi
  for permission in Commit Prepare ManagePermissions; do
    holders=$(holders_of $permission) || exit 1
    case $permission in
      Commit)
        allowed=$SNS_GOVERNANCE
        if ! jq -e --arg p "$SNS_GOVERNANCE" 'index($p) != null' <<< "$holders" > /dev/null; then
          echo "Error: SNS governance $SNS_GOVERNANCE holds no Commit permission on $APP_ID, so the release proposal could not be executed. Nothing was uploaded." >&2
          exit 1
        fi
        ;;
      Prepare)
        allowed=$key
        if ! jq -e --arg p "$key" 'index($p) != null' <<< "$holders" > /dev/null; then
          echo "Error: this job's key $key holds no Prepare permission on $APP_ID, so it could not upload the build. Nothing was uploaded." >&2
          exit 1
        fi
        ;;
      ManagePermissions) allowed=$SNS_GOVERNANCE ;;
    esac
    extra=$(jq -r --arg allowed "$allowed" --arg controllers "$CANISTER_CONTROLLERS" \
      '($controllers | split(" ")) as $c | .[] | . as $p | select($p != $allowed and ($c | index($p) | not))' <<< "$holders" | tr '\n' ' ')
    if [[ -n $extra ]]; then
      echo "Error: $extra(not a controller) may $permission on $APP_ID outside the release by vote: revoke it first. Nothing was uploaded." >&2
      exit 1
    fi
  done
  echo "The SNS function $FID commits batches of $APP_ID. Commit: SNS governance; Prepare: this job's key, not a controller; ManagePermissions: SNS governance; no one else but the controllers ($CANISTER_CONTROLLERS)."
}

case $STEP in
  function) propose_function ;;
  check) check_release ;;
esac
