# Tauri 2 config: what is verified and what is not

Nothing here was verified against a compiler or the current docs: no Windows, no webkit, no Tauri CLI on this server.
Everything below is from memory of the Tauri 2 schema. T1 (Windows CI) is the first real check.

JSON has no comments, so the `// UNVERIFIED:` marks sit in the Rust files and in this list.

UNVERIFIED (memory) keys in `src-tauri/tauri.conf.json`:
- `build.frontendDist: "../dist/ui"` (the UI build output; run `npm ci && npm run build` first, the Tauri context macro reads it); windows load `popup/index.html` etc. relative to it.
- `app.security.csp` as a string; Tauri may append its own hashes/nonces for its injected scripts. The IPC entries `ipc:` and `http://ipc.localhost` are the ones Tauri 2 documents for Windows.
- Window keys: `label url title width height visible transparent decorations alwaysOnTop skipTaskbar focus shadow`.
- `bundle.active: false` and `bundle.icon`; icons are placeholders (grey square). I1 owns the bundle section.
- Not used, to check later: window key `create:false` (would delay creating preview/region/wizard until needed).
- `app.withGlobalTauri: false`.

UNVERIFIED in `src-tauri/capabilities/default.json`: permission ids `core:event:allow-listen`, `core:event:allow-unlisten`;
the `$schema` path (file is generated at build time under `gen/`, which is git-ignored).

UNVERIFIED in Rust: `tauri_build::build()` in `build.rs`, `tauri::Builder::default().run(tauri::generate_context!())`,
`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`, `[lib] crate-type`.

Design notes:
- `ui/*/main.ts` is TypeScript but `frontendDist` serves `ui/` as is. A build step (bundler or `tsc`) is not chosen in T0; the first UI task decides it and must keep the strict CSP (script from the bundle only).
- Setting `element.style.*` from script works under `style-src 'self'`; inline `style=""` attributes and `<style>` do not (the gate enforces it).
- NOACTIVATE, always-on-top behaviour and DWM backdrop come from T9/G2 on the Rust side; the conf only sets `transparent`, `decorations:false`.

## Thin Tauri layer (`src-tauri/src`, lane `tauri`)

What it is: glue only. One `#[tauri::command(rename_all = "snake_case")]` per appcore command (`commands.rs`), the window and tray
plumbing behind `appcore::ports::HostActions` (`host.rs`), Win32 calls no pure crate has (`os.rs`), the entry (`run.rs`), and the update
hook (`updater.rs`). Pure, tested on Linux: `contract.rs`, `lifecycle.rs`, `hotkeys.rs`, `updater.rs`.

Per-window command isolation: `build.rs` passes `AppManifest::commands(COMMANDS)` (`src/command_names.rs`) to `tauri-build`, which then
generates `allow-<name>` / `deny-<name>` for every app command and refuses any command not granted. Each window has
`capabilities/commands-<window>.json` listing only the commands its `ui/<page>/ipc.ts` invokes; `default.json` grants events only.
The build script runs on the host, so it keys on `CARGO_CFG_TARGET_OS`, not `cfg(windows)`. Checked on Linux: the real build script
runs in the Windows-target check and rejects a misspelled permission (a typo mutation failed the build); a Linux test compares each
capability file with the commands that page invokes. NOT run: that Tauri 2.13 actually REFUSES a command from a window that lacks the
permission at runtime, that the generated permission names resolve for the `selftest_*` pair, and that a window with no
capability file for a command shows the error the pages expect. First proof is Windows CI or a real PC (open each window, call a
command it does not own from devtools, expect a refusal). CSP is unchanged.

Errors: a command body returns `appcore::IpcError` (`{code, field?, message?}`). A failure to deserialize the page's arguments
happens inside Tauri before the body runs and reaches the page as a plain string, not as `IpcError`. The pages must treat a
non-object rejection as an unknown error. The Linux test that says arguments are not echoed covers `App::invoke` only.

Windows-target check from Linux (fake toolchain): `ring` needs a C compiler and `tauri-winres` needs `windres`. Point
`CC_x86_64_pc_windows_gnu` / `AR_x86_64_pc_windows_gnu` at a script that exits 0 and put fake `x86_64-w64-mingw32-windres` / `-ar` on
`PATH`. The check type-checks; it links and runs nothing.

Launch order (`lifecycle::launch`, tested): one instance (retried about 5 s, because a quit-then-relaunch still sees the old
process), then `Hook::on_start`, then `after_start`, then the Tauri build. Tauri builds the config windows before `setup`, so
`on_start` must precede the build to count a crash during window creation. `mark_user_exit` has one caller, the quit action.
Closing the popup window (Alt+F4) runs the same `popup_close` path as the page's close button, then hides it.

Settings: the host keeps the last good settings and uses them when a later load fails. A hotkey thread that dies repeatedly is
restarted with a doubling pause (`RestartBackoff`), reset after a quiet minute.

All pages share one transport: `ui/mock/backend.ts` `getBackend()` returns the mock for `?mock=1`, else the Tauri 2 internals transport when
`window.__TAURI_INTERNALS__` exists, else throws. Tested in `ui/mock/backend.test.ts` (wire calls: `invoke`, and `plugin:event|listen` / `unlisten`
for events). NOT run: the real transport inside WebView2.

Store build: `--features store` alone still unifies with the default `beta` feature (the whole update client is compiled). The shipped store build is
`--no-default-features --features store`; `scripts/ci/check-store-build.sh` (called from `scripts/check-all.sh`) runs `cargo tree` for it and fails if
`minisign-verify` or `netguard` is present. A `compile_error!` was rejected: feature unification in `cargo check --workspace` would break CI. No CI job builds the store variant yet.

Known and left as is (documented, not fixed): concurrent `hotkey_check` probes of the SAME combination collide at the system level, so one reads
`InUse` (the probe id is per thread and does not matter); `Hook::open` returning `None` (bad version text) silently disables the watchdog; provider keys pass
through plain `String` between the page, the command and appcore and are not zeroized in this layer.

Decided 12/12/2026: (1) "Install updates automatically" is a setting (`Settings::auto_update`, default ON, an old file loads ON). OFF means no check,
no download, no install; a downloaded installer waits. `Hook` asks `appcore::auto_update_enabled` (a read-only read of `settings.json`) before every check and install.
(2) "Delete everything" removes the updater's files and `updates/` at once. The WebView2 profile (`EBWebView`, inside the data folder: tauri 2.13
`manager/webview.rs` + `tauri-runtime-wry`) is locked while the app runs, so it is listed in `wipe-pending.json` and `appcore::finish_pending_wipe` removes it at the
start of the next launch, before the webview exists (`run.rs`, `watchdog_start`). An owned file that is locked is deferred the same way. The marker holds names only
and each name is re-checked against the known set; foreign files and symlinks are never touched. Watchdog: with its state file gone, the next launch is `NotTracked`:
no failed start is counted and no revert runs.

Checked: the Windows target type-checks and passes clippy from Linux (see the lane report for the exact commands). The Linux tests read
`ui/*/ipc.ts`, `tauri.conf.json`, `capabilities/default.json` and `commands.rs`, so a renamed command or a missing window fails on Linux.
NOT run: the real window, WebView2, the hotkeys, the tray, the clipboard, ShellExecute. Everything under "UNVERIFIED at runtime" below is first proven by Windows CI or a real PC.

UNVERIFIED at runtime:
- sync Tauri commands run on the UI thread, so every command here is `async` and calls appcore on the blocking pool;
- window operations are posted with `run_on_main_thread` and never waited on (engine deadlock note);
- "the app rendered once" = a page of settings, popup or menu mounted and called the `ui_ready` command (this app has no visible main window at launch). `PageLoadEvent::Finished` is NOT used: wry fires it on every navigation completion, error pages included. If every page fails to mount, `ui_ready` never comes and the update is not marked healthy (safe direction). It gates `mark_healthy` and `mark_clean_exit`. Not run: that the three pages really call it under WebView2;
- the popup is placed near the cursor with the menu's rule (`shell::menu::place_near_cursor`); no remembered positions (`window-state.json` is reserved, not written);
- the clipboard owner is the settings window handle (`SetClipboardData` fails with no owner);
- the single-instance mutex name comes from the config identifier;
- a window `selftest` was added to `tauri.conf.json` (the page exists, no window did);
- region overlay (V6): the `region` window covers the FULL rectangle of the monitor under the cursor, takes focus; the page notices the show by its own `focus` / visibility change (no event, no listen permission: the region window must not be able to subscribe to the popup and preview events, which carry the user's text); the page
  sends the rectangle and its viewport in CSS pixels (`region_done`) or `region_cancel`; `Host::finish_region` hides the window and waits (1 s cap),
  waits 50 ms more, maps with physical client size / CSS viewport per axis (`shell::region::to_physical`) and calls `App::region_selected`.
  DWM hide transitions are turned off for that window. Not run: focus on show, the hide timing, that the previous app is in front again at capture.

First-run wizard: DONE (`ui/wizard`, `App::wizard_needed`, `lifecycle::WizardGate`). It opens when no provider is set up and `Settings::wizard_done` is false; X on the window hides it and it asks again next launch, Skip or Finish remembers "done". Not run on Windows: the window showing, focus, the OpenRouter browser round trip.

TODO that needs a product decision (not invented): update public key (none compiled in, so the client is inert), a user setting "automatic updates",
the previous version for `Watchdog::track` (nothing records it, so a failed update is pinned but never rolled back), running the installer,
a real `Reverter` (verify the signature first), notice to the user when a hotkey is taken,
and whether the updater's own files join `appcore::EXTRA_OWNED_FILES`.
