#!/usr/bin/env bash
set -euo pipefail

show_help() {
  cat << EOF
Publishes the GitHub release of a swapic_dex release tag: the production build's
swapic_dex_canister.wasm.gz, its sha256 and can.did, on the tagged commit, with the sha256 in
the release notes. The job "swapic_dex github release" (scripts/ci-cd/.swapic_dex.yml) runs it
in the tag pipeline, from the repository's root folder.

Usage:
  scripts/github-release-swapic_dex.sh

It reads CI_COMMIT_TAG (swapic_dex-vX.Y.Z, or swapic_dex-vX.Y.Z-install for the first
install) and CI_COMMIT_SHA, and GITHUB_TOKEN and GITHUB_REPO (<owner>/<repo>), the protected
CI/CD variables of the environment github_release.

It fails closed:
- before its first call to GitHub it checks the variables, the tag, the commit, the files of
  the production build, and the sha256 of the wasm and of the committed can.did, and stops at
  the first check that fails;
- it stops when GitHub has a release or a draft of the tag already;
- the tag must be on GitHub already, on the same commit. GitLab's mirror copies the tags to
  ORIGYN-SA/origyn-sns (checked 2026-12-12), the repository GITHUB_REPO must name. The script
  makes no tag of its own; it looks again right before the publication and right after it;
- the release is made as a draft and published only once its three files are uploaded; when
  the script fails before that, it deletes the draft. It never deletes a public release: when
  the tag is not on the commit after the publication, it asks for a check by hand.
EOF
}

if [[ $# -gt 0 ]]; then
  show_help
  [[ $1 == -h || $1 == --help ]] && exit 0
  exit 2
fi

RELEASE_PATH="backend/canisters/swapic_dex/target/wasm32-unknown-unknown/release"
WASM_GZ="$RELEASE_PATH/swapic_dex_canister.wasm.gz"
SHA256_FILE="$WASM_GZ.sha256"
CAN_DID="backend/canisters/swapic_dex/api/can.did"
# The sha256 of the committed can.did, which the production build writes right after it checked
# that the wasm's interface is the committed one.
CAN_DID_SHA256_FILE="$RELEASE_PATH/can.did.sha256"

# The GitHub steps, shared with the release script of the other canisters.
# shellcheck source=scripts/github-release-functions.sh
. "$(dirname "${BASH_SOURCE[0]}")/github-release-functions.sh"

# Fails unless the sha256 file $1 of the production build has one line, for the file $2, and $2
# matches it. Sets CHECKED_SHA256 to the sha256 of $2.
check_sha256() {
  local expected named actual
  [[ $(wc -l < "$1") -eq 1 ]] || fail "$1 does not have exactly one line"
  read -r expected named < "$1"
  [[ $expected =~ ^[0-9a-f]{64}$ && $named == "$2" ]] || fail "$1 is not the sha256 line of $2"
  actual=$(sha256sum "$2" | cut -d ' ' -f 1)
  [[ $actual == "$expected" ]] || fail "the sha256 of $2 is $actual, not $expected as $1 says"
  CHECKED_SHA256=$actual
}

# The checks that need no call to GitHub. Nothing is sent before all of them passed.
check_github_variables
[[ ${CI_COMMIT_TAG:-} =~ ^swapic_dex-v([0-9]+\.[0-9]+\.[0-9]+)(-install)?$ ]] \
  || fail "'${CI_COMMIT_TAG:-}' is not a release tag swapic_dex-vX.Y.Z or swapic_dex-vX.Y.Z-install"
VERSION=${BASH_REMATCH[1]}
check_commit_sha
for file in "$WASM_GZ" "$SHA256_FILE" "$CAN_DID" "$CAN_DID_SHA256_FILE"; do
  [[ -s $file ]] || fail "$file is missing or empty: it comes from the job swapic_dex production build"
done
check_sha256 "$SHA256_FILE" "$WASM_GZ"
SHA256=$CHECKED_SHA256
# The can.did to publish is the one of the tagged commit.
check_sha256 "$CAN_DID_SHA256_FILE" "$CAN_DID"

NOTES=$(printf '%s\n' \
  "swapic_dex $VERSION, built from the commit $CI_COMMIT_SHA by the production build of its tag pipeline." \
  "" \
  "sha256 of swapic_dex_canister.wasm.gz: \`$SHA256\`" \
  "" \
  "To check a download: \`sha256sum -c swapic_dex_canister.wasm.gz.sha256\`")

start_github
# The release's sha256 file names the wasm as it is published, so sha256sum -c checks a
# download.
printf '%s  swapic_dex_canister.wasm.gz\n' "$SHA256" > "$WORK/swapic_dex_canister.wasm.gz.sha256"
publish_release "swapic_dex $VERSION" "$NOTES" \
  "$WASM_GZ" swapic_dex_canister.wasm.gz \
  "$WORK/swapic_dex_canister.wasm.gz.sha256" swapic_dex_canister.wasm.gz.sha256 \
  "$CAN_DID" can.did
