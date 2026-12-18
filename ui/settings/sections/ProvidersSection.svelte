<script lang="ts">
  import LoadError from "../LoadError.svelte";
  import ProviderPicker from "../ProviderPicker.svelte";
  import type { ProviderId, ProviderStatus, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, statuses, reenter, onChanged, failed, onRetry }: {
    draft: Settings; t: T; statuses: ProviderStatus[]; reenter: ProviderId[]; onChanged: () => void; failed: boolean; onRetry: () => void;
  } = $props();

  // Order: direct keys by privacy rating (PLAN 20.2), DeepSeek last with its warning; OpenRouter is the second route.
  // Ratings come from privacy.ts (PLAN 6 / S3 data), not from this list.
  const direct: ProviderId[] = ["anthropic", "openai", "google", "deepseek"];
  // Only the chosen provider's card is visible. It starts on the provider in use. This is a view choice, not a setting.
  // svelte-ignore state_referenced_locally
  let picked = $state<ProviderId>(draft.provider ?? "openrouter");
</script>

<section id="sec-providers" class="se-section" aria-labelledby="h-providers">
  <h2 id="h-providers">{t("pv.title")}</h2>
  <p class="se-hint text-muted">{t("pv.intro")}</p>

  {#if failed}<LoadError {t} onRetry={onRetry} />{/if}

  {#if picked !== "openrouter"}
    <button type="button" class="glass-button glass-button--primary se-quick" data-testid="pv-quick-openrouter" onclick={() => (picked = "openrouter")}>{t("pv.quick_signin")}</button>
  {/if}

  <ProviderPicker bind:picked {direct} withSignIn {statuses} selectId="pv-pick" testId="pv-pick" confirmOn={draft.confirm_low_privacy}
    activeId={draft.provider} {reenter} {t} onUse={(id) => (draft.provider = id)} onChanged={() => onChanged()} />
</section>
