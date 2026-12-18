//! One `#[tauri::command(rename_all = "snake_case")]` per appcore command. Each body is one call
//! into appcore. No parsing, no policy, no business logic here.
//!
//! Every command is `async` and runs its appcore call on the blocking pool: a sync Tauri command
//! runs on the UI thread, and several appcore calls block (a provider key test is a network call,
//! the OpenRouter sign-in waits up to ~3 minutes, "delete everything" touches the disk).
//!
//! Errors are always `appcore::IpcError` (`{code, field?, message?}`), never a raw string.
//! Command names and argument names are the ones of `ui/*/ipc.ts`; `contract.rs` tests that.

use std::sync::Arc;

use appcore::wire::{
    AppInfo, AttachResult, FilePayload, HotkeyCheckArgs, HotkeyReport, HotkeySlot, KeyTestResult, LoadedSettings,
    PopupContext, PreviewDecision, PreviewPayload, ProviderStatus,
};
use appcore::{App, IpcError};
use contracts::{Level, ProviderId, Settings};
use tauri::State;

use crate::host::{Host, SelftestState};
use crate::lifecycle::CoreSlot;

/// The core is filled at the end of `setup`; a hidden page can call before that (`CoreSlot`).
type Core<'a> = State<'a, Arc<CoreSlot<Arc<App>>>>;
type Res<T> = Result<T, IpcError>;

/// How long a command called before `setup` ended waits for the core. `setup` takes well under a second.
const CORE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// Run `f` on the blocking pool, after the core exists. A panic inside `f` becomes the typed `internal`
/// error; a core that never came is `not_ready` (the page's retry then works).
async fn call<T, F>(app: &Core<'_>, f: F) -> Res<T>
where
    T: Send + 'static,
    F: FnOnce(&App) -> T + Send + 'static,
{
    let slot = Arc::clone(app.inner());
    tauri::async_runtime::spawn_blocking(move || slot.wait(CORE_WAIT).map(|a| f(&a)))
        .await
        .map_err(|_| IpcError::internal())?
        .ok_or_else(|| IpcError::new("not_ready"))
}

/// Same for appcore calls that already return `IpcResult`.
async fn call_r<T, F>(app: &Core<'_>, f: F) -> Res<T>
where
    T: Send + 'static,
    F: FnOnce(&App) -> Res<T> + Send + 'static,
{
    call(app, f).await?
}

// ------------------------------------------------------------------ settings screen

#[tauri::command(rename_all = "snake_case")]
async fn settings_load(app: Core<'_>) -> Res<LoadedSettings> {
    call_r(&app, |a| a.settings_load()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn settings_save(app: Core<'_>, settings: Settings) -> Res<()> {
    call_r(&app, move |a| a.settings_save(settings)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn languages_list(app: Core<'_>) -> Res<Vec<prompt::Language>> {
    call(&app, |a| a.languages_list()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn hotkey_check(app: Core<'_>, slot: HotkeySlot, hotkey: String, other: Option<String>) -> Res<HotkeyReport> {
    call(&app, move |a| a.hotkey_check(HotkeyCheckArgs { slot, hotkey, other })).await
}

#[tauri::command(rename_all = "snake_case")]
async fn providers_status(app: Core<'_>) -> Res<Vec<ProviderStatus>> {
    call(&app, |a| a.providers_status()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn provider_key_save(app: Core<'_>, provider: ProviderId, key: String) -> Res<()> {
    call_r(&app, move |a| a.provider_key_save(provider, key)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn provider_key_test(app: Core<'_>, provider: ProviderId, key: Option<String>) -> Res<KeyTestResult> {
    let result = call(&app, move |a| a.provider_key_test(provider, key)).await?;
    // Test probe (off unless the launch environment turned it on): provider, HTTP status, cause class.
    // Never the key, never the provider's body: the probe writes short tokens and numbers only.
    crate::probe::emit("key_check", &crate::probe::key_check_fields(provider, result.http_status, &result));
    Ok(result)
}

#[tauri::command(rename_all = "snake_case")]
async fn provider_key_delete(app: Core<'_>, provider: ProviderId) -> Res<()> {
    call_r(&app, move |a| a.provider_key_delete(provider)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn openrouter_sign_in(app: Core<'_>) -> Res<()> {
    call_r(&app, |a| a.openrouter_sign_in()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn capture_paused_get(app: Core<'_>) -> Res<bool> {
    call(&app, |a| a.capture_paused_get()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn capture_paused_set(app: Core<'_>, paused: bool) -> Res<()> {
    call(&app, move |a| a.capture_paused_set(paused)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn alive_ping_preview(app: Core<'_>) -> Res<String> {
    call_r(&app, |a| a.alive_ping_preview()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn delete_everything(app: Core<'_>) -> Res<()> {
    call_r(&app, |a| a.delete_everything()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn app_info(app: Core<'_>) -> Res<AppInfo> {
    call(&app, |a| a.app_info()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn open_selftest(app: Core<'_>) -> Res<()> {
    call(&app, |a| a.open_selftest()).await
}

/// The first-run wizard was finished or skipped: appcore remembers it and the host hides the window.
#[tauri::command(rename_all = "snake_case")]
async fn wizard_close(app: Core<'_>) -> Res<()> {
    call_r(&app, |a| a.wizard_close()).await
}

// ------------------------------------------------------------------ popup

#[tauri::command(rename_all = "snake_case")]
async fn popup_get_context(app: Core<'_>) -> Res<Option<PopupContext>> {
    call(&app, |a| a.popup_get_context()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_more(app: Core<'_>) -> Res<()> {
    call_r(&app, |a| a.popup_more()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_follow_up(app: Core<'_>, text: String, attachment_ids: Vec<String>) -> Res<()> {
    call_r(&app, move |a| a.popup_follow_up(text, attachment_ids)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_stop(app: Core<'_>) -> Res<()> {
    call(&app, |a| a.popup_stop()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_retry(app: Core<'_>) -> Res<()> {
    call_r(&app, |a| a.popup_retry()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_set_language(app: Core<'_>, code: String) -> Res<()> {
    call_r(&app, move |a| a.popup_set_language(code)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_set_level(app: Core<'_>, level: Level) -> Res<()> {
    call_r(&app, move |a| a.popup_set_level(level)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_attach_files(app: Core<'_>, files: Vec<FilePayload>) -> Res<Vec<AttachResult>> {
    call(&app, move |a| a.popup_attach_files(files)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_remove_attachment(app: Core<'_>, id: String) -> Res<()> {
    call(&app, move |a| a.popup_remove_attachment(&id)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_get_sent_image(app: Core<'_>, id: String) -> Res<Option<String>> {
    call(&app, move |a| a.popup_get_sent_image(&id)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_copy_text(app: Core<'_>, text: String) -> Res<()> {
    call_r(&app, move |a| a.popup_copy_text(&text)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_open_link(app: Core<'_>, url: String) -> Res<()> {
    call_r(&app, move |a| a.popup_open_link(&url)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_open_settings(app: Core<'_>) -> Res<()> {
    call(&app, |a| a.popup_open_settings()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn popup_close(app: Core<'_>) -> Res<()> {
    call(&app, |a| a.popup_close()).await
}

// ------------------------------------------------------------------ menu

#[tauri::command(rename_all = "snake_case")]
async fn menu_choose(app: Core<'_>, action: String) -> Res<()> {
    crate::probe::emit("menu_choose", &[]);
    call_r(&app, move |a| a.menu_choose(&action)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn menu_dismiss(app: Core<'_>) -> Res<()> {
    crate::probe::emit("menu_dismiss", &[]);
    call(&app, |a| a.menu_dismiss()).await
}

// ------------------------------------------------------------------ preview

#[tauri::command(rename_all = "snake_case")]
async fn preview_get(app: Core<'_>) -> Res<PreviewPayload> {
    call_r(&app, |a| a.preview_get()).await
}

#[tauri::command(rename_all = "snake_case")]
async fn preview_decide(app: Core<'_>, request_id: String, decision: PreviewDecision, variant: String) -> Res<()> {
    call_r(&app, move |a| a.preview_decide(request_id, decision, variant)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn preview_set_always(app: Core<'_>, value: bool) -> Res<()> {
    call_r(&app, move |a| a.preview_set_always(value)).await
}

// ------------------------------------------------------------------ self-test (crates/selftest, not appcore)

#[tauri::command(rename_all = "snake_case")]
async fn selftest_run(st: State<'_, Arc<SelftestState>>) -> Res<selftest::ReportDto> {
    let st = Arc::clone(st.inner());
    // Each probe has a time limit, several run in a row: never on the UI thread.
    tauri::async_runtime::spawn_blocking(move || selftest::run(&st.env()).to_dto())
        .await
        .map_err(|_| IpcError::internal())
}

#[tauri::command(rename_all = "snake_case")]
async fn selftest_copy(host: State<'_, Arc<Host>>, text: String) -> Res<()> {
    use appcore::ports::HostActions;
    // Same cap as `popup_copy_text` (appcore).
    if text.len() > appcore::MAX_COPY_BYTES {
        return Err(IpcError::with_field("value_too_large", "text"));
    }
    let host = Arc::clone(host.inner());
    tauri::async_runtime::spawn_blocking(move || host.copy_text(&text))
        .await
        .map_err(|_| IpcError::internal())?
        .map_err(|_| IpcError::new("clipboard_failed"))
}

/// A page calls this once after it mounted. It is the only writer of "the UI rendered" (an error page
/// never mounts, so it never calls it); `Finished` of a page load is NOT used (wry fires it on failures too).
#[tauri::command(rename_all = "snake_case")]
async fn ui_ready(
    window: tauri::WebviewWindow,
    life: State<'_, Arc<crate::lifecycle::Lifecycle>>,
    wizard: State<'_, Arc<crate::lifecycle::WizardGate>>,
) -> Res<()> {
    life.mark_ui_ready();
    // First run: the wizard window opens only when its own page has rendered (no blank window) AND the
    // startup decided it is wanted (`WizardGate`: whichever comes second shows it, exactly once).
    if window.label() == crate::contract::WIZARD && wizard.page_ready() {
        crate::host::show_wizard_window(&window);
    }
    // Test probe (off unless the launch environment turned it on): which page said so. The label is the window's, not the page's.
    crate::probe::emit("ui_ready", &[("label", crate::probe::V::S(window.label()))]);
    Ok(())
}

// ------------------------------------------------------------------ region overlay (V6, glue: the window first, then appcore)

/// The user confirmed a rectangle (CSS pixels of the overlay viewport). `Host::finish_region` hides the
/// window and waits for it BEFORE anything is captured, maps the rectangle to physical pixels and hands it
/// to `App::region_selected`. Only the region window may call it (its capability file, and the label check).
#[tauri::command(rename_all = "snake_case")]
async fn region_done(
    window: tauri::WebviewWindow,
    host: State<'_, Arc<Host>>,
    core: Core<'_>,
    rect: shell::region::CssRect,
    viewport: shell::region::CssSize,
) -> Res<()> {
    finish_region(window, host, core, Some((rect, viewport))).await
}

/// Escape, a right click or focus loss: hide the overlay; nothing is captured.
#[tauri::command(rename_all = "snake_case")]
async fn region_cancel(window: tauri::WebviewWindow, host: State<'_, Arc<Host>>, core: Core<'_>) -> Res<()> {
    finish_region(window, host, core, None).await
}

async fn finish_region(
    window: tauri::WebviewWindow,
    host: State<'_, Arc<Host>>,
    core: Core<'_>,
    selection: Option<(shell::region::CssRect, shell::region::CssSize)>,
) -> Res<()> {
    if window.label() != crate::contract::REGION {
        return Err(IpcError::new("wrong_window"));
    }
    let host = Arc::clone(host.inner());
    let slot = Arc::clone(core.inner());
    // Waits for the UI thread (the hide), so never on the UI thread itself: the blocking pool.
    tauri::async_runtime::spawn_blocking(move || match slot.wait(CORE_WAIT) {
        Some(core) => host.finish_region(selection, &core),
        None => Err(IpcError::new("not_ready")),
    })
    .await
    .map_err(|_| IpcError::internal())?
}

/// The handler Tauri installs. Every command above, once; `contract.rs` checks the list.
pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        settings_load,
        settings_save,
        languages_list,
        hotkey_check,
        providers_status,
        provider_key_save,
        provider_key_test,
        provider_key_delete,
        openrouter_sign_in,
        capture_paused_get,
        capture_paused_set,
        alive_ping_preview,
        delete_everything,
        app_info,
        open_selftest,
        wizard_close,
        popup_get_context,
        popup_more,
        popup_follow_up,
        popup_stop,
        popup_retry,
        popup_set_language,
        popup_set_level,
        popup_attach_files,
        popup_remove_attachment,
        popup_get_sent_image,
        popup_copy_text,
        popup_open_link,
        popup_open_settings,
        popup_close,
        menu_choose,
        menu_dismiss,
        preview_get,
        preview_decide,
        preview_set_always,
        selftest_run,
        selftest_copy,
        ui_ready,
        region_done,
        region_cancel,
    ]
}
