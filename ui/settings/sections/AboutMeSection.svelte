<script lang="ts">
  import { LIMITS, clampChars, countChars } from "../limits";
  import type { Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t }: { draft: Settings; t: T } = $props();
  const n = $derived(countChars(draft.about_me));
  const over = $derived(n - LIMITS.aboutMeChars);
  let cut = $state(false);
  // No `maxlength`: it would cut a long paste without a word. Cut here instead, by code points, and say so.
  function oninput(e: Event & { currentTarget: HTMLTextAreaElement }) {
    const r = clampChars(e.currentTarget.value, LIMITS.aboutMeChars);
    cut = r.cut;
    if (r.cut) { draft.about_me = r.text; e.currentTarget.value = r.text; }
  }
</script>

<section id="sec-aboutme" class="se-section" aria-labelledby="h-aboutme">
  <h2 id="h-aboutme">{t("am.title")}</h2>
  <p class="se-hint text-muted" data-testid="about-hint">{t("am.hint")}</p>
  <label class="se-label" for="about-me">{t("am.label")}</label>
    <textarea id="about-me" class="glass-input se-textarea" rows="5" dir="auto" {oninput}
            bind:value={draft.about_me} aria-invalid={over > 0 ? "true" : "false"} aria-describedby="about-me-count"></textarea>
  <p id="about-me-count" class="se-hint" class:se-msg--error={over > 0} class:text-muted={over <= 0}>
    {over > 0 ? t("am.over", { n: over }) : t("am.counter", { n, max: LIMITS.aboutMeChars })}
  </p>
  {#if cut}<p class="se-msg se-msg--warn" role="status" data-testid="about-cut">{t("am.cut", { max: LIMITS.aboutMeChars })}</p>{/if}
</section>
