<script lang="ts">
  import LoadError from "../LoadError.svelte";
  import ProviderCard from "../ProviderCard.svelte";
  import type { ProviderId, ProviderStatus, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, statuses, reenter, onChanged, failed, onRetry }: {
    draft: Settings; t: T; statuses: ProviderStatus[]; reenter: ProviderId[]; onChanged: () => void; failed: boolean; onRetry: () => void;
  } = $props();

  // Order: direct keys by privacy rating (PLAN 20.2), DeepSeek last with its warning; OpenRouter is the second route.
  // Ratings come from privacy.ts (PLAN 6 / S3 data), not from this list.
  const direct: ProviderId[] = ["anthropic", "openai", "google", "deepseek"];
  const find = (id: ProviderId): ProviderStatus => statuses.find((s) => s.provider === id) ?? { provider: id, has_key: false, signed_in: false };
</script>

<section id="sec-providers" class="se-section" aria-labelledby="h-providers">
  <h2 id="h-providers">{t("pv.title")}</h2>
  <p class="se-hint text-muted">{t("pv.intro")}</p>

  {#if failed}<LoadError {t} onRetry={onRetry} />{/if}
  <h3 class="se-group">{t("pv.group.key")}</h3>
  <div class="se-cards">
    {#each direct as id (id)}
      <ProviderCard provider={id} status={find(id)} confirmOn={draft.confirm_low_privacy} active={draft.provider === id}
        reenter={reenter.includes(id)} {t} onUse={() => (draft.provider = id)} {onChanged} />
    {/each}
  </div>

  <h3 class="se-group">{t("pv.group.signin")}</h3>
  <div class="se-cards">
    <ProviderCard provider="openrouter" status={find("openrouter")} confirmOn={draft.confirm_low_privacy} active={draft.provider === "openrouter"}
      reenter={reenter.includes("openrouter")} {t} onUse={() => (draft.provider = "openrouter")} {onChanged} />
  </div>
</section>
