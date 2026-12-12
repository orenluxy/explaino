# Update signing keys and the manifest (task U2)

The app updates itself silently (PLAN section 18). It trusts an update only if a minisign signature verifies against a public key compiled into the app. This file says how that key is made, kept, rotated and replaced after a leak, what `latest.json` contains, and how to roll back.

This key is not the Authenticode code-signing certificate. They are separate.

## 1. Make the key (once, on a trusted machine, offline)

```
minisign -G -p update.pub -s update.key
```

- Choose a long password. Write it down in the password manager, not in a file next to the key.
- `update.pub` is public. It is compiled into the app and stored in the repo variable `MINISIGN_PUBKEY`.
- `update.key` is the private key. It is password-protected, but treat it as a secret anyway.

## 2. Where the private key lives

1. GitHub Environment secrets of the Environment `release-signing`: `MINISIGN_KEY` (the whole `update.key` text) and `MINISIGN_PASSWORD`. Store them in the Environment, not as repo-level secrets. Only the `sign` job of `release.yml` can read them (it runs in that Environment); the `secret-scan` job has no access to them.
2. One encrypted offline backup (for example an `age`-encrypted copy in the owner's password manager). The decryption key must not be on the build server.
3. Nowhere else: not in the repo, not in chat, not in a log, not in an artifact.

**If the key and all its backups are lost, every installed copy is stranded:** it will accept no update, and users must reinstall by hand. The offline backup is mandatory before the first public release (PLAN section 18, item 3). Restore it once as a test before relying on it.

`release.yml` writes the key to a temp file with mode 600 for the duration of one step and deletes it on exit. The password goes to minisign on stdin. The `sign` job scans its own output for the exact key and password. A final job (`secret-scan`) reads every job log and every artifact and fails the run if the shape of a key file shows (GitHub masks registered secrets as `***` in logs, so exact values cannot be searched there). The scan was proved with a planted throwaway key in a test run.

**One-time setup (owner, before the first real release):**

1. GitHub, repo Settings, Environments, New environment: `release-signing`.
2. Required reviewers: the owner (and nobody else by default). Every real signing run then waits for a click.
3. Deployment branches and tags: allow only tags `v*.*.*` (and `main` if you ever dispatch from it). Nothing else may use the key.
4. Add the two secrets above to this Environment. Add repo variables `MINISIGN_PUBKEY` and `UPDATE_BASE_URL` (the second only once the host is decided).

Also enforced by the pipeline: a real run fails unless the tagged commit is on `origin/main`. Dry runs use no Environment and no real secret.

## 3. Rotate the key (planned, no leak)

A client trusts only the public key it was built with, so rotation takes two releases:

1. Make the new pair (section 1). Do not touch the old secrets yet.
2. Build release N: the app must now contain **both** the old and the new public key. Open item: the U1 client takes a single compiled-in key today (`PublicKey::parse`), so accepting two keys is a client change still to be made. Sign release N with the **old** key. Publish it. Wait until almost all installs reach N (watch the rollout).
3. Put the new key into the `MINISIGN_KEY`, `MINISIGN_PASSWORD`, `MINISIGN_PUBKEY` settings. Build release N+1, sign it with the **new** key. Clients on N accept it because N carries the new public key.
4. After N+1 is everywhere, a later release may drop the old public key. Destroy the old private key and its backup only then.

A client that skipped N cannot jump to N+1 (it only knows the old key). Keep the old key until the stragglers are acceptable, or tell them to reinstall.

## 4. Suspected leak (key, password, or a log or artifact that showed them)

1. Pause the channel now: publish a manifest with `pause: true` signed with the current key (section 5 and 6). This stops clients updating while you work. It needs the key, so do it first, only if you still control the key.
2. Delete the leaking run's logs and artifacts in GitHub. Rotate the GitHub secrets.
3. Treat the old key as burnt: whoever has it can sign an update that every install accepts. Follow section 3 at once, but release N must be signed with the burnt key, because that is the only key the installed apps trust. Ship it quickly, then N+1 with the new key.
4. If the burnt key is already in use by someone else, a rotation release can be raced. Tell the owner; the fallback is a manual reinstall notice.
5. Write down what leaked, when, and how it was found.

## 5. The manifest contract: `latest.json`

Agreed with the client crate (`crates/updater`, task U1; its `manifest.rs` and `verify.rs` are the reference). Per channel (`stable`, `beta`) the host serves two static files, plus the installer on the same host:

- `/<channel>/latest.json`: the manifest.
- `/<channel>/latest.json.minisig`: a minisign signature over the exact bytes of `latest.json`. Prehashed mode only (`ED`, the default of `minisign -S`).
- `/<channel>/<installer file>`.

Trusted comments are required and checked character for character by the client:

- manifest signature: `kind=manifest channel=<channel> version=<version> signed_at=<unix seconds>`
- installer signature (the manifest field `signature`): `kind=installer version=<version> sha256=<hex>`

All fields are required. Unknown fields make the client reject the manifest.

| field | type | meaning |
|---|---|---|
| `schema` | integer | always `1` |
| `channel` | `"stable"` or `"beta"` | a client on another channel ignores it |
| `version` | string `X.Y.Z[-pre]`, no build metadata | version of the installer |
| `urls` | 1 to 4 https URLs | download locations; the client's network allow-list must permit the host |
| `sha256` | 64 lowercase hex | hash of the installer file |
| `size` | integer, 1 to 536870912 bytes | size of the installer file |
| `signature` | string | full text of the installer's `.minisig` file |
| `signed_at` | integer, unix seconds | when the manifest was signed |
| `pause` | boolean | `true` = clients do not update; wins over everything else |
| `min_safe_version` | string, not above `version` | clients below it update at once and ignore rollout; `0.0.0` = none |
| `rollout_percent` | integer 0..100 | a client updates only if its local random bucket (0-99) is below this |

Written by `scripts/make-manifest.mjs build`, which refuses: a version not greater than the previous manifest's, `rollout_percent` outside 0..100, a missing or oversized signature, an installer signature whose trusted comment is wrong, a non-https url, `signed_at` outside the window clients accept, a manifest over 16 KiB. `comment-installer` and `comment-manifest` print the exact comment to sign with.

**Freshness.** A client rejects a manifest whose `signed_at` is more than 14 days old, or more than 24 hours in the future. A published manifest must therefore be re-signed with a new `signed_at` at least every 14 days, even when nothing else changed (use `--allow-same-version`, section 6). Plan it as a recurring job once the host is decided (task U5); until then nothing does it, and clients stop updating 14 days after the last signing.

Other release files: `<installer>.minisig`, `SHA256SUMS` (installer and `latest.json`). Not decided here: the release host (open decision D-hosting). `UPDATE_BASE_URL` is a repo variable until it is.

## 6. Roll back a bad release

1. Stop the spread: publish a new manifest with `pause: true`, or lower `rollout_percent`. No new build needed.
2. Force people off a broken version: set `min_safe_version` to the first good version.
3. Fix it: publish the last good code again as a **higher** version number. Clients never downgrade, so the old version number cannot be republished.
4. Clients also keep the previous installer and revert themselves after three failed starts (task U3).

The tool refuses to re-issue the same version. To pause or change `rollout_percent` for the version already live, run `node scripts/make-manifest.mjs build ... --signed-at <now> --previous <live latest.json> --allow-same-version [--pause]` by hand with the same installer and signature, then sign the new `latest.json` with minisign and publish both files. The pipeline itself does not do this yet (needs the host, task U5).

## 7. Running the pipeline

- Dry run: Actions, "release", Run workflow, `dry_run` checked. It signs with a key generated inside the job, verifies the signatures, proves that a changed file fails, and publishes nothing.
- Real release: push a tag `vX.Y.Z` that equals the version in `src-tauri/tauri.conf.json` (a tag like `v1.2.3-beta.1` goes to `beta`, others to `stable`). The last job only attaches the files to a draft GitHub release until the host is decided.

## 8. Pinned tool, and known gaps

- minisign is installed from the Ubuntu 24.04 package at the exact version `0.11-1` (`MINISIGN_APT_VERSION` in `release.yml`). The job fails if the installed version differs. Residual risk: the package itself is trusted through the Ubuntu archive signing, not through a hash kept in this repo. A tarball with a hash in the repo would remove that trust; chosen against for now because the signature format is the stable part: every release is also checked by the client's own verifier in CI.
- The previous manifest (used to refuse a version that is not higher) is fetched over HTTPS without checking its signature. It only guards against mistakes, not attackers. Known gap.
- Nothing yet re-signs the live manifest every 14 days (needs the host, task U5).
