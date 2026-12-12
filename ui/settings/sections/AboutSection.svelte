<script lang="ts">
  import LoadError from "../LoadError.svelte";
  import Toggle from "../Toggle.svelte";
  import { api } from "../ipc";
  import { formatDate } from "../i18n";
  import brand from "../../shared/brand.generated.json";
  import type { AppInfo, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, lang, info, failed, onRetry }: { draft: Settings; t: T; lang: "he" | "en"; info: AppInfo | null; failed: boolean; onRetry: () => void } = $props();
  const name = $derived(lang === "he" ? brand.display_he : brand.name);
  let openFailed = $state(false);
  async function openSelftest() {
    openFailed = false;
    try { await api.openSelftest(); } catch { openFailed = true; }
  }
</script>

<section id="sec-about" class="se-section" aria-labelledby="h-about">
  <h2 id="h-about">{t("ab.title")}</h2>
  {#if failed}<LoadError {t} {onRetry} />{/if}
  <p class="se-about-line">
    <strong>{name}</strong>
    {#if info}
      <span class="text-muted" dir="auto">{t("ab.version", { v: info.version })}{#if info.updated_date}, {t("ab.updated", { date: formatDate(info.updated_date, lang) })}{/if}</span>
    {/if}
  </p>
  {#if info?.updates_available}
    <p class="se-hint text-muted">{t("ab.updates")}</p>
    <Toggle id="ab-autoupdate" label={t("ab.autoupdate")} hint={t("ab.autoupdate.hint")} bind:checked={draft.auto_update} />
    {#if !draft.auto_update}<p class="se-hint text-muted" data-testid="autoupdate-off">{t("ab.autoupdate.off")}</p>{/if}
  {/if}
  <div class="se-field">
    <span class="se-label">{t("ab.selftest")}</span>
    <p class="se-hint text-muted">{t("ab.selftest.hint")}</p>
    <button type="button" class="glass-button" onclick={openSelftest}>{t("ab.selftest.open")}</button>
    {#if openFailed}<p class="se-msg se-msg--error">{t("pv.test.other")}</p>{/if}
  </div>
</section>
