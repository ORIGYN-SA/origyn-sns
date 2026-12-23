# shellcheck shell=bash
# The GitHub steps of the release scripts github-release-swapic_dex.sh and
# github-release-canister.sh, which source this file. A script runs with set -euo pipefail and
# checks its own inputs first, with check_github_variables and check_commit_sha among them; then
# it calls start_github, and publish_release with the release's name, notes and files.

API="https://api.github.com"
# The release list comes 100 releases a page. Past this many pages the script stops instead of
# publishing with releases it did not check.
MAX_RELEASE_PAGES=50

fail() {
  echo "Error: $*" >&2
  exit 1
}

# Fails unless GITHUB_TOKEN is set and GITHUB_REPO is <owner>/<repo>.
check_github_variables() {
  [[ -n ${GITHUB_TOKEN:-} ]] \
    || fail "GITHUB_TOKEN is not set: it is a protected CI/CD variable of the environment github_release"
  # Neither part may start with a dot, so "." and ".." never reach a URL.
  [[ ${GITHUB_REPO:-} =~ ^[A-Za-z0-9_-][A-Za-z0-9_.-]*/[A-Za-z0-9_-][A-Za-z0-9_.-]*$ ]] \
    || fail "GITHUB_REPO is not <owner>/<repo>: '${GITHUB_REPO:-}'"
}

# Fails unless CI_COMMIT_SHA is a full commit sha.
check_commit_sha() {
  [[ ${CI_COMMIT_SHA:-} =~ ^[0-9a-f]{40}$ ]] \
    || fail "CI_COMMIT_SHA is not a full commit sha: '${CI_COMMIT_SHA:-}'"
}

# One call to the GitHub API. The token reaches curl in a header file, never on its command
# line. Writes the body of the answer to $WORK/answer and prints its HTTP status (000 when
# there is no answer). A call that stalls ends after 5 minutes, the largest upload (the wasm,
# under 2 MB) included, so the script stops long before the job's timeout and still deletes
# its draft.
github() {
  : > "$WORK/answer"
  curl -sS --connect-timeout 20 --max-time 300 -o "$WORK/answer" -w '%{http_code}' -H "@$WORK/auth" \
    -H "Accept: application/vnd.github+json" -H "X-GitHub-Api-Version: 2022-11-28" "$@" || true
}

# Fails unless the last answer, to $2, has the status $1.
expect() {
  [[ $STATUS == "$1" ]] \
    || fail "GitHub answered '$STATUS' to $2, not $1: $(head -c 2000 "$WORK/answer" 2> /dev/null)"
}

# When the script stops after it made the draft and before it published it: deletes the draft.
# A release that is public is never deleted: when the script stops after the publication, before
# it saw the tag on this commit, it asks for a check by hand.
cleanup() {
  if [[ -n $DRAFT_ID ]]; then
    if [[ $(github "$API/repos/$GITHUB_REPO/releases/$DRAFT_ID") == 200 ]] \
      && jq -e '.draft == true' "$WORK/answer" > /dev/null \
      && [[ $(github -X DELETE "$API/repos/$GITHUB_REPO/releases/$DRAFT_ID") == 204 ]]; then
      echo "Deleted the draft release $DRAFT_ID: nothing was published." >&2
    else
      echo "Check the release $DRAFT_ID of $GITHUB_REPO on GitHub by hand." >&2
    fi
  elif [[ -n $PUBLISHED ]]; then
    echo "The release $CI_COMMIT_TAG of $GITHUB_REPO is public, but its tag was not seen on the" \
      "commit $CI_COMMIT_SHA: check it by hand." >&2
  fi
  rm -rf "$WORK"
}

# Makes the work folder and the token's header file, readable by this user only, and sets the
# trap that deletes the draft.
start_github() {
  WORK=$(mktemp -d)
  DRAFT_ID=""
  PUBLISHED=""
  trap cleanup EXIT
  (umask 077 && printf 'Authorization: Bearer %s\n' "$GITHUB_TOKEN" > "$WORK/auth")
}

# Sets TAG_AT to the commit that the tag CI_COMMIT_TAG is on in GitHub, or to nothing when GitHub
# has no such tag. An annotated tag is followed to its commit.
find_tag() {
  local object type sha
  STATUS=$(github "$API/repos/$GITHUB_REPO/git/matching-refs/tags/$CI_COMMIT_TAG")
  expect 200 "the tag lookup"
  # An answer that is empty or not a list is a failed lookup, never a missing tag.
  jq -e 'type == "array"' "$WORK/answer" > /dev/null 2>&1 \
    || fail "the answer to the tag lookup is not a list: '$(head -c 2000 "$WORK/answer")'"
  object=$(jq -c --arg ref "refs/tags/$CI_COMMIT_TAG" \
    'map(select(.ref == $ref)) | .[0].object // empty' "$WORK/answer")
  TAG_AT=""
  [[ -n $object ]] || return 0
  type=$(jq -r '.type' <<< "$object")
  sha=$(jq -r '.sha' <<< "$object")
  if [[ $type == tag && $sha =~ ^[0-9a-f]{40}$ ]]; then
    STATUS=$(github "$API/repos/$GITHUB_REPO/git/tags/$sha")
    expect 200 "the annotated tag lookup"
    jq -e 'type == "object"' "$WORK/answer" > /dev/null 2>&1 \
      || fail "the answer to the annotated tag lookup is not an object: '$(head -c 2000 "$WORK/answer")'"
    type=$(jq -r '.object.type' "$WORK/answer")
    sha=$(jq -r '.object.sha' "$WORK/answer")
  fi
  [[ $type == commit && $sha =~ ^[0-9a-f]{40}$ ]] \
    || fail "the tag $CI_COMMIT_TAG on GitHub is on the $type $sha, not on a commit"
  TAG_AT=$sha
}

# Uploads the file $1 as the asset $2, and checks that GitHub kept it as it was sent.
upload() {
  local size sha256
  size=$(wc -c < "$1" | tr -d ' ')
  sha256=$(sha256sum "$1" | cut -d ' ' -f 1)
  STATUS=$(github -X POST -H "Content-Type: application/octet-stream" --data-binary "@$1" \
    "$UPLOAD_URL?name=$2")
  expect 201 "the upload of $2"
  jq -e --arg name "$2" --argjson size "$size" --arg digest "sha256:$sha256" \
    '.name == $name and .size == $size and .state == "uploaded" and (.digest == null or .digest == $digest)' \
    "$WORK/answer" > /dev/null \
    || fail "GitHub did not keep $2 as it was sent: $(head -c 2000 "$WORK/answer")"
}

# Publishes the release of CI_COMMIT_TAG on CI_COMMIT_SHA, named $1, with the notes $2 and the
# files that follow, in pairs: the file, then its asset name. The release is made as a draft and
# published only once it has all its files.
publish_release() {
  local name=$1 notes=$2 page count id url
  shift 2
  [[ $(($# % 2)) -eq 0 ]] || fail "publish_release takes its files in pairs: the file, then its name"

  # GitLab's mirror copies the repository to ORIGYN-SA/origyn-sns on GitHub, tags included:
  # every GitLab tag is there, on the same commit (checked 2026-12-12). GITHUB_REPO must name
  # that repository. The mirror makes the tag on GitHub, never the release: nothing is written
  # until GitHub has the tag, on this commit. So the release takes the mirror's tag and makes no
  # lightweight tag of its own that would clash with the mirror's annotated one.
  # target_commitish names the same commit; GitHub ignores it for a tag it has.
  find_tag
  [[ -n $TAG_AT ]] || fail "GitHub has no tag $CI_COMMIT_TAG yet: the mirror has not copied it." \
    "Nothing was written. Wait for the mirror, then run the job again."
  [[ $TAG_AT == "$CI_COMMIT_SHA" ]] \
    || fail "the tag $CI_COMMIT_TAG on GitHub is on the commit $TAG_AT, not on $CI_COMMIT_SHA"

  STATUS=$(github "$API/repos/$GITHUB_REPO/releases/tags/$CI_COMMIT_TAG")
  [[ $STATUS != 200 ]] || fail "GitHub has a release of $CI_COMMIT_TAG already"
  expect 404 "the release lookup"
  # The lookup by tag finds published releases only. The list has the drafts too: a draft of
  # this tag, left by an earlier run, also stops the script.
  for ((page = 1; ; page++)); do
    [[ $page -le $MAX_RELEASE_PAGES ]] \
      || fail "GitHub lists more than $MAX_RELEASE_PAGES pages of releases: they were not all checked"
    STATUS=$(github "$API/repos/$GITHUB_REPO/releases?per_page=100&page=$page")
    expect 200 "the release list"
    count=$(jq -r 'if type == "array" then length else "none" end' "$WORK/answer")
    [[ $count =~ ^[0-9]+$ ]] || fail "the release list is not a list: $(head -c 2000 "$WORK/answer")"
    jq -e --arg tag "$CI_COMMIT_TAG" 'map(select(.tag_name == $tag)) | length == 0' "$WORK/answer" \
      > /dev/null || fail "GitHub has a release or a draft of $CI_COMMIT_TAG already"
    [[ $count -eq 100 ]] || break
  done

  # A draft on the tagged commit: nothing is public until the release has its files.
  jq -n --arg tag "$CI_COMMIT_TAG" --arg sha "$CI_COMMIT_SHA" --arg name "$name" --arg body "$notes" \
    '{tag_name: $tag, target_commitish: $sha, name: $name, body: $body, draft: true, prerelease: false}' \
    > "$WORK/release.json"
  STATUS=$(github -X POST -H "Content-Type: application/json" --data-binary "@$WORK/release.json" \
    "$API/repos/$GITHUB_REPO/releases")
  expect 201 "the draft release"
  id=$(jq -r '.id // empty' "$WORK/answer")
  [[ $id =~ ^[0-9]+$ ]] || fail "the answer to the draft release has no id: $(head -c 2000 "$WORK/answer")"
  DRAFT_ID=$id
  jq -e '.draft == true' "$WORK/answer" > /dev/null || fail "GitHub did not make the release $id a draft"
  UPLOAD_URL=$(jq -r '.upload_url // empty' "$WORK/answer")
  UPLOAD_URL=${UPLOAD_URL%%\{*}
  [[ $UPLOAD_URL == https://uploads.github.com/repos/*/releases/"$id"/assets ]] \
    || fail "the answer to the draft release has an unexpected upload_url: '$UPLOAD_URL'"

  while [[ $# -gt 0 ]]; do
    upload "$1" "$2"
    shift 2
  done

  # The tag may have moved or gone since the first lookup. On another commit, GitHub would
  # publish the release on that commit; with no tag, it would make a lightweight one. In both
  # cases the trap deletes the draft instead.
  find_tag
  [[ $TAG_AT == "$CI_COMMIT_SHA" ]] \
    || fail "right before the publication, GitHub has the tag $CI_COMMIT_TAG on ${TAG_AT:-no commit}," \
      "not on $CI_COMMIT_SHA"

  # Published last. Only a tag deleted since the lookup above would let GitHub make one now, on
  # target_commitish, so on this commit.
  STATUS=$(github -X PATCH -H "Content-Type: application/json" --data-binary '{"draft":false}' \
    "$API/repos/$GITHUB_REPO/releases/$id")
  expect 200 "the publication of the release"
  jq -e --arg tag "$CI_COMMIT_TAG" '.draft == false and .tag_name == $tag' "$WORK/answer" > /dev/null \
    || fail "the answer to the publication does not show the release $CI_COMMIT_TAG as public"
  DRAFT_ID=""
  PUBLISHED=1
  url=$(jq -r '.html_url' "$WORK/answer")

  # The release is public now, and the trap never deletes it. A tag made on another commit
  # between the last lookup and the publication would still show here.
  find_tag
  [[ $TAG_AT == "$CI_COMMIT_SHA" ]] \
    || fail "the release $CI_COMMIT_TAG is public, but GitHub has its tag on ${TAG_AT:-no commit}, not on $CI_COMMIT_SHA"
  PUBLISHED=""
  echo "Published the release $CI_COMMIT_TAG of $GITHUB_REPO on the commit $CI_COMMIT_SHA: $url"
}
