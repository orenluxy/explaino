#!/usr/bin/env bash
# Creates the GitHub Release that holds the installer, idempotently (docs/UPDATE-KEYS.md section 7).
#   publish-release.sh <tag> <channel> <dir with installer, .minisig, SHA256SUMS> <installer file name>
# Release absent: create it (prerelease for beta). Release present: it is a re-run after a failure later in the pipeline. Continue ONLY if
# the installer and signature on the release are byte-identical to the ones in <dir>; anything else fails (a published installer is never replaced).
# Env: REPO (owner/name), GITHUB_SHA (target of a new tag), GH_BIN (default gh; tests use a fake).
set -euo pipefail
tag="${1:?tag}"; channel="${2:?channel}"; dir="${3:?dir}"; name="${4:?installer name}"
gh_bin="${GH_BIN:-gh}"; repo="${REPO:?REPO}"
[ -f "$dir/$name" ] && [ -f "$dir/$name.minisig" ] && [ -f "$dir/SHA256SUMS" ] || { echo "::error::$dir must hold $name, $name.minisig and SHA256SUMS"; exit 1; }
if "$gh_bin" release view "$tag" --repo "$repo" > /dev/null 2>&1; then
  w="$(mktemp -d)"; trap 'rm -rf "${w:?}"' EXIT
  for f in "$name" "$name.minisig"; do
    "$gh_bin" release download "$tag" --repo "$repo" --pattern "$f" --dir "$w" || { echo "::error::release $tag exists but has no asset $f; not touching it"; exit 1; }
    [ -f "$w/$f" ] || { echo "::error::release $tag exists but asset $f did not download"; exit 1; }
    a="$(sha256sum "$w/$f" | cut -d' ' -f1)"; b="$(sha256sum "$dir/$f" | cut -d' ' -f1)"
    [ "$a" = "$b" ] || { echo "::error::release $tag already holds a DIFFERENT $f (sha256 $a, this run built $b); refusing to continue"; exit 1; }
  done
  echo "release $tag already exists with the same installer and signature; skipping creation and continuing to the manifest"
  exit 0
fi
flags=(--title "$tag ($channel)" --notes "Channel $channel. The signed update manifest is on the update page; this release holds the installer and its signature." --target "${GITHUB_SHA:?GITHUB_SHA}")
[ "$channel" = beta ] && flags+=(--prerelease)
"$gh_bin" release create "$tag" "${flags[@]}" --repo "$repo" "$dir/$name" "$dir/$name.minisig" "$dir/SHA256SUMS"
echo "created release $tag"
