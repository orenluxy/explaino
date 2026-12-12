<script lang="ts">
  import type { Appearance, GlassMode, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t }: { draft: Settings; t: T } = $props();
  const themes: Appearance[] = ["light", "dark", "system"];
  const glasses: GlassMode[] = ["full", "reduced", "off"];
</script>

<section id="sec-appearance" class="se-section" aria-labelledby="h-appearance">
  <h2 id="h-appearance">{t("ap.title")}</h2>
  <fieldset class="se-field">
    <legend>{t("ap.theme")}</legend>
    <div class="se-choices">
      {#each themes as m (m)}
        <label class="se-choice"><input type="radio" name="appearance" value={m} bind:group={draft.appearance} /> {t(`ap.theme.${m}`)}</label>
      {/each}
    </div>
  </fieldset>
  <fieldset class="se-field">
    <legend>{t("ap.glass")}</legend>
    <p class="se-hint text-muted">{t("ap.glass.hint")}</p>
    <div class="se-choices">
      {#each glasses as g (g)}
        <label class="se-choice"><input type="radio" name="glass" value={g} bind:group={draft.glass} /> {t(`ap.glass.${g}`)}</label>
      {/each}
    </div>
  </fieldset>
</section>
