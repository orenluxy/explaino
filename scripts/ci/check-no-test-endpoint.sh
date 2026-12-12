#!/usr/bin/env bash
# The updater's test-only endpoint override (cargo feature `test-endpoint`, PLAN section 18 item 7) must never be
# part of a shipped build. Fails (exit 1) when:
#   1. any Cargo.toml enables it: every mention of `test-endpoint` except the feature's own definition
#      `test-endpoint = []` or `= ["client"]` (this catches `default = [..]` and dependency `features = [..]`);
#   2. `cargo tree` for the workspace shows the feature switched on in the default resolution;
#   3. a given binary contains the override's marker string UPDATER_TEST_ENDPOINT.
# Step 2 fails closed: a missing cargo or any cargo failure is a FAIL, never "clean".
# Usage: scripts/ci/check-no-test-endpoint.sh [--root DIR] [--no-cargo | --with-cargo] [--binary FILE]...
# Exit 0 = clean, 1 = violation, 2 = bad usage.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
use_cargo=1
force_cargo=0
bins=()
while [ $# -gt 0 ]; do
  case "$1" in
    --root) root="$(cd "${2:?--root needs a directory}" && pwd)"; use_cargo=0; shift 2 ;;
    --no-cargo) use_cargo=0; shift ;;
    --with-cargo) force_cargo=1; shift ;;
    --binary) bins+=("${2:?--binary needs a file}"); shift 2 ;;
    *) echo "usage: $0 [--root DIR] [--no-cargo | --with-cargo] [--binary FILE]..." >&2; exit 2 ;;
  esac
done
bad=0
def_re='^[[:space:]]*test-endpoint[[:space:]]*=[[:space:]]*\[[[:space:]]*("client")?[[:space:]]*\][[:space:]]*$'

# 1. manifests
while IFS= read -r f; do
  while IFS= read -r hit; do
    line="${hit#*:}"
    code="${line%%#*}"
    case "$code" in *test-endpoint*) ;; *) continue ;; esac
    if [[ "$code" =~ $def_re ]]; then continue; fi
    echo "FAIL $f:${hit%%:*}  enables or references test-endpoint: $(echo "$line" | sed 's/^[[:space:]]*//')"
    bad=1
  done < <(grep -n "test-endpoint" "$f" || true)
done < <(find "$root" \( -name target -o -name node_modules -o -name .git \) -prune -o -name Cargo.toml -print)

# 2. resolved features. Fails closed: cargo missing, or cargo tree failing for any reason, is a FAIL.
[ "$force_cargo" = 1 ] && use_cargo=1
if [ "$use_cargo" = 1 ]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "FAIL cargo not found: cannot prove the default feature set is clean"
    bad=1
  elif ! tree="$(cargo tree --workspace -e features -i updater --locked --manifest-path "$root/Cargo.toml" 2>&1)"; then
    echo "FAIL cargo tree failed, so the default feature set is unproven:"
    echo "$tree" | head -5 | sed 's/^/    /'
    bad=1
  elif grep -q 'feature "test-endpoint"' <<<"$tree"; then
    echo 'FAIL cargo tree: feature "test-endpoint" is on in the default resolution'
    bad=1
  fi
fi

# 3. binaries
for b in "${bins[@]+"${bins[@]}"}"; do
  [ -f "$b" ] || { echo "FAIL $b: no such file"; bad=1; continue; }
  if grep -aq "UPDATER_TEST_ENDPOINT" "$b"; then
    echo "FAIL $b contains UPDATER_TEST_ENDPOINT"
    bad=1
  fi
done

[ "$bad" = 0 ] && echo "no test endpoint in the default build: OK"
exit "$bad"
