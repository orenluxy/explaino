# Build repo guide

Run all gates: `scripts/check-all.sh` (cargo check + test on default-members, CSP gate, name allow-list).
`cargo check` / `cargo test` with no flags use the pure crates. `--workspace` also passes on Linux because
`src-tauri` gates its tauri dependencies to Windows; the real `src-tauri` build runs in Windows CI (T1).

Rules: a builder edits only the files its task owns (PLAN section 8) and its own crate's `Cargo.toml`.
A missing workspace dependency is requested from the captain. `crates/contracts` is frozen. The product name lives in
`brand/brand.json`; see `BRAND-STRINGS.md`. Unverified Tauri config names: `TAURI-NOTES.md`.

| Path | Task id(s) (PLAN sections 8, 17, 18, 20-22) |
|---|---|
| `crates/contracts` | T0 (frozen) |
| `crates/settings`, `crates/secrets` | T2 |
| `crates/history` | S1 |
| `crates/providers`: `openai_compat` / `anthropic`, `gemini` / `openrouter_auth` / `privacy` | T3 / T4 / T5 / S3 |
| `crates/prompt` | T6 |
| `crates/capture`: `screen`, `window` / `selection`, `uia` / `blocklist` / `redact` | T7 / T8 / T8b / S2 |
| `crates/shell`: `hotkey`, `menu`, `popup`, `tray` / `backdrop` / `region` | T9 / G2 / V6 |
| `crates/engine` | T10 |
| `crates/selftest`, `ui/selftest` | T15 |
| `crates/attach`: `sniff`, `caps`, `guards`, `downscale` / `pdf_render` | V1 / V5 (v2) |
| `crates/netguard` | S10 |
| `crates/updater`: `manifest` / `revert` | U1 / U3 |
| `crates/license` | L1 |
| `crates/alive` | C2 |
| `crates/demo` | St4 |
| `src-tauri` config, capabilities, CSP | T0 |
| `src-tauri/src/**` | T10 (also `updater.rs` U1, `store.rs` + `autostart.rs` St4) |
| `ui/popup` / `ui/settings` / `ui/menu` / `ui/preview` / `ui/wizard` / `ui/region` | T11 / T12 / T13 / T14 / I2 / V6 |
| `ui/theme` (values for `TOKENS.md`) | G1 |
| `ui/mock` | T0, extended by screen owners |
| `brand/`, `scripts/apply-brand.mjs` | N1 |
| `scripts/check-*.{mjs,sh}` | T0 (other scripts: T1, U2) |
| `.github/workflows/` | T1 (build), S5, U2, St1 (each its own file) |
