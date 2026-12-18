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
  const configured = (id: ProviderId) => (id === "openrouter" ? find(id).signed_in : find(id).has_key);
  const optionText = (id: ProviderId) => (configured(id) ? `${t(`pv.name.${id}`)} (${t("pv.opt.configured")})` : t(`pv.name.${id}`));

  // Only the chosen provider's card is visible. It starts on the provider in use. This is a view choice, not a setting.
  // svelte-ignore state_referenced_locally
  let picked = $state<ProviderId>(draft.provider ?? "anthropic");
</script>

<section id="sec-providers" class="se-section" aria-labelledby="h-providers">
  <h2 id="h-providers">{t("pv.title")}</h2>
  <p class="se-hint text-muted">{t("pv.intro")}</p>

  {#if failed}<LoadError {t} onRetry={onRetry} />{/if}

  {#if picked !== "openrouter"}
    <button type="button" class="glass-button glass-button--primary se-quick" data-testid="pv-quick-openrouter" onclick={() => (picked = "openrouter")}>{t("pv.quick_signin")}</button>
  {/if}

  <label class="se-label" for="pv-pick">{t("pv.pick")}</label>
  <select id="pv-pick" class="glass-input se-select se-pick" data-testid="pv-pick" bind:value={picked}>
    <optgroup label={t("pv.group.key")}>
      {#each direct as id (id)}<option value={id}>{optionText(id)}</option>{/each}
    </optgroup>
    <optgroup label={t("pv.group.signin")}>
      <option value="openrouter">{optionText("openrouter")}</option>
    </optgroup>
  </select>

  <div class="se-cards se-cards--one">
    <!-- Every card stays mounted and only the chosen one is shown, so a key typed but not saved survives switching. -->
    {#each [...direct, "openrouter" as ProviderId] as id (id)}
      <div class="se-card-slot" hidden={id !== picked}>
        <ProviderCard provider={id} status={find(id)} confirmOn={draft.confirm_low_privacy} active={draft.provider === id}
          reenter={reenter.includes(id)} {t} onUse={() => (draft.provider = id)} {onChanged} />
      </div>
    {/each}
  </div>
</section>
