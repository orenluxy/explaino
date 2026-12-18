<script lang="ts">
  import { onMount } from "svelte";
  import { applyAppearance, applyDir, applyGlass } from "../theme/theme";
  import HotkeyPicker from "../settings/HotkeyPicker.svelte";
  import ProviderCard from "../settings/ProviderCard.svelte";
  import { makeT, type Strings } from "../settings/i18n";
  import { guardedHotkeyCheck, emptySlot, type Slots } from "../settings/save-logic";
  import { sameHotkey } from "../settings/hotkey";
  import type { HotkeySlot, ProviderId, ProviderStatus } from "../settings/types";
  import { canFinishOf, canNextOf, createWizard, isConfigured, STEPS, type WizardState } from "./controller";
  import { api } from "./ipc";

  let { all, urlLang }: { all: { he: Strings; en: Strings }; urlLang: "he" | "en" | null } = $props();

  const ctl = createWizard(api);
  let v = $state<WizardState>(ctl.state());
  ctl.subscribe((s) => (v = s));

  // Language: the stored one (settings default is Hebrew); an explicit ?lang= wins. The picker texts come from the
  // settings strings, the wizard's own from wz.*; the wizard's win on a clash (`title`).
  const lang = $derived<"he" | "en">(urlLang ?? v.settings?.ui_language ?? "he");
  const t = $derived(makeT({ ...all[lang] }));

  $effect(() => {
    applyDir(lang === "he" ? "rtl" : "ltr", lang);
    document.title = all[lang].title ?? "";
  });
  $effect(() => {
    if (!v.settings) return;
    applyAppearance(v.settings.appearance);
    applyGlass(v.settings.glass);
  });
  onMount(() => { void ctl.load(); });

  // The key form is behind "I have a key" so the one-click route stays the obvious one.
  let showKey = $state(false);
  const direct: ProviderId[] = ["anthropic", "openai", "google", "deepseek"];
  // svelte-ignore state_referenced_locally
  let picked = $state<ProviderId>("anthropic");
  const find = (id: ProviderId): ProviderStatus => v.statuses.find((s) => s.provider === id) ?? { provider: id, has_key: false, signed_in: false };
  const optionText = (id: ProviderId) => (isConfigured(find(id)) ? `${t(`pv.name.${id}`)} (${t("pv.opt.configured")})` : t(`pv.name.${id}`));
  const connected = $derived(v.statuses.filter(isConfigured).map((s) => s.provider));

  // ---- hotkey checks (same debounce and stale-answer rule as the settings screen)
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
  function watch(slot: HotkeySlot, value: string | null, other: string | null) {
    if (!value) { seq[slot]++; slots[slot] = emptySlot(); return; }
    return runCheck(slot, value, other, 250);
  }
  $effect(() => { if (v.phase === "ready") return watch("main", v.hotkey || null, v.region); });
  $effect(() => { if (v.phase === "ready") return watch("region", v.region, v.hotkey || null); });
  const same = $derived(sameHotkey(v.hotkey, v.region));
  const retry = (slot: HotkeySlot) => {
    const val = slot === "main" ? v.hotkey : v.region;
    if (val) runCheck(slot, val, slot === "main" ? v.region : v.hotkey, 0);
  };

  const stepIndex = $derived(STEPS.indexOf(v.step));
  const isLast = $derived(v.step === "hotkeys");
</script>

<div class="wz-shell native">
  {#if v.phase === "loading"}
    <p class="se-center" role="status">{t("wz.loading")}</p>
  {:else if v.phase === "failed"}
    <div class="se-center" role="alert">
      <p class="se-msg--error">{t("wz.load_failed")}</p>
      <div class="se-actions">
        <button type="button" class="glass-button" onclick={() => void ctl.load()}>{t("wz.retry")}</button>
        <button type="button" class="glass-button" data-testid="wz-skip" onclick={() => void ctl.skip()}>{t("wz.skip")}</button>
      </div>
    </div>
  {:else if v.phase === "ready"}
    <header class="wz-top">
      <p class="se-hint text-muted" data-testid="wz-progress">{t("wz.progress", { n: stepIndex + 1, total: STEPS.length })}</p>
      <ol class="wz-dots" aria-label={t("wz.steps")}>
        {#each STEPS as st, i (st)}
          <li class="wz-dot" class:wz-dot--on={i <= stepIndex} aria-current={st === v.step ? "step" : undefined}>{t(`wz.step.${st}`)}</li>
        {/each}
      </ol>
    </header>

    <div class="wz-body" data-step={v.step}>
      {#if v.step === "welcome"}
        <h1>{t("wz.welcome.title")}</h1>
        <p>{t("wz.welcome.p1")}</p>
        <p>{t("wz.welcome.p2")}</p>
      {:else if v.step === "connect"}
        <h1>{t("wz.connect.title")}</h1>
        <p class="text-muted">{t("wz.connect.intro")}</p>

        {#if connected.length}
          <p class="strip strip--ok" role="status" data-testid="wz-connected">{t("wz.connect.done", { provider: connected.map((p) => t(`pv.name.${p}`)).join(", ") })}</p>
        {/if}

        <button type="button" class="glass-button glass-button--primary wz-big" data-testid="wz-signin" disabled={v.busy} onclick={() => void ctl.signIn()}>
          {v.busy ? t("wz.connect.signin.busy") : t("wz.connect.signin")}
        </button>
        <p class="se-hint text-muted">{t("wz.connect.signin.hint")}</p>
        {#if v.error === "signin"}<p class="se-msg se-msg--error" role="alert">{t("wz.connect.signin.failed")}</p>{/if}

        <p class="wz-or text-muted">{t("wz.connect.or")}</p>
        <button type="button" class="glass-button" data-testid="wz-havekey" aria-expanded={showKey} onclick={() => (showKey = !showKey)}>
          {showKey ? t("wz.connect.hidekey") : t("wz.connect.havekey")}
        </button>
        <!-- Every card stays mounted and only the chosen one is shown, so a key typed but not saved survives switching. -->
        <div class="wz-key" hidden={!showKey}>
          <label class="se-label" for="wz-pick">{t("wz.connect.pick")}</label>
          <select id="wz-pick" class="glass-input se-select se-pick" data-testid="wz-pick" bind:value={picked}>
            {#each direct as id (id)}<option value={id}>{optionText(id)}</option>{/each}
          </select>
          {#each direct as id (id)}
            <div class="se-card-slot" hidden={id !== picked}>
              <ProviderCard provider={id} status={find(id)} confirmOn={v.settings?.confirm_low_privacy ?? true} active={v.preferred === id}
                reenter={false} {t} {api} onUse={() => ctl.prefer(id)} onChanged={() => void ctl.refresh(id)} />
            </div>
          {/each}
        </div>
        {#if !connected.length}<p class="se-hint text-muted">{t("wz.connect.need")}</p>{/if}
      {:else}
        <h1>{t("wz.hotkeys.title")}</h1>
        <p class="text-muted">{t("wz.hotkeys.intro")}</p>
        <HotkeyPicker id="wz-hk-main" label={t("hk.main")} hint={t("hk.main.hint")} value={v.hotkey || null}
          report={slots.main.report} checking={slots.main.checking} failed={slots.main.failed} localConflict={same} {t}
          onchange={(x) => ctl.setHotkey(x)} onRetry={() => retry("main")} />
        <HotkeyPicker id="wz-hk-region" label={t("hk.region")} hint={t("hk.region.hint")} value={v.region}
          report={slots.region.report} checking={slots.region.checking} failed={slots.region.failed} localConflict={same} {t}
          onchange={(x) => ctl.setRegion(x)} onRetry={() => retry("region")} />
        {#if !v.hotkey}<p class="se-hint text-muted" data-testid="wz-need-hotkey">{t("wz.hotkeys.need")}</p>{/if}
        <p class="se-hint text-muted">{t("wz.hotkeys.later")}</p>
      {/if}
      {#if v.error === "save"}<p class="se-msg se-msg--error" role="alert">{t("wz.err.save")}</p>{/if}
      {#if v.error === "hotkey"}<p class="se-msg se-msg--error" role="alert">{t("wz.err.hotkey")}</p>{/if}
    </div>

    <footer class="wz-bar">
      <button type="button" class="glass-button" data-testid="wz-skip" disabled={v.busy} onclick={() => void ctl.skip()}>{t("wz.skip")}</button>
      <span class="wz-spacer"></span>
      {#if v.step !== "welcome"}
        <button type="button" class="glass-button" data-testid="wz-back" disabled={v.busy} onclick={() => ctl.back()}>{t("wz.back")}</button>
      {/if}
      {#if isLast}
        <button type="button" class="glass-button glass-button--primary" data-testid="wz-finish" disabled={!canFinishOf(v)} onclick={() => void ctl.finish()}>
          {v.busy ? t("wz.working") : t("wz.finish")}
        </button>
      {:else}
        <button type="button" class="glass-button glass-button--primary" data-testid="wz-next" disabled={!canNextOf(v)} onclick={() => ctl.next()}>{t("wz.next")}</button>
      {/if}
    </footer>
  {/if}
</div>
