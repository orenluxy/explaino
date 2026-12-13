# netguard: what the app is allowed to send, and where

This folder holds one file that matters: `declaration.json`. It lists every internet address
the app may contact. Nothing else is allowed.

## Who uses it

- The app (`crates/netguard`) embeds this file and refuses any address not in it.
- The public page "what the app sends" (task W6) is generated from it. CI fails if the page and the file differ.
- Anyone with a network monitor can compare the app's traffic with the file.

## What is in each entry

| Field | Meaning |
|---|---|
| `id` | Short name. Unique. |
| `host` | The exact address. A wildcard (`*.name.tld`) is allowed only with a `wildcard_rule` that explains why. A wildcard matches exactly one extra label. |
| `purpose`, `data_sent`, `when`, `how_to_switch_off` | Plain words, Hebrew (`he`) and English (`en`). `data_sent` lists the exact fields. |
| `provider` | The provider id from the code, or `null`. Every provider in `crates/contracts` must have an entry (checked). |
| `channel` | `direct` (the download build), `store` (the Microsoft Store build) or `both`. The update address is `direct` only: the Store build refuses it. |
| `scheme`, `ports` | Default: `https` on port 443. Only `127.0.0.1` may use `http`, with a declared port range (the one-time OpenRouter sign-in return address; the app listens there, it does not send). |
| `placeholder` | `true` while the address is not decided (`TBD-...`). A placeholder never allows anything. |
| `host_verified` | `false` means the address was written from memory and not re-checked at the provider's own documentation. |

## Open items (as of 2026-12-05)

- `TBD-alive-host` waits for the domain (decision D9). The update hosts are decided (GitHub Pages + release assets, see docs/UPDATE-KEYS.md section 5). Replace the host, set `placeholder` to `false`, run the check.
- `TBD-chatgpt-signin-host`: reserved, not in version 1.
- Eight hosts are `host_verified: false`. Task S3 re-checks each against the provider's documentation.

## Check it (CI)

    node netguard/check-declaration.mjs              # validates, prints a stable sha256 of the content
    node --test netguard/check-declaration.test.mjs  # the checker's own negative tests
    cargo test -p netguard

## The one-line call for providers and the updater

Before every request:

    let url = netguard::check(&url_string)?;   // returns Err if the address is not declared
    // send the request to url.url, nothing else

`netguard::check` allows only `https`, an exact declared host, the declared port. It refuses:
`user@host` tricks, `api.openai.com.evil.com`, a trailing dot, look-alike letters, IP addresses in any
spelling, `localhost`, and any placeholder address. Build the Store app with `--features store` so the
update address is refused there.

## The webview

The webview never reaches the network. Its CSP is `connect-src ipc: http://ipc.localhost`
(`netguard::webview_connect_src()`, and a test checks it equals `src-tauri/tauri.conf.json`).
All network calls are made by Rust code, through `netguard::check`.
`netguard::csp_connect_src(channel)` generates the list of allowed origins from the declaration; it is for
display and tests, not for the webview.
