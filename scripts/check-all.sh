#!/usr/bin/env bash
# Runs every T0 gate. Usage: scripts/check-all.sh   (from anywhere)
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

echo "== cargo check (default-members: pure crates)"
cargo check --locked
echo "== cargo test (default-members)"
cargo test --locked

echo "== updater test endpoint absent from default build (+ its own test)"
bash scripts/ci/check-no-test-endpoint.sh
node --test scripts/ci/check-no-test-endpoint.test.mjs > /dev/null

echo "== store build has no update client (cargo tree)"
bash scripts/ci/check-store-build.sh

echo "== CSP gate"
node scripts/check-csp.mjs

echo "== brand sync (apply-brand --check)"
node scripts/apply-brand.mjs --check

echo "== UI build + dist gate (needs: npm ci)"
[ -d node_modules ] || { echo "node_modules missing: run 'npm ci' first"; exit 1; }
npm run build --silent
node scripts/check-dist.mjs
echo "== UI type check + tests"
npm run check --silent
npm test --silent

echo "== release scripts tests (manifest builder + re-sign guard, secret scanner, update hosts, pages publisher, published-release verifier)"
node --test scripts/make-manifest.test.mjs scripts/ci/scan-secrets.test.mjs scripts/ci/check-update-hosts.test.mjs scripts/ci/pages.test.mjs scripts/ci/verify-published.test.mjs scripts/ci/newest-release.test.mjs scripts/ci/publish-release.test.mjs

echo "== product-name allow-list"
# The product name may appear only in these files (docs/BRAND-STRINGS.md lists them).
allowed=(
  "./brand/brand.json"
  "./docs/BRAND-STRINGS.md"
  "./README.md"
  "./LICENSE"
  "./src-tauri/tauri.conf.json"
  "./scripts/check-all.sh"
  "./ui/shared/brand.generated.json"
  "./brand/templates/*"
  "./brand/generated/*"
)
# search patterns come from brand/brand.json (name + display_he), so the rule follows a rename
patterns=()
while IFS= read -r line; do patterns+=(-e "$line"); done < <(node scripts/apply-brand.mjs --patterns)
[ "${#patterns[@]}" -ge 2 ] || { echo "no brand patterns"; exit 1; }
bad=0
while IFS= read -r f; do
  ok=0
  for a in "${allowed[@]}"; do [[ "$f" == $a ]] && ok=1; done
  if [ "$ok" = 0 ]; then echo "  product name found outside allow-list: $f"; bad=1; fi
done < <(git ls-files --cached --others --exclude-standard -z \
  | xargs -0 -r grep -Il -i -F "${patterns[@]}" -- \
  | sed 's|^|./|' || true)
[ "$bad" = 0 ] || { echo "allow-list test FAILED"; exit 1; }
echo "allow-list OK"
echo "ALL CHECKS PASSED"
