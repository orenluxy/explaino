<script lang="ts">
  import LoadError from "../LoadError.svelte";
  import type { LanguageEntry, Level, Settings, Stage } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), languages, t, onUiLanguage, failed, onRetry }: {
    draft: Settings; languages: LanguageEntry[]; t: T; onUiLanguage: () => void; failed: boolean; onRetry: () => void;
  } = $props();

  const levels: Level[] = ["grade1", "highschool", "university", "professional"];
  const depths: Stage[] = ["one", "more", "full"];
  const mode = $derived(typeof draft.language_mode === "object" ? "always" : draft.language_mode);
  const always = $derived(typeof draft.language_mode === "object" ? draft.language_mode.always : "");
  let lastCode = $state("he");
  $effect(() => { if (always) lastCode = always; else if (lastCode === "he" && languages[0]) lastCode = languages[0].code; });

  function setMode(m: "always" | "same_as_text" | "ask_each_time") {
    draft.language_mode = m === "always" ? { always: lastCode } : m;
  }
  function setCode(code: string) {
    draft.language_mode = { always: code };
  }
</script>

<section id="sec-explain" class="se-section" aria-labelledby="h-explain">
  <h2 id="h-explain">{t("explain.title")}</h2>
  {#if failed}<LoadError {t} {onRetry} />{/if}

  <fieldset class="se-field">
    <legend>{t("explain.ui_language")}</legend>
    <p class="se-hint text-muted">{t("explain.ui_language.hint")}</p>
    <div class="se-choices">
      <label class="se-choice"><input type="radio" name="ui_language" value="he" bind:group={draft.ui_language} onchange={onUiLanguage} /> עברית</label>
      <label class="se-choice"><input type="radio" name="ui_language" value="en" bind:group={draft.ui_language} onchange={onUiLanguage} /> English</label>
    </div>
  </fieldset>

  <fieldset class="se-field">
    <legend>{t("explain.language")}</legend>
    <p class="se-hint text-muted">{t("explain.language.hint")}</p>
    <div class="se-choices se-choices--col">
      <label class="se-choice">
        <input type="radio" name="lang_mode" checked={mode === "always"} onchange={() => setMode("always")} />
        {t("explain.mode.always")}
        <select class="glass-input se-select" aria-label={t("explain.mode.pick")} disabled={mode !== "always"} value={lastCode}
                onchange={(e) => setCode(e.currentTarget.value)}>
          {#each languages as l (l.code)}
            <option value={l.code}>{l.native_name} ({l.english_name})</option>
          {/each}
        </select>
      </label>
      <label class="se-choice"><input type="radio" name="lang_mode" checked={mode === "same_as_text"} onchange={() => setMode("same_as_text")} /> {t("explain.mode.same")}</label>
      <label class="se-choice"><input type="radio" name="lang_mode" checked={mode === "ask_each_time"} onchange={() => setMode("ask_each_time")} /> {t("explain.mode.ask")}</label>
    </div>
  </fieldset>

  <fieldset class="se-field">
    <legend>{t("explain.level")}</legend>
    <p class="se-hint text-muted">{t("explain.level.hint")}</p>
    <div class="se-choices">
      {#each levels as l (l)}
        <label class="se-choice" title={l === "grade1" ? t("level.grade1.tip") : undefined}>
          <input type="radio" name="level" value={l} bind:group={draft.level} />
          {t(`level.${l}`)}{#if l === "grade1"} <span class="text-muted">({t("level.grade1.tip")})</span>{/if}
        </label>
      {/each}
    </div>
  </fieldset>

  <fieldset class="se-field">
    <legend>{t("explain.depth")}</legend>
    <p class="se-hint text-muted">{t("explain.depth.hint")}</p>
    <div class="se-choices">
      {#each depths as d (d)}
        <label class="se-choice"><input type="radio" name="depth" value={d} bind:group={draft.depth_start} /> {t(`depth.${d}`)}</label>
      {/each}
    </div>
  </fieldset>
</section>
