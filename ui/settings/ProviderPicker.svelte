<script lang="ts">
  // One dropdown and one visible provider card. Shared by the settings screen and the wizard.
  // Every card stays mounted and only the chosen one is shown, so a key typed but not saved survives switching.
  import ProviderCard from "./ProviderCard.svelte";
  import type { ProviderApi } from "./ipc";
  import type { ProviderId, ProviderStatus } from "./types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let {
    picked = $bindable(), direct, withSignIn = false, statuses, selectId, testId, confirmOn, activeId, reenter = [], t, api, onUse, onChanged,
  }: {
    picked: ProviderId; direct: ProviderId[]; withSignIn?: boolean; statuses: ProviderStatus[]; selectId: string; testId: string;
    confirmOn: boolean; activeId: ProviderId | null; reenter?: ProviderId[]; t: T; api?: ProviderApi;
    onUse: (id: ProviderId) => void; onChanged: (id: ProviderId) => void;
  } = $props();

  const find = (id: ProviderId): ProviderStatus => statuses.find((s) => s.provider === id) ?? { provider: id, has_key: false, signed_in: false };
  const configured = (id: ProviderId) => find(id).has_key || find(id).signed_in;
  const optionText = (id: ProviderId) => (configured(id) ? `${t(`pv.name.${id}`)} (${t("pv.opt.configured")})` : t(`pv.name.${id}`));
  const all = $derived<ProviderId[]>(withSignIn ? [...direct, "openrouter"] : direct);
</script>

<label class="se-label" for={selectId}>{t(withSignIn ? "pv.pick" : "wz.connect.pick")}</label>
<select id={selectId} class="glass-input se-select se-pick" data-testid={testId} bind:value={picked}>
  {#if withSignIn}
    <optgroup label={t("pv.group.key")}>
      {#each direct as id (id)}<option value={id}>{optionText(id)}</option>{/each}
    </optgroup>
    <optgroup label={t("pv.group.signin")}>
      <option value="openrouter">{optionText("openrouter")}</option>
    </optgroup>
  {:else}
    {#each direct as id (id)}<option value={id}>{optionText(id)}</option>{/each}
  {/if}
</select>

<div class="se-cards se-cards--one">
  {#each all as id (id)}
    <div class="se-card-slot" hidden={id !== picked}>
      <ProviderCard provider={id} status={find(id)} {confirmOn} active={activeId === id} reenter={reenter.includes(id)} {t} {api}
        onUse={() => onUse(id)} onChanged={() => onChanged(id)} />
    </div>
  {/each}
</div>
