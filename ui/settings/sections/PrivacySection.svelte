<script lang="ts">
  import { api } from "../ipc";
  import { canDelete as canDeleteFn, deleteErrorDetail, runDelete } from "../save-logic";
  import Toggle from "../Toggle.svelte";
  import type { HistoryMode, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, onDeleted, epoch, saving, onBeginDelete, onEndDelete }: {
    draft: Settings; t: T; onDeleted: () => void; epoch: number; saving: boolean; onBeginDelete: () => boolean; onEndDelete: () => void;
  } = $props();

  const modes: HistoryMode[] = ["off", "encrypted", "keep_nothing"];

  // Exact bytes of the daily alive ping, as the backend would send them.
  let ping = $state<string | null>(null);
  let pingFailed = $state(false);
  // Reloaded whenever `epoch` changes (after "delete everything" the random number is new).
  $effect(() => {
    void epoch;
    ping = null; pingFailed = false;
    api.alivePingPreview().then((p) => { ping = p; }, () => { pingFailed = true; });
  });

  let confirming = $state(false);
  let typed = $state("");
  let busy = $state(false);
  let result = $state<{ ok: boolean; text: string; detail?: string } | null>(null);
  const phrase = $derived(t("pr.delete.phrase"));
  const canDelete = $derived(canDeleteFn(typed, phrase, busy || saving));

  async function deleteAll() {
    // The Enter key and the button both end up here: a running save blocks both.
    if (!canDeleteFn(typed, phrase, busy || saving)) return;
    if (!onBeginDelete()) return;
    busy = true; result = null;
    const r = await runDelete({ typed, phrase, busy: false, del: () => api.deleteEverything() });
    onEndDelete();
    if (r.kind === "done") {
      confirming = false; typed = "";
      result = { ok: true, text: t("pr.delete.done") };
      onDeleted();
    } else if (r.kind === "error") {
      result = { ok: false, text: t("pr.delete.failed"), detail: deleteErrorDetail(r.error) };
    }
    busy = false;
  }
</script>

<section id="sec-privacy" class="se-section" aria-labelledby="h-privacy">
  <h2 id="h-privacy">{t("pr.title")}</h2>

  <fieldset class="se-field">
    <legend>{t("pr.history")}</legend>
    <div class="se-choices se-choices--col">
      {#each modes as m (m)}
        <label class="se-choice"><input type="radio" name="history" value={m} bind:group={draft.history_mode} /> {t(`pr.history.${m}`)}</label>
      {/each}
    </div>
  </fieldset>

  <Toggle id="pr-preview" label={t("pr.preview")} hint={t("pr.preview.hint")} bind:checked={draft.preview_before_send} />
  <Toggle id="pr-redaction" label={t("pr.redaction")} hint={t("pr.redaction.hint")} bind:checked={draft.redaction} />
  <Toggle id="pr-confirm" label={t("pr.confirm")} hint={t("pr.confirm.hint")} bind:checked={draft.confirm_low_privacy} />
  <Toggle id="pr-alive" label={t("pr.alive")} hint={t("pr.alive.hint")} bind:checked={draft.alive_ping} />

  <div class="se-disclosure glass-card" class:se-disclosure--off={!draft.alive_ping}>
    {#if draft.alive_ping}
      <p class="se-label">{t("pr.alive.bytes")}</p>
      <pre class="se-pre" dir="ltr" data-testid="alive-bytes">{ping ?? (pingFailed ? t("pr.alive.failed") : t("pr.alive.loading"))}</pre>
      <p class="se-hint text-muted">{t("pr.alive.what")}</p>
    {:else}
      <p class="se-label" data-testid="alive-off">{t("pr.alive.off")}</p>
    {/if}
  </div>

  <div class="se-danger glass-card">
    <h3>{t("pr.delete.title")}</h3>
    <p class="se-hint text-muted">{t("pr.delete.body")}</p>
    {#if !confirming}
      <button type="button" class="glass-button glass-button--danger" disabled={saving} onclick={() => { confirming = true; result = null; }}>{t("pr.delete.start")}</button>
    {:else}
      <label class="se-label" for="del-confirm">{t("pr.delete.type", { phrase })}</label>
      <input id="del-confirm" class="glass-input" autocomplete="off" spellcheck="false" bind:value={typed} dir="auto"
             onkeydown={(e) => { if (e.key === "Enter") { e.preventDefault(); void deleteAll(); } }} />
      <div class="se-actions">
        <button type="button" class="glass-button glass-button--danger" disabled={!canDelete} onclick={deleteAll}>{t("pr.delete.go")}</button>
        <button type="button" class="glass-button" onclick={() => { confirming = false; typed = ""; }}>{t("pr.delete.cancel")}</button>
      </div>
    {/if}
    <div aria-live="polite">
      {#if result}<p class="se-msg" class:se-msg--ok={result.ok} class:se-msg--error={!result.ok}>{result.text}{#if result.detail} <bdi dir="ltr" class="se-mono">{result.detail}</bdi>{/if}</p>{/if}
    </div>
  </div>
</section>
