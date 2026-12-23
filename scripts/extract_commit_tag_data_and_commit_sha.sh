#!/usr/bin/env bash

CANISTER_NAME=$1
NETWORK=$2
INSTALL=""

if [[ -n $CI_COMMIT_TAG && $NETWORK == "ic" ]]; then

	# swapic_dex takes no -reinstall tag, which would wipe the DEX's books and its transfer
	# journal, and is the only canister with an -install tag: the first install of its empty
	# canister by SNS proposal.
	if [[ $CANISTER_NAME == "swapic_dex" && $CI_COMMIT_TAG == *-reinstall ]]; then
			echo "Error: swapic_dex is never reinstalled, and $CI_COMMIT_TAG asks for a reinstall." >&2
			exit 1
	fi
	if [[ $CANISTER_NAME == "swapic_dex" ]]; then
			TAG_FORMAT='^swapic_dex-v[0-9]+\.[0-9]+\.[0-9]+(-install)?$'
	else
			TAG_FORMAT='^[a-zA-Z0-9_]+-v[0-9]+\.[0-9]+\.[0-9]+(-reinstall)?$'
	fi
	if [[ ! $CI_COMMIT_TAG =~ $TAG_FORMAT ]]; then
			echo "Error: commit tag $CI_COMMIT_TAG doesn't match expected format of $CANISTER_NAME-v1.2.3(-reinstall), or swapic_dex-v1.2.3(-install)" >&2
			exit 1
	fi

	NAME=$(echo "$CI_COMMIT_TAG" | awk -F'-' '{print $1}')
	VERSION_STRING=$(echo "$CI_COMMIT_TAG" | awk -F'-' '{print $2}')
	SUFFIX=$(echo "$CI_COMMIT_TAG" | awk -F'-' '{print $3}')
	if [[ $SUFFIX == "install" ]]; then
			INSTALL="install"
	else
			REINSTALL=$SUFFIX
	fi

	VERSION="${VERSION_STRING#*v}" # converts v1.2.3 into 1.2.3

	VERSION_MAJOR=$(echo "$VERSION" | awk -F'.' '{print $1}')
	VERSION_MINOR=$(echo "$VERSION" | awk -F'.' '{print $2}')
	VERSION_PATCH=$(echo "$VERSION" | awk -F'.' '{print $3}')

	BUILD_VERSION="record { major = $VERSION_MAJOR:nat32; minor = $VERSION_MINOR:nat32; patch = $VERSION_PATCH:nat32 }"

	# Check if NAME matches CANISTER_NAME
	# The script requires CANISTER_NAME to be defined for staging deployment and
	# because CI_COMMIT_TAG are only set on master, we add this safety check that they match
	if [[ "$NAME" != "$CANISTER_NAME" ]]; then
			echo "Error: NAME extracted from CI_COMMIT_TAG ('$NAME') does not match CANISTER_NAME ('$CANISTER_NAME')." >&2
			exit 1
	fi
else
	VERSION="_STAGINGTEST_"
	BUILD_VERSION="record { major = 0:nat32; minor = 0:nat32; patch = 0:nat32 }"

	# Opt-in reinstall for non-production networks only (staging/local).
	# Set the CI/CD variable REINSTALL_STAGING to this canister's name (e.g.
	# "sns_rewards") or to "all" to wipe state and reinstall instead of upgrade.
	# Production (ic) takes the tagged branch above and never reaches here; the
	# network guard is belt-and-suspenders so this can never apply to ic.
	if [[ $NETWORK =~ ^(local|staging)$ && -n $REINSTALL_STAGING ]] &&
		[[ $REINSTALL_STAGING == "$CANISTER_NAME" || $REINSTALL_STAGING == "all" ]]; then
		REINSTALL="reinstall"
		echo "REINSTALL_STAGING matched $CANISTER_NAME: deploying with --mode reinstall on $NETWORK (state will be wiped)."
	fi
fi

if [[ -n $CI_COMMIT_SHORT_SHA ]]; then
	COMMIT_SHA=$CI_COMMIT_SHORT_SHA
else
	COMMIT_SHA="$(git rev-parse --short HEAD)_local"
fi

echo "CANISTER: $CANISTER_NAME, VERSION: $VERSION, COMMIT_SHA: $COMMIT_SHA, BUILD_VERSION: $BUILD_VERSION, $REINSTALL"

export VERSION
export COMMIT_SHA
export BUILD_VERSION
export REINSTALL
export INSTALL
