#!/usr/bin/env bash
# The update manifests are served by GitHub Pages from the branch `gh-pages` (Pages source: that branch, root folder).
# Layout of the branch: <channel>/latest.json, <channel>/latest.json.minisig, .nojekyll. Nothing else.
#   pages.sh read  <channel> <outdir>   copy the manifest and its signature from the branch; exit 3 if the channel has none yet
#   pages.sh write <channel> <dir>      put <dir>/latest.json and <dir>/latest.json.minisig on the branch (one commit, no force push)
# Env: GH_TOKEN (optional; sent as an HTTP header, never in the URL), GITHUB_REPOSITORY (owner/name), PAGES_REMOTE (override, tests),
#      PAGES_BRANCH (default gh-pages), PAGES_COMMIT_MSG.
# A push that is not a fast-forward fails: somebody published in between. Callers also share one concurrency group.
set -euo pipefail
mode="${1:-}"; channel="${2:-}"; dir="${3:-}"
case "$channel" in stable|beta) ;; *) echo "usage: pages.sh read|write stable|beta <dir>" >&2; exit 2 ;; esac
[ -n "$dir" ] || { echo "usage: pages.sh read|write stable|beta <dir>" >&2; exit 2; }
branch="${PAGES_BRANCH:-gh-pages}"
remote="${PAGES_REMOTE:-https://github.com/${GITHUB_REPOSITORY:?GITHUB_REPOSITORY or PAGES_REMOTE needed}.git}"
git_auth=(-c credential.helper=)
if [ -n "${GH_TOKEN:-}" ]; then
  b64="$(printf 'x-access-token:%s' "$GH_TOKEN" | base64 -w0)"
  echo "::add-mask::$b64"
  git_auth+=(-c "http.extraheader=AUTHORIZATION: basic $b64")
fi
g() { git "${git_auth[@]}" "$@"; }
# Only regular files count: a symlink on the branch (or in an input dir) must never be followed into some other file.
regular() { [ -f "$1" ] && [ ! -L "$1" ]; }
w="$(mktemp -d)"; trap 'rm -rf "$w"' EXIT

have_branch=1
if ! g clone --quiet --depth 1 --branch "$branch" "$remote" "$w/repo" 2> "$w/err"; then
  if g ls-remote --exit-code --heads "$remote" "$branch" > /dev/null 2>&1; then cat "$w/err" >&2; echo "cannot clone branch $branch" >&2; exit 1; fi
  have_branch=0
fi

case "$mode" in
  read)
    if [ "$have_branch" = 1 ] && [ -L "$w/repo/$channel" ]; then echo "::error::$channel on $branch is a symlink; refusing" >&2; exit 1; fi
    for f in latest.json latest.json.minisig; do
      if [ -L "$w/repo/$channel/$f" ]; then echo "::error::$channel/$f on $branch is a symlink; refusing" >&2; exit 1; fi
    done
    [ "$have_branch" = 1 ] && regular "$w/repo/$channel/latest.json" && regular "$w/repo/$channel/latest.json.minisig" || { echo "no manifest on $branch for channel $channel"; exit 3; }
    mkdir -p "$dir"
    cp "$w/repo/$channel/latest.json" "$w/repo/$channel/latest.json.minisig" "$dir/"
    ;;
  write)
    regular "$dir/latest.json" && regular "$dir/latest.json.minisig" && [ -s "$dir/latest.json" ] && [ -s "$dir/latest.json.minisig" ] || { echo "::error::$dir must hold latest.json and latest.json.minisig as regular files (no symlinks)" >&2; exit 1; }
    [ "$(stat -c %s "$dir/latest.json")" -le 16384 ] || { echo "::error::latest.json is over 16 KiB" >&2; exit 1; }
    if [ "$have_branch" = 0 ]; then
      mkdir -p "$w/repo"; git -C "$w/repo" init --quiet -b "$branch"; git -C "$w/repo" remote add origin "$remote"
    fi
    r="$w/repo"
    [ ! -L "$r/$channel" ] || { echo "::error::$channel on $branch is a symlink; refusing" >&2; exit 1; }
    mkdir -p "$r/$channel"
    cp "$dir/latest.json" "$dir/latest.json.minisig" "$r/$channel/"
    : > "$r/.nojekyll"
    git -C "$r" add -A
    if git -C "$r" diff --cached --quiet; then echo "branch $branch already has these files for $channel; nothing to push"; exit 0; fi
    git -C "$r" -c user.name="manifest-publisher" -c user.email="manifest-publisher@users.noreply.github.com" commit --quiet -m "${PAGES_COMMIT_MSG:-Update $channel manifest}"
    g -C "$r" push --quiet origin "HEAD:refs/heads/$branch"
    echo "published $channel manifest to $branch ($(git -C "$r" rev-parse --short HEAD))"
    ;;
  *) echo "usage: pages.sh read|write stable|beta <dir>" >&2; exit 2 ;;
esac
