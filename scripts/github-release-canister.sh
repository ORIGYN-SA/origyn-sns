#!/usr/bin/env bash
set -euo pipefail

show_help() {
  cat << EOF
Publishes the GitHub release of a release tag of one canister: the production build's
<canister>_canister.wasm.gz, and the canister's can.did when it has one, on the tagged commit.
The shared job "<canister> github release" (scripts/ci-cd/.canister_deploys.yml) runs it in the
tag pipeline of a tag <canister>-vX.Y.Z or <canister>-vX.Y.Z-reinstall, from the repository's
root folder. swapic_dex has a release script of its own, scripts/github-release-swapic_dex.sh;
both take the GitHub steps of scripts/github-release-functions.sh.

Usage:
  scripts/github-release-canister.sh <canister>

<canister> is the canister's folder in backend/canisters. The script reads CI_COMMIT_TAG and
CI_COMMIT_SHA, and GITHUB_TOKEN and GITHUB_REPO (<owner>/<repo>), the protected CI/CD variables
of the environment github_release.

It fails closed:
- before its first call to GitHub it checks the variables, the tag, the commit and the wasm,
  and stops at the first check that fails;
- it stops when GitHub has a release or a draft of the tag already;
- the tag must be on GitHub already, on the same commit. GitLab's mirror copies the tags to
  ORIGYN-SA/origyn-sns (checked 2026-12-12), the repository GITHUB_REPO must name. The script
  makes no tag of its own; it looks again right before the publication and right after it;
- the release is made as a draft and published only once its files are uploaded and checked;
  when the script fails before that, it deletes the draft. It never deletes a public release:
  when the tag is not on the commit after the publication, it asks for a check by hand.
EOF
}

if [[ $# -ne 1 || $1 == -h || $1 == --help ]]; then
  show_help
  [[ $# -eq 1 ]] && exit 0
  exit 2
fi
CANISTER=$1

# The GitHub steps, shared with the release script of swapic_dex.
# shellcheck source=scripts/github-release-functions.sh
. "$(dirname "${BASH_SOURCE[0]}")/github-release-functions.sh"

# The name goes into the paths and the tag pattern below, so it must be a plain folder name.
[[ $CANISTER =~ ^[a-z][a-z0-9_]*$ ]] || fail "'$CANISTER' is not the folder name of a canister"
RELEASE_PATH="backend/canisters/$CANISTER/target/wasm32-unknown-unknown/release"
WASM_GZ="$RELEASE_PATH/${CANISTER}_canister.wasm.gz"
CAN_DID="backend/canisters/$CANISTER/api/can.did"

# The checks that need no call to GitHub. Nothing is sent before all of them passed.
check_github_variables
[[ ${CI_COMMIT_TAG:-} =~ ^${CANISTER}-v[0-9]+\.[0-9]+\.[0-9]+(-reinstall)?$ ]] \
  || fail "'${CI_COMMIT_TAG:-}' is not a release tag ${CANISTER}-vX.Y.Z or ${CANISTER}-vX.Y.Z-reinstall"
check_commit_sha
[[ -s $WASM_GZ ]] || fail "$WASM_GZ is missing or empty: it comes from the job $CANISTER production build"
FILES=("$WASM_GZ" "${CANISTER}_canister.wasm.gz")
if [[ -s $CAN_DID ]]; then
  FILES+=("$CAN_DID" can.did)
else
  echo "$CAN_DID is missing or empty: the release has no can.did."
fi

start_github
publish_release "Release $CI_COMMIT_TAG" "Release automatic from GitLab CI" "${FILES[@]}"
