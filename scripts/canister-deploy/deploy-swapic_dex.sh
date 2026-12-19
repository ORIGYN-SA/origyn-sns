#!/usr/bin/env bash

# Deploys swapic_dex from the pipeline (scripts/ci-cd/.swapic_dex.yml), never by hand:
# - staging, directly with the staging pipeline key: an upgrade, or with REINSTALL_STAGING set
#   to swapic_dex (or all) a reinstall with the Init argument, which wipes the staging DEX's
#   books. On staging the pipeline key stands in for the SNS: it is the governance caller and
#   the one guardian (test_mode = true), so the pipeline can run the SNS actions there.
# - ic, by SNS proposal only, never a reinstall (it would wipe the DEX's books and its transfer
#   journal): a tag swapic_dex-vX.Y.Z proposes an upgrade with the Upgrade argument, once the
#   ORIGYN SNS controls the DEX. The first install is not here: the job "swapic_dex production
#   launch" of the tag swapic_dex-vX.Y.Z-install makes it (swapic_dex-sns-setup.sh).
#
# It fails closed: while canister_ids.json has no swapic_dex id on the network, it stops before
# anything else.
#
# The upgrade argument names the version and the commit only: it resolves no Stuck transfer.

NETWORK=$1

if [[ ! $NETWORK =~ ^(staging|ic)$ ]]; then
  echo "Error: swapic_dex is deployed to staging or ic only. Found '$NETWORK'." >&2
  exit 2
fi

DEX_ID=$(jq -r ".swapic_dex.$NETWORK // empty" canister_ids.json)
if [[ -z $DEX_ID ]]; then
  echo "Error: canister_ids.json has no swapic_dex id on $NETWORK, so nothing is deployed." >&2
  exit 1
fi

. ./scripts/extract_commit_tag_data_and_commit_sha.sh swapic_dex "$NETWORK"

. ./scripts/canister-deploy/swapic_dex-init-arg.sh

UPGRADE_ARGUMENTS="(variant { Upgrade = record {
  version = $BUILD_VERSION;
  commit_hash = \"$COMMIT_SHA\";
} })"

if [[ $NETWORK == "staging" ]]; then
  if [[ $REINSTALL == "reinstall" ]]; then
    PIPELINE_PRINCIPAL=$(dfx identity get-principal) || exit 1
    ARGUMENTS=$(swapic_dex_init_argument true "$PIPELINE_PRINCIPAL" "vec { principal \"$PIPELINE_PRINCIPAL\" }")
  else
    ARGUMENTS=$UPGRADE_ARGUMENTS
  fi
  . ./scripts/deploy-backend-canister.sh swapic_dex "$NETWORK" "$ARGUMENTS" direct "$VERSION" "$REINSTALL"
  return 0 2> /dev/null || exit 0
fi

# ic
if [[ -n $REINSTALL ]]; then
  echo "Error: swapic_dex is never reinstalled: a reinstall would wipe the DEX's books." >&2
  exit 1
fi
if [[ $INSTALL == "install" ]]; then
  echo "Error: the tag $CI_COMMIT_TAG installs through the job 'swapic_dex production launch', not this one." >&2
  exit 1
fi

. ./scripts/canister-deploy/swapic_dex-chain.sh

read_dex_info

# An upgrade proposal still open for the DEX: a second one would install twice.
read_open_proposals
OPEN=$(open_proposals_where "(.UpgradeSnsControlledCanister?.canister_id[0] // \"\") == \"$DEX_ID\"")
if [[ -n $OPEN ]]; then
  echo "Error: the proposal $OPEN upgrading $DEX_ID is still open: nothing is proposed. Run this job again once it is decided." >&2
  exit 1
fi

if [[ $DEX_MODULE_HASH == "None" ]]; then
  echo "Error: the swapic_dex canister $DEX_ID is empty: its first release is the tag swapic_dex-vX.Y.Z-install." >&2
  exit 1
fi
if ! dex_registered; then
  echo "Error: $DEX_ID is not a dapp canister of the ORIGYN SNS yet, so no upgrade can be proposed." >&2
  exit 1
fi
. ./scripts/deploy-backend-canister.sh swapic_dex "$NETWORK" "$UPGRADE_ARGUMENTS" proposal "$VERSION" ""
