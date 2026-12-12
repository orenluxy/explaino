#!/usr/bin/env bash
# The store build must not contain the update client. `--features store` alone still unifies with the default
# `beta` feature, so the real store build is `--no-default-features --features store`. This checks that
# resolution: the packages that make up the client (signature check, update host guard) must be absent.
# A `compile_error!` for "store without --no-default-features" would break `cargo check --workspace`
# (feature unification turns both on), so the guard is here, on the dependency tree. Fails closed.
# Usage: scripts/ci/check-store-build.sh   (exit 0 = clean, 1 = violation or cargo failure)
set -euo pipefail
cd "$(dirname "$0")/../.."
export PATH="$HOME/.cargo/bin:$PATH"
tree="$(cargo tree -p app --no-default-features --features store -e normal --target x86_64-pc-windows-gnu --locked --prefix none 2>&1)" \
  || { echo "store-build check: cargo tree failed:"; echo "$tree"; exit 1; }
[ -n "$tree" ] || { echo "store-build check: empty cargo tree"; exit 1; }
bad=0
for pkg in minisign-verify netguard; do
  if grep -q -E "^${pkg} v" <<<"$tree"; then echo "store build contains ${pkg}"; bad=1; fi
done
# Positive control: the default build must contain them, else the check above proves nothing.
full="$(cargo tree -p app -e normal --target x86_64-pc-windows-gnu --locked --prefix none 2>&1)" || { echo "cargo tree (default) failed"; exit 1; }
grep -q -E "^minisign-verify v" <<<"$full" || { echo "control failed: default build has no minisign-verify"; exit 1; }
[ "$bad" = 0 ] || exit 1
echo "store build: update client absent"
