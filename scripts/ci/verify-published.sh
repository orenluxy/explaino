#!/usr/bin/env bash
# End-to-end check of what is PUBLISHED, from outside, the way a client sees it. Runs after publishing (release.yml, resign-manifest.yml).
#   verify-published.sh <base-url> <channel> <public-key-file> [<expected latest.json>]
# 1. waits (up to WAIT_SECS, default 900) until <base>/<channel>/latest.json is served and, if given, equals <expected latest.json> byte for byte
#    (GitHub Pages needs a few minutes after a push);
# 2. verifies latest.json.minisig with the public key and checks its trusted comment against the manifest's own fields;
# 3. downloads the installer from manifest urls[0] (https only, redirects followed, every host checked against the app's allow-list),
#    checks sha256 and size, and verifies the signature embedded in the manifest with the public key.
# Needs: minisign, curl, node. Exit 0 = everything verified; anything else = a specific ::error:: line.
# VERIFY_TEST_MODE=1 (tests only) allows http and skips the allow-list host check.
set -euo pipefail
base="${1:?base url}"; channel="${2:?channel}"; pub="${3:?public key file}"; expect="${4:-}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
wait_secs="${WAIT_SECS:-900}"; interval="${INTERVAL_SECS:-20}"
base="${base%/}"
w="$(mktemp -d)"; trap 'rm -rf "$w"' EXIT
fail() { echo "::error::verify-published: $*"; exit 1; }
proto=(--proto '=https' --proto-redir '=https')
[ "${VERIFY_TEST_MODE:-}" = 1 ] && proto=()
dl() { curl -fsSL "${proto[@]}" --max-redirs 3 --connect-timeout 15 --max-time 1800 -H 'Cache-Control: no-cache' "$@"; }

if [ "${VERIFY_TEST_MODE:-}" != 1 ]; then node "$here/check-update-hosts.mjs" "$base/$channel/latest.json" || fail "base URL host is not an allowed update host"; fi

deadline=$(( $(date +%s) + wait_secs )); ok=0; why="not tried"
while :; do
  if dl -o "$w/latest.json" "$base/$channel/latest.json" 2> "$w/err" && dl -o "$w/latest.json.minisig" "$base/$channel/latest.json.minisig" 2>> "$w/err"; then
    if [ -z "$expect" ] || cmp -s "$w/latest.json" "$expect"; then ok=1; break; fi
    why="served manifest differs from the one just published (CDN cache or an older version)"
  else why="download failed: $(tr '\n' ' ' < "$w/err" | cut -c1-200)"; fi
  [ "$(date +%s)" -ge "$deadline" ] && break
  echo "waiting for $base/$channel/latest.json ($why)"; sleep "$interval"
done
[ "$ok" = 1 ] || fail "after ${wait_secs}s: $why"
echo "manifest served at $base/$channel/latest.json"

minisign -V -p "$pub" -m "$w/latest.json" -x "$w/latest.json.minisig" > "$w/vm.txt" 2>&1 || { cat "$w/vm.txt"; fail "manifest signature does not verify with the public key"; }
read -r mver msig_at mchan murl msha msize < <(node -e '
  const m=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));
  require("fs").writeFileSync(process.argv[2], m.signature);
  console.log([m.version, m.signed_at, m.channel, m.urls[0], m.sha256, m.size].join(" "));' "$w/latest.json" "$w/installer.minisig")
[ "$mchan" = "$channel" ] || fail "manifest channel is $mchan, expected $channel"
grep -qxF "Trusted comment: kind=manifest channel=$channel version=$mver signed_at=$msig_at" "$w/vm.txt" || { cat "$w/vm.txt"; fail "manifest trusted comment does not match its own fields"; }
echo "manifest signature ok: version $mver, signed_at $msig_at"

if [ "${VERIFY_TEST_MODE:-}" != 1 ]; then node "$here/check-update-hosts.mjs" "$murl" || fail "installer URL host is not an allowed update host"; fi
eff="$(dl -o "$w/installer" -w '%{url_effective}' "$murl")" || fail "installer download failed: $murl"
if [ "${VERIFY_TEST_MODE:-}" != 1 ]; then node "$here/check-update-hosts.mjs" "$eff" || fail "installer download ended on a host that is not allowed"; fi
got="$(sha256sum "$w/installer" | cut -d' ' -f1)"
[ "$got" = "$msha" ] || fail "installer sha256 is $got, manifest says $msha"
[ "$(stat -c %s "$w/installer")" = "$msize" ] || fail "installer size differs from the manifest"
minisign -V -p "$pub" -m "$w/installer" -x "$w/installer.minisig" > "$w/vi.txt" 2>&1 || { cat "$w/vi.txt"; fail "installer signature does not verify with the public key"; }
grep -qxF "Trusted comment: kind=installer version=$mver sha256=$msha" "$w/vi.txt" || { cat "$w/vi.txt"; fail "installer trusted comment does not match"; }
echo "VERIFIED: $channel $mver, installer $msize bytes, sha256 $msha, downloaded from $murl (ended on $(node -e 'console.log(new URL(process.argv[1]).host)' "$eff"))"
