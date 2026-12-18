<script lang="ts">
  import { onMount } from "svelte";
  import { api as settingsApi, type ProviderApi } from "./ipc";
  import { cleanKey, looksLikeProviderKey, validateKey } from "./keys";
  import { privacyFor, warnKey } from "./privacy";
  import type { KeyTestResult, ProviderId, ProviderStatus } from "./types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  // `api` is injectable so the first-run wizard can hand in its own (smaller) set of commands.
  let { provider, status, confirmOn, active, reenter, t, onUse, onChanged, api = settingsApi }: {
    provider: ProviderId; status: ProviderStatus; confirmOn: boolean;
    active: boolean; reenter: boolean; t: T; onUse: () => void; onChanged: () => void; api?: ProviderApi;
  } = $props();
  const view = $derived(privacyFor(provider, status.tier));

  const isSignIn = $derived(provider === "openrouter");
  const hasAccess = $derived(isSignIn ? status.signed_in : status.has_key);
  // The key lives only in this variable until "save" or "test"; it is cleared right after save.
  let keyInput = $state("");
  let busy = $state<"" | "save" | "test" | "delete" | "signin">("");
  let msg = $state<{ kind: "ok" | "error" | "info"; text: string } | null>(null);
  let confirmDelete = $state(false);
  // Every card stays mounted, also while its window is hidden: a key typed but not saved must not wait there
  // in memory (and on screen) until the window is shown again.
  onMount(() => {
    const onHide = () => { if (document.visibilityState === "hidden") keyInput = ""; };
    document.addEventListener("visibilitychange", onHide);
    return () => document.removeEventListener("visibilitychange", onHide);
  });

  const problem = $derived(keyInput === "" ? null : validateKey(keyInput, provider));
  const shapeWarn = $derived(keyInput !== "" && !problem && !looksLikeProviderKey(provider, keyInput));

  async function save() {
    const p = validateKey(keyInput, provider);
    if (p) { msg = { kind: "error", text: t(`pv.key.err.${p}`) }; return; }
    busy = "save"; msg = null;
    try {
      await api.providerKeySave(provider, cleanKey(keyInput));
      keyInput = "";
      msg = { kind: "ok", text: t("pv.key.just_saved") };
      onChanged();
    } catch {
      keyInput = ""; // a failed save must not leave the key sitting in the box
      msg = { kind: "error", text: t("pv.key.err.save") };
    } finally { busy = ""; }
  }
  async function test() {
    const typed = keyInput === "" ? null : keyInput;
    if (typed !== null) {
      const p = validateKey(typed, provider);
      if (p) { msg = { kind: "error", text: t(`pv.key.err.${p}`) }; return; }
    }
    busy = "test"; msg = { kind: "info", text: t("pv.key.testing") };
    try {
      const r: KeyTestResult = await api.providerKeyTest(provider, typed === null ? null : cleanKey(typed));
      msg = r.ok ? { kind: "ok", text: t("pv.test.ok") } : { kind: "error", text: t(`pv.test.${r.error}`) };
    } catch {
      msg = { kind: "error", text: t("pv.test.other") };
    } finally { busy = ""; }
  }
  async function remove() {
    busy = "delete"; confirmDelete = false;
    try {
      await api.providerKeyDelete(provider);
      msg = { kind: "info", text: t("pv.key.deleted") };
      onChanged();
    } catch {
      msg = { kind: "error", text: t("pv.key.err.save") };
    } finally { busy = ""; }
  }
  async function signIn() {
    busy = "signin"; msg = null;
    try {
      await api.openrouterSignIn();
      // No message of its own: the signed-in line below already says "connected" once the status is read again.
      msg = null;
      onChanged();
    } catch {
      msg = { kind: "error", text: t("pv.signin.failed") };
    } finally { busy = ""; }
  }
</script>

<article class="se-provider glass-card" class:se-provider--low={view.rating === "low"} data-provider={provider} data-rating={view.rating} aria-labelledby={`pv-${provider}-name`}>
  <header class="se-provider-head">
    <h3 id={`pv-${provider}-name`}>{t(`pv.name.${provider}`)}</h3>
    <span class="chip" class:chip--active={active}>{active ? t("pv.in_use") : t("pv.rating", { rating: t(`privacy.rating.${view.rating}`) })}</span>
  </header>
  <p class="se-hint se-trains" data-testid={`trains-${provider}`}>{t("pv.trains", { value: t(`privacy.trains.${view.trains}`) })}</p>
  <p class="se-hint text-muted">{t(`pv.note.${provider}`)}</p>
  {#if view.warn}<p class="strip strip--warning" role="note" data-testid={`warn-${provider}`}>{t(warnKey(confirmOn))}</p>{/if}
  {#if reenter && !hasAccess}<p class="strip strip--danger" role="note">{t("notice.dropped.card")}</p>{/if}

  {#if isSignIn}
    {#if status.signed_in}
      <p class="se-msg se-msg--ok">{t("pv.signin.done")}</p>
    {:else}
      <p class="se-hint text-muted">{t("pv.signin.hint")}</p>
    {/if}
    <div class="se-actions">
      {#if !status.signed_in}
        <button type="button" class="glass-button glass-button--primary" disabled={busy !== ""} onclick={signIn}>{t("pv.signin")}</button>
      {:else}
        <button type="button" class="glass-button glass-button--danger" disabled={busy !== ""} onclick={remove}>{t("pv.signout")}</button>
      {/if}
    </div>
  {:else}
    <label class="se-label" for={`pv-${provider}-key`}>{t("pv.key.label")}</label>
    <input id={`pv-${provider}-key`} class="glass-input se-mono" type="password" dir="ltr" autocomplete="off" autocapitalize="off"
           spellcheck="false" placeholder={t("pv.key.placeholder")} bind:value={keyInput}
           aria-invalid={problem ? "true" : "false"} aria-describedby={`pv-${provider}-msg`} />
    <p class="se-hint text-muted">{hasAccess ? t("pv.key.saved") : t("pv.key.none")}</p>
    <div class="se-actions">
      <button type="button" class="glass-button glass-button--primary" disabled={busy !== "" || keyInput === ""} onclick={save}>{t("pv.key.save")}</button>
      <button type="button" class="glass-button" disabled={busy !== "" || (keyInput === "" && !hasAccess)} onclick={test}>{t("pv.key.test")}</button>
      {#if hasAccess && !confirmDelete}
        <button type="button" class="glass-button glass-button--danger" disabled={busy !== ""} onclick={() => (confirmDelete = true)}>{t("pv.key.delete")}</button>
      {:else if hasAccess}
        <button type="button" class="glass-button glass-button--danger" onclick={remove}>{t("pv.key.delete_confirm")}</button>
        <button type="button" class="glass-button" onclick={() => (confirmDelete = false)}>{t("pv.key.cancel")}</button>
      {/if}
    </div>
    {#if problem}<p class="se-msg se-msg--error">{t(`pv.key.err.${problem}`)}</p>{/if}
    {#if shapeWarn}<p class="se-msg se-msg--warn">{t("pv.key.hint_shape", { provider: t(`pv.name.${provider}`) })}</p>{/if}
  {/if}
  <div id={`pv-${provider}-msg`} aria-live="polite">
    {#if msg}<p class="se-msg" class:se-msg--ok={msg.kind === "ok"} class:se-msg--error={msg.kind === "error"}>{msg.text}</p>{/if}
  </div>
  {#if hasAccess && !active}
    <button type="button" class="glass-button se-use" onclick={onUse}>{t("pv.use")}</button>
  {/if}
</article>
