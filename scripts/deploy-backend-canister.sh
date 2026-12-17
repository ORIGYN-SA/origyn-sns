#!/usr/bin/env bash

CANISTER=$1
NETWORK=$2
ARGUMENTS=$3
DEPLOYMENT_VIA=$4
VERSION=$5
REINSTALL=$6


echo -e "CANISTER: $CANISTER \nNETWORK: $NETWORK \nARGUMENTS: $ARGUMENTS \nDEPLOYMENT_VIA: $DEPLOYMENT_VIA \nTAG: $CI_COMMIT_TAG"

# only allow deployments to local, staging and ic
if [[ ! $NETWORK =~ ^(local|staging|ic)$ ]]; then
  echo "Error: unknown network for deployment"
  exit 2
fi

# if deployment is to production/ic, the CI_COMMIT_TAG needs to match the expected pattern
# (swapic_dex has an -install tag instead of -reinstall: the first install of its empty canister)
TAG_SUFFIX='(-reinstall)?'
if [[ $CANISTER == "swapic_dex" ]]; then
  TAG_SUFFIX='(-install)?'
fi
if [[ $NETWORK == ic && ! $CI_COMMIT_TAG =~ ^($CANISTER-v[0-9]+\.[0-9]+\.[0-9]+$TAG_SUFFIX)$ ]]; then
  echo "Error: Enter valid commit tag to deploy to production. Received $CI_COMMIT_TAG."
  exit 2
fi

# swapic_dex on ic: never a reinstall, which would wipe the DEX's books and its transfer
# journal; and nothing at all while canister_ids.json has no swapic_dex id on ic.
if [[ $CANISTER == "swapic_dex" && $NETWORK == "ic" ]]; then
  if [[ $REINSTALL == "reinstall" || $CI_COMMIT_TAG == *-reinstall ]]; then
    echo "Error: swapic_dex is never reinstalled." >&2
    exit 2
  fi
  if [[ -z $(jq -r '.swapic_dex.ic // empty' canister_ids.json) ]]; then
    echo "Error: canister_ids.json has no swapic_dex id on ic, so nothing is proposed." >&2
    exit 2
  fi
fi

if [[ $DEPLOYMENT_VIA == "direct" || $NETWORK != "ic" ]]; then

  if [[ $REINSTALL == "reinstall" ]]; then
    echo "Reinstalling $CANISTER directly via dfx with arguments: $ARGUMENTS"
    dfx canister install $CANISTER \
      -q \
      --network $NETWORK \
      --mode reinstall \
      --argument "$ARGUMENTS" \
      --wasm backend/canisters/$CANISTER/target/wasm32-unknown-unknown/release/${CANISTER}_canister.wasm.gz \
      -y

    # install_code preserves the canister's running status, so ensure it is
    # running afterwards (a previously stopped canister stays stopped otherwise).
    echo "Attemping to start canister $CANISTER";
    dfx canister start $CANISTER --network $NETWORK;
  else
    echo "Upgrading $CANISTER directly via dfx with arguments: $ARGUMENTS"

    echo "Attemping to stop canister $CANISTER";
    dfx canister stop $CANISTER --network $NETWORK;

    echo "Attemping to install canister $CANISTER"
    dfx canister install $CANISTER \
      -q \
      --network $NETWORK \
      --mode upgrade \
      --argument "$ARGUMENTS" \
      --wasm backend/canisters/$CANISTER/target/wasm32-unknown-unknown/release/${CANISTER}_canister.wasm.gz \
      -y


    echo "Attemping to start canister $CANISTER";
    dfx canister start $CANISTER --network $NETWORK;
  fi

elif [[ $DEPLOYMENT_VIA == "proposal" ]]; then

  INSTALL_MODE="upgrade"
  PROPOSAL_TITLE="Upgrade $CANISTER to version $VERSION"

  if [[ $REINSTALL == "reinstall" ]]; then
    INSTALL_MODE="reinstall"
  fi

  # The first install of an empty canister (swapic_dex's -install tag): the sixth argument is
  # "install".
  if [[ $REINSTALL == "install" ]]; then
    INSTALL_MODE="install"
    PROPOSAL_TITLE="Install $CANISTER version $VERSION"
  fi

  echo "Deploying $CANISTER via SNS proposal on $NETWORK to $INSTALL_MODE the canister."

  PROPOSER=$SNS_PROPOSER_NEURON_ID_PRODUCTION

  # if [[ $NETWORK == "ic" ]]; then
    # PROPOSER=$SNS_PROPOSER_NEURON_ID_PRODUCTION
    # UPGRADEVERSION="${CI_COMMIT_TAG#*-v}"
  # else
    # PROPOSER=$SNS_PROPOSER_NEURON_ID_STAGING
    # UPGRADEVERSION=$CI_COMMIT_SHORT_SHA
  # fi

  # # Extract version info and commit sha from CICD pipeline variables
  # . scripts/extract_commit_tag_data_and_commit_sha.sh $CANISTER $NETWORK
  # if [ $? -ne 0 ]; then
  #   echo "Error in extract_commit_tag_data_and_commit_sha.sh"
  #   exit 1
  # fi

  # Prepare prososal summary
  . scripts/prepare_proposal_summary.sh $CANISTER $VERSION backend
  if [ $? -ne 0 ]; then
    echo "Error in prepare_proposal_summary.sh"
    exit 1
  fi

  # Prepare SNS canister ids file needed for quill command
  . scripts/prepare_sns_canister_ids.sh $NETWORK

  echo "Sending proposal from proposer id $PROPOSER with following arguments: $ARGUMENTS"

  # A canister script that encoded its argument itself (ARGUMENTS_BIN, the encoded bytes) has
  # quill send them as they are; otherwise quill encodes the Candid text, without types.
  UPGRADE_ARG_OPTION=(--canister-upgrade-arg "$ARGUMENTS")
  if [[ -n $ARGUMENTS_BIN ]]; then
    UPGRADE_ARG_OPTION=(--canister-upgrade-arg-path "$ARGUMENTS_BIN")
  fi

  WASM_PATH=backend/canisters/$CANISTER/target/wasm32-unknown-unknown/release/${CANISTER}_canister.wasm.gz
  echo "The proposal installs $WASM_PATH with sha256 $(sha256sum "$WASM_PATH" | cut -d' ' -f1)"

  quill sns --canister-ids-file sns_canister_ids.json make-upgrade-canister-proposal $PROPOSER \
    --pem-file $PEM_FILE \
    "${UPGRADE_ARG_OPTION[@]}" \
    --mode $INSTALL_MODE \
    --target-canister-id $(cat canister_ids.json | jq -r .$CANISTER.$NETWORK) \
    --wasm-path "$WASM_PATH" \
    --title "$PROPOSAL_TITLE" \
    --url ${DETAILS_URL} --summary-path proposal.md > proposal_message.json || exit 1

  # quill send prints the whole message, the wasm too, and GitLab cuts a job log at 4 MB, so
  # the log would end before the result. Only the first 500 characters of each line go to it.
  QUILL_STATUS=0
  quill send --yes proposal_message.json > quill_send.log 2>&1 || QUILL_STATUS=$?
  cut -c1-500 quill_send.log
  if [[ $QUILL_STATUS -ne 0 ]] || ! grep -q "Successfully created new proposal with ID" quill_send.log; then
    echo "Error: quill send did not report a new proposal (exit $QUILL_STATUS). Check the SNS proposals before you run this job again." >&2
    exit 1
  fi
else
  echo "Error: invalid deployment mode. Needs to be 'direct' or 'proposal'."
  exit 2
fi
