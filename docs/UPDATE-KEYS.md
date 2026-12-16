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
4. Add the two secrets above to this Environment. Add the repo variable `MINISIGN_PUBKEY` (the public key text). `UPDATE_BASE_URL` is optional: without it the base is the GitHub Pages address (section 5a).

Also enforced by the pipeline: a real run fails unless the tagged commit is on `origin/main`. Dry runs use no Environment and no real secret.

**Second Environment, for the weekly re-sign (section 6a):** GitHub, Settings, Environments, New environment: `manifest-resign`. No required reviewer (nobody is there to click on a Monday). Deployment branches: only `main`. Secrets: `MINISIGN_KEY` and `MINISIGN_PASSWORD`, the same values as in `release-signing`, stored again here. This means the key now sits in two Environments; only the `resign` job of `resign-manifest.yml` can read the second copy, and that job can only renew `signed_at`.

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

**Freshness.** A client rejects a manifest whose `signed_at` is more than 14 days old, or more than 24 hours in the future. A published manifest must therefore be re-signed with a new `signed_at` at least every 14 days, even when nothing else changed. The weekly job does it (section 6a).

Other release files: `<installer>.minisig`, `SHA256SUMS` (installer and `latest.json`).

## 5a. Where the files live (decided 13/12/2026)

- Manifests: GitHub Pages, from the branch `gh-pages` (root). `<base>/<channel>/latest.json` and `.minisig`. Base for now: `https://<owner>.github.io/<repo>`. `scripts/ci/pages.sh` is the only thing that writes the branch (one commit, no force push).
- Installers and their `.minisig`: assets of the GitHub Release `vX.Y.Z`. The manifest `urls[0]` is `https://github.com/<owner>/<repo>/releases/download/vX.Y.Z/<installer>`. GitHub answers that with a redirect to `release-assets.githubusercontent.com`; the client follows it (at most 3 hops, one shared time limit for the whole chain) and checks every hop against the allow-list before it connects. The update hosts are not in the webview CSP: only Rust talks to them. Installer file names may use only letters, digits, `.`, `_`, `-` (GitHub rewrites other characters); the pipeline refuses others.
- Allow-list (`netguard/declaration.json`, direct build only): `orenluxy.github.io` (manifest), `github.com` (release download), `release-assets.githubusercontent.com` (redirect target). Nothing else, so `objects.githubusercontent.com` is refused. If GitHub changes the redirect host, updates stop until the app is updated with the new host: watch for it.
- Compiled in: the release build sets `UPDATE_BASE_URL` (default above, repo variable overrides) and `crates/updater/src/endpoint.rs` reads it at build time. A build without it (developer builds, CI tests) is inert: it asks `TBD-update-host`, which netguard refuses. The base host must be a declared host (`scripts/ci/check-update-hosts.mjs`, run in the build job).
- Publishing order in a real release (re-runnable: an existing release with the identical installer is reused, a different one fails): installer to the Release first, manifest to `gh-pages` second, then `verify-published` downloads both from the public URLs and verifies hash, size and both signatures with the public key. Failure there: publish a manifest with `pause: true` (section 6).
- **A domain later** needs an app update first. Installed apps only talk to the hosts compiled into them. Sequence: (1) add the new host to the declaration and ship that app version through the old Pages address; (2) wait until most users have it; (3) only then move the manifests and change `UPDATE_BASE_URL`. Moving first strands every installed copy.
- One-time owner settings: Settings, Pages, Source = "Deploy from a branch", branch `gh-pages`, folder `/ (root)` (the branch appears after the first publish or the first re-sign); Environments as in section 2.

## 6a. The weekly re-sign (`resign-manifest.yml`)

A client refuses a manifest older than 14 days, so a live manifest is renewed every Tuesday (03:47 UTC) and on demand (Actions, resign-manifest, Run workflow), from `main` only. No human click.

1. Job `fetch` (no secrets): reads the live manifest from `gh-pages` (regular files only, no symlinks), verifies it with the public key, **fails if it is older than 14 days** (an expired manifest is never revived automatically), **fails if its version is below the newest GitHub Release of that channel** (replay of an old signed manifest), and downloads the installer to check sha256, size and signature. No manifest live yet: ends green with a note.
2. Job `resign` (the only one with the key, no network): `make-manifest.mjs resign` builds the live manifest with a new `signed_at`. The code compares every other field with the live manifest (`assertOnlySignedAtChanged`) and refuses on any difference or extra field. `verify-resign` repeats the check on the file about to be signed. Tests: `scripts/make-manifest.test.mjs`.
3. Job `publish` (no key): verifies the new manifest with `MINISIGN_PUBKEY`, checks that `gh-pages` still holds exactly the manifest and signature step 1 read (a release in between makes it fail, not overwrite), runs `verify-resign` against the branch, writes. `verify-published` then reads the result from the public URL.
4. Failure: the run is red (GitHub mails the owner) and job `alert` opens the issue "Update manifest re-sign FAILED". After 14 days without a successful run the manifest has expired and step 1 refuses it: release again, or re-sign by hand (section 6).

Pause, rollout and `min_safe_version` are kept as they are: a paused release stays paused.

**Required setting: a ruleset on `gh-pages`** (Settings, Rules, Rulesets): target branch `gh-pages`, restrict updates and deletions, bypass only for GitHub Actions. Without it, whoever can push to `gh-pages` can plant an old validly signed manifest or a symlink; the checks above catch both, but the ruleset removes the door.

**Accepted risk (owner decision pending):** anyone who can push to `main` can change the workflow or the scripts, and the next scheduled run then holds the re-sign key. No branch protection or CODEOWNERS is configured for this yet. Keep write access to the repo to the owner until decided.

**Concurrency.** Release and re-sign publish share the group `manifest-publish`: one writer at a time. GitHub keeps only ONE waiting run per group and drops older waiting ones, so a run can be dropped. Run it again: a re-run is safe (the Release step skips creation when the release already holds the same installer and signature, and `pages.sh` writes nothing when the branch already has the files).

Known risk: GitHub switches off scheduled workflows in a repo with no activity for 60 days. Every weekly run commits to `gh-pages`, which should count as activity; unproven until it has run for 2 months.

## 7. Running the pipeline

- Dry run: Actions, "release", Run workflow, `dry_run` checked. It signs with a key generated inside the job, verifies the signatures, proves that a changed file fails, and publishes nothing.
- Real release: push a tag `vX.Y.Z` that equals the version in `src-tauri/tauri.conf.json` (a tag like `v1.2.3-beta.1` goes to `beta`, others to `stable`). A real run publishes the Release and the manifest and then verifies the public URLs (section 5a).

## 8. Pinned tool, and known gaps

- minisign is installed from the Ubuntu 24.04 package at the exact version `0.11-1` (`MINISIGN_APT_VERSION` in `release.yml`). The job fails if the installed version differs. Residual risk: the package itself is trusted through the Ubuntu archive signing, not through a hash kept in this repo. A tarball with a hash in the repo would remove that trust; chosen against for now because the signature format is the stable part: every release is also checked by the client's own verifier in CI.
- The previous manifest (used to refuse a version that is not higher) is fetched over HTTPS without checking its signature. It only guards against mistakes, not attackers. Known gap.
- The weekly re-sign needs the `manifest-resign` Environment (section 2) and Pages switched on (section 5a). Until both exist it fails loudly or, with no live manifest, does nothing.
