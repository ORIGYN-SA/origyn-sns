#!/usr/bin/env bash

# swapic_dex goes to ic only, by SNS proposal, and only as an upgrade: a reinstall would wipe
# the DEX's books and its transfer journal, and this script has no Init argument. The first
# install is not done here.
#
# It fails closed: while canister_ids.json has no swapic_dex id on ic, as now, it stops before
# anything else, so no proposal can be made.
#
# The upgrade argument names the version and the commit only. An upgrade that resolves Stuck
# transfers (resolve_transfers) is proposed by hand, after voters checked the ledger.

NETWORK=$1
DEPLOYMENT_VIA="proposal"

if [[ $NETWORK != "ic" ]]; then
  echo "Error: swapic_dex is deployed to ic only, by SNS proposal. Found '$NETWORK'." >&2
  exit 2
fi

if [[ -z $(jq -r '.swapic_dex.ic // empty' canister_ids.json) ]]; then
  echo "Error: canister_ids.json has no swapic_dex id on ic, so there is no DEX to upgrade and no proposal is made." >&2
  exit 1
fi

. ./scripts/extract_commit_tag_data_and_commit_sha.sh swapic_dex "$NETWORK"

if [[ -n $REINSTALL ]]; then
  echo "Error: swapic_dex is never reinstalled: a reinstall would wipe the DEX's books." >&2
  exit 1
fi

ARGUMENTS="(variant { Upgrade = record {
  version = $BUILD_VERSION;
  commit_hash = \"$COMMIT_SHA\";
} })"

. ./scripts/deploy-backend-canister.sh swapic_dex "$NETWORK" "$ARGUMENTS" $DEPLOYMENT_VIA "$VERSION" "$REINSTALL"
