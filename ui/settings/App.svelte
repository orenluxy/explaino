<script lang="ts">
  import { onMount } from "svelte";
  import { applyAppearance, applyDir, applyGlass } from "../theme/theme";
  import { api } from "./ipc";
  import { droppedProviders, fieldKey } from "./errors";
  import { makeT, type Strings } from "./i18n";
  import { loadScreen, mayReloadOnShow, type Part } from "./load-logic";
  import { SECTIONS, keyTarget, sectionForReason, rememberSection, rememberedSection, type SectionId } from "./nav-logic";
  import {
    beginDelete, beginSave, blockingReasons, canRevert, canSave, describeSaveError, emptySlot, endDelete, endSave, guardedHotkeyCheck,
    initialOps, reconcileAfterSave, runSave, type Slots,
  } from "./save-logic";
  import AboutMeSection from "./sections/AboutMeSection.svelte";
  import AboutSection from "./sections/AboutSection.svelte";
  import AppearanceSection from "./sections/AppearanceSection.svelte";
  import BlocklistSection from "./sections/BlocklistSection.svelte";
  import ExplainSection from "./sections/ExplainSection.svelte";
  import HotkeysSection from "./sections/HotkeysSection.svelte";
  import PrivacySection from "./sections/PrivacySection.svelte";
  import ProvidersSection from "./sections/ProvidersSection.svelte";
  import type { AppInfo, HotkeySlot, LanguageEntry, LoadStatus, ProviderStatus, Settings } from "./types";

  let { all, urlLang }: { all: { he: Strings; en: Strings }; urlLang: "he" | "en" | null } = $props();

  let phase = $state<"loading" | "ready" | "failed">("loading");
  let failedParts = $state<Part[]>([]);
  let epoch = $state(0); // bumped after "delete everything": fresh cards, fresh alive-ping text
  // `draft` is what the user edits. `saved` is the last copy the backend accepted.
  let draft = $state<Settings>(undefined as unknown as Settings);
  let saved = $state("");
  let languages = $state<LanguageEntry[]>([]);
  let statuses = $state<ProviderStatus[]>([]);
  let info = $state<AppInfo | null>(null);
  let paused = $state(false);
  let loadStatus = $state<LoadStatus>("loaded");
  let dropped = $state<string[]>([]);
  let noticeOpen = $state<{ dropped: boolean; status: boolean }>({ dropped: true, status: true });
  // svelte-ignore state_referenced_locally
  let langPick = $state<"he" | "en" | null>(urlLang); // the URL language is only the starting value
  let saveState = $state<"idle" | "saving" | "saved">("idle");
  let saveError = $state("");
  let activeNav = $state<SectionId>(rememberedSection());
  // One section is visible at a time. Anything that points at a section calls this first.
  function goTo(id: SectionId) { activeNav = id; rememberSection(id); }
  function onNavKey(e: KeyboardEvent) {
    const next = keyTarget(activeNav, e.key, lang === "he");
    if (!next) return;
    e.preventDefault();
    goTo(next);
    queueMicrotask(() => document.getElementById(`tab-${next}`)?.focus());
  }

  const lang = $derived<"he" | "en">(langPick ?? draft?.ui_language ?? "he");
  const strings = $derived(all[lang]);
  const t = $derived(makeT(strings));

  const snapshot = () => JSON.stringify($state.snapshot(draft));
  const dirty = $derived(phase === "ready" && snapshot() !== saved);

  // ---- apply look and direction live (these are previews until saved)
  $effect(() => {
    applyDir(lang === "he" ? "rtl" : "ltr", lang);
    document.title = strings.title ?? "";
  });
  $effect(() => {
    if (phase !== "ready") return;
    applyAppearance(draft.appearance);
    applyGlass(draft.glass);
  });

  // ---- hotkey conflict reports from the backend (debounced, stale answers dropped)
  let slots = $state<Slots>({ main: emptySlot(), region: emptySlot() });
  const seq: Record<HotkeySlot, number> = { main: 0, region: 0 };
  function runCheck(slot: HotkeySlot, value: string, other: string | null, delay: number) {
    const id = ++seq[slot];
    slots[slot] = { value, report: null, checking: true, failed: false };
    const timer = setTimeout(() => {
      guardedHotkeyCheck(api.hotkeyCheck)(slot, value, other).then(
        (r) => { if (id === seq[slot]) slots[slot] = { value, report: r, checking: false, failed: false }; },
        () => { if (id === seq[slot]) slots[slot] = { value, report: null, checking: false, failed: true }; },
      );
    }, delay);
    return () => clearTimeout(timer);
  }
  function watchSlot(slot: HotkeySlot, value: string | null, other: string | null) {
    if (!value) { seq[slot]++; slots[slot] = emptySlot(); return; }
    return runCheck(slot, value, other, 250);
  }
  $effect(() => {
    if (phase !== "ready") return;
    return watchSlot("main", draft.hotkey, draft.region_hotkey);
  });
  $effect(() => {
    if (phase !== "ready") return;
    return watchSlot("region", draft.region_hotkey, draft.hotkey);
  });
  function retrySlot(slot: HotkeySlot) {
    const v = slot === "main" ? draft.hotkey : draft.region_hotkey;
    if (v) runCheck(slot, v, slot === "main" ? draft.region_hotkey : draft.hotkey, 0);
  }

  const reasons = $derived(phase === "ready" ? blockingReasons($state.snapshot(draft) as Settings, $state.snapshot(slots) as Slots, true) : ["not_ready"]);
  const blocking = $derived(reasons.length > 0);

  async function loadAll(onlyIfClean = false) {
    const sc = await loadScreen(api);
    // A reload on show must not overwrite what the user typed while it ran.
    if (onlyIfClean && !mayReloadOnShow({ phase, dirty, saving: ops.saving, deleting: ops.deleting })) return;
    draft = sc.loaded.settings;
    saved = JSON.stringify(sc.loaded.settings);
    languages = sc.languages; statuses = sc.statuses; paused = sc.paused; info = sc.info;
    failedParts = sc.failed;
    loadStatus = sc.loaded.status;
    dropped = sc.loaded.dropped_secret_fields;
    if (!onlyIfClean) noticeOpen = { dropped: true, status: true };
    ops.saveUnknown = false;
  }
  function start() {
    phase = "loading";
    loadAll().then(() => { phase = "ready"; }, () => { phase = "failed"; });
  }
  onMount(() => {
    start();
    // The window is reused (closing hides it). A load that failed while it was hidden is retried when it is shown
    // again, so the user never meets a stale error. The backend already waits for the core (CoreSlot).
    // A load that worked is read again on show when nothing is unsaved: the wizard (or another save) may have
    // changed the stored copy, and a later save must not write the stale one back.
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      if (phase === "failed") start();
      else if (mayReloadOnShow({ phase, dirty, saving: ops.saving, deleting: ops.deleting })) void loadAll(true).catch(() => undefined);
    };
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener("focus", onVisible);
    return () => {
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener("focus", onVisible);
    };
  });

  // Retry one part without touching the user's unsaved edits.
  async function retryPart(part: Part) {
    try {
      if (part === "languages") languages = await api.languagesList();
      else if (part === "providers") statuses = await api.providersStatus();
      else if (part === "paused") paused = await api.capturePausedGet();
      else info = await api.appInfo();
      failedParts = failedParts.filter((p) => p !== part);
    } catch { /* the line stays, the user can try again */ }
  }

  async function refreshStatuses() {
    try { statuses = await api.providersStatus(); } catch { /* keep the old list */ }
  }
  async function afterDelete() {
    try { await loadAll(); langPick = null; epoch++; } catch { phase = "failed"; }
  }
  async function setPaused(p: boolean) {
    const before = paused;
    paused = p;
    try { await api.capturePausedSet(p); } catch { paused = before; }
  }

  const fieldLabel = (raw: string) => {
    const k = `field.${fieldKey(raw)}`;
    return strings[k] ?? raw;
  };

  // Save and delete-everything never overlap; a stale save result is dropped (save-logic.ts).
  let ops = $state(initialOps());
  async function save() {
    const token = beginSave(ops);
    if (!token) return;
    saveState = "saving"; saveError = "";
    let settled = false;
    try {
      const snap = $state.snapshot(draft) as Settings;
      const out = await runSave({
        draft: snap, slots: $state.snapshot(slots) as Slots, saving: false, ready: phase === "ready",
        checkHotkey: api.hotkeyCheck, save: api.settingsSave,
      });
      const outcome = out.kind === "saved" ? "ok" : out.kind === "blocked" ? "blocked"
        : out.kind === "error" && describeSaveError(out.error).kind === "timeout" ? "timeout" : "error";
      const applies = endSave(ops, token, outcome);
      settled = true;
      if (!applies) return; // an older save, or one that finished after a delete: its result is dropped
      if (out.kind === "saved") {
        // Keep anything typed while the save ran; it stays "unsaved".
        const r = reconcileAfterSave($state.snapshot(draft) as Settings, snap, out.settings);
        if (JSON.stringify(r.draft) !== JSON.stringify($state.snapshot(draft))) draft = r.draft;
        saved = r.saved;
        saveState = "saved";
        setTimeout(() => { if (saveState === "saved") saveState = "idle"; }, 2500);
      } else if (out.kind === "blocked") {
        for (const k of ["main", "region"] as HotkeySlot[]) { const f = out.fresh[k]; if (f) slots[k] = f; }
        const where = out.reasons.map(sectionForReason).find((x) => x);
        if (where) goTo(where); // show the section that holds the problem
        saveError = out.reasons.includes("hotkey_failed") ? t("hk.check_failed") : t("bar.fix");
      } else if (out.kind === "error") {
        const v = describeSaveError(out.error);
        saveError = v.kind === "too_large" ? t("save.too_large", { field: fieldLabel(v.field) })
          : v.kind === "timeout" ? t("save.timeout") : t("save.failed");
      }
    } finally {
      if (!settled) endSave(ops, token, "error");
      if (token.seq === ops.saveSeq && saveState === "saving") saveState = "idle";
    }
  }
  // After a timeout the stored copy is unknown: read it back instead of guessing.
  async function reloadStored() {
    try { await loadAll(); saveError = ""; saveState = "idle"; } catch { saveError = t("load.failed"); }
  }
  function revert() {
    draft = JSON.parse(saved) as Settings;
    saveError = "";
  }

  const droppedInfo = $derived(droppedProviders(dropped));
  const navKeys: Record<SectionId, string> = {
    "sec-explain": "nav.explain", "sec-hotkeys": "nav.hotkeys", "sec-blocklist": "nav.blocklist", "sec-providers": "nav.providers",
    "sec-aboutme": "nav.aboutme", "sec-privacy": "nav.privacy", "sec-appearance": "nav.appearance", "sec-about": "nav.about",
  };
</script>

<div class="se-shell native">
  {#if phase === "loading"}
    <p class="se-center" role="status">{strings.loading}</p>
  {:else if phase === "failed"}
    <div class="se-center" role="alert"><p class="se-msg--error">{strings["load.failed"]}</p><button type="button" class="glass-button" onclick={start}>{strings["load.retry"]}</button></div>
  {:else}
    <header class="se-top">
      <h1>{t("title")}</h1>
      <div class="se-nav" role="tablist" aria-orientation="vertical" aria-label={t("nav.label")} tabindex="-1" onkeydown={onNavKey}>
        {#each SECTIONS as id (id)}
          <button type="button" role="tab" id={`tab-${id}`} class="se-nav-link" aria-controls={`page-${id}`}
                  aria-selected={activeNav === id} tabindex={activeNav === id ? 0 : -1}
                  onclick={() => goTo(id)}>{t(navKeys[id])}</button>
        {/each}
      </div>
    </header>

    <div class="se-scroll">
      {#if dropped.length && noticeOpen.dropped}
        <div class="strip strip--warning se-notice" role="alert" data-testid="dropped-notice">
          <div>
            <strong>{t("notice.dropped.title")}</strong>
            <p>{t("notice.dropped.body", { fields: dropped.join(", ") })}</p>
            {#if droppedInfo.providers.length}<p>{droppedInfo.providers.map((p) => t(`pv.name.${p}`)).join(", ")}</p>{/if}
          </div>
          <div class="se-actions">
            <button type="button" class="glass-button" data-testid="dropped-goto" onclick={() => goTo("sec-providers")}>{t("notice.goto_providers")}</button>
            <button type="button" class="glass-button" onclick={() => (noticeOpen.dropped = false)}>{t("notice.dismiss")}</button>
          </div>
        </div>
      {/if}
      {#if (loadStatus === "recovered_from_corrupt" || loadStatus === "from_newer_version") && noticeOpen.status}
        <div class="strip strip--warning se-notice" role="status">
          <p>{loadStatus === "recovered_from_corrupt" ? t("notice.corrupt") : t("notice.newer")}</p>
          <button type="button" class="glass-button" onclick={() => (noticeOpen.status = false)}>{t("notice.dismiss")}</button>
        </div>
      {/if}

      <div class="se-page" role="tabpanel" id="page-sec-explain" aria-labelledby="tab-sec-explain" hidden={activeNav !== "sec-explain"}>
        <ExplainSection bind:draft {languages} {t} onUiLanguage={() => (langPick = null)} failed={failedParts.includes("languages")} onRetry={() => retryPart("languages")} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-hotkeys" aria-labelledby="tab-sec-hotkeys" hidden={activeNav !== "sec-hotkeys"}>
        <HotkeysSection bind:draft {t} {slots} onRetry={retrySlot} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-blocklist" aria-labelledby="tab-sec-blocklist" hidden={activeNav !== "sec-blocklist"}>
        <BlocklistSection bind:draft {t} {paused} onPause={setPaused} failed={failedParts.includes("paused")} onRetry={() => retryPart("paused")} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-providers" aria-labelledby="tab-sec-providers" hidden={activeNav !== "sec-providers"}>
        {#key epoch}
          <ProvidersSection bind:draft {t} {statuses} reenter={droppedInfo.providers} onChanged={refreshStatuses} failed={failedParts.includes("providers")} onRetry={() => retryPart("providers")} />
        {/key}
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-aboutme" aria-labelledby="tab-sec-aboutme" hidden={activeNav !== "sec-aboutme"}>
        <AboutMeSection bind:draft {t} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-privacy" aria-labelledby="tab-sec-privacy" hidden={activeNav !== "sec-privacy"}>
        <PrivacySection bind:draft {t} onDeleted={afterDelete} {epoch} saving={ops.saving} onBeginDelete={() => beginDelete(ops)} onEndDelete={() => endDelete(ops)} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-appearance" aria-labelledby="tab-sec-appearance" hidden={activeNav !== "sec-appearance"}>
        <AppearanceSection bind:draft {t} />
      </div>
      <div class="se-page" role="tabpanel" id="page-sec-about" aria-labelledby="tab-sec-about" hidden={activeNav !== "sec-about"}>
        <AboutSection bind:draft {t} {lang} {info} failed={failedParts.includes("info")} onRetry={() => retryPart("info")} />
      </div>
    </div>

    <footer class="se-bar" aria-live="polite">
      <span class="se-bar-text" class:se-msg--error={!!saveError} data-testid="save-message">
        {#if saveError}{saveError}
        {:else if saveState === "saving"}{t("bar.saving")}
        {:else if ops.saveUnknown}{t("bar.unknown")}
        {:else if saveState === "saved" && !dirty}{t("bar.saved")}
        {:else if dirty && blocking}{t("bar.fix")}
        {:else if dirty}{t("bar.unsaved")}
        {:else}<span class="text-muted">{t("bar.clean")}</span>{/if}
      </span>
      {#if ops.saveUnknown}<button type="button" class="glass-button" onclick={reloadStored}>{t("bar.reload")}</button>{/if}
      <button type="button" class="glass-button" disabled={!canRevert(ops, dirty)} onclick={revert}>{t("bar.revert")}</button>
      <button type="button" class="glass-button glass-button--primary" data-testid="save" disabled={!canSave(ops, dirty, blocking)} onclick={save}>{t("bar.save")}</button>
    </footer>
  {/if}
</div>
