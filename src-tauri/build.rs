// The command list is shared with `src/contract.rs` (which tests it against the pages and `commands.rs`).
include!("src/command_names.rs");

fn main() {
    // `build.rs` runs on the build HOST, so the target is read from the environment: the real
    // Tauri build step runs when the app is built for Windows, also when that is checked from Linux.
    // Elsewhere (the pure-crate checks on Linux) nothing is generated.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // One `allow-<command>` / `deny-<command>` permission per app command. The capability files in
    // `capabilities/` then give each window only the commands its own page calls.
    let attributes = tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&COMMANDS));
    if let Err(e) = tauri_build::try_build(attributes) {
        eprintln!("tauri-build failed: {e:#}");
        std::process::exit(1);
    }
}
