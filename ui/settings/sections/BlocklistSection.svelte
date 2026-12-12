<script lang="ts">
  import { DEFAULT_NEW_RULE_ACTION, addRule, guessKind, validateRules, type RuleProblem } from "../globs";
  import LoadError from "../LoadError.svelte";
  import { LIMITS } from "../limits";
  import Toggle from "../Toggle.svelte";
  import type { BlockAction, Settings } from "../types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, paused, onPause, failed, onRetry }: {
    draft: Settings; t: T; paused: boolean; onPause: (p: boolean) => void; failed: boolean; onRetry: () => void;
  } = $props();

  const actions: BlockAction[] = ["never", "ask_first", "allow"];
  let newPattern = $state("");
  let newAction = $state<BlockAction>(DEFAULT_NEW_RULE_ACTION);
  let touched = $state(false);
  let pauseLocal = $state(false);
  $effect(() => { pauseLocal = paused; });

  const rowProblems = $derived(validateRules(draft.block_rules));
  const addProblem = $derived(addRule(draft.block_rules, newPattern, newAction).problem);
  const problemText = (p: RuleProblem | "limit") => t(`bl.err.${p === "limit" ? "limit" : p}`, { max: p === "limit" ? LIMITS.blockRules : LIMITS.blockPatternChars });

  function add() {
    touched = true;
    if (addProblem) return;
    draft.block_rules = addRule(draft.block_rules, newPattern, newAction).rules;
    newPattern = "";
    touched = false;
  }
  function remove(i: number) { draft.block_rules.splice(i, 1); }
</script>

<section id="sec-blocklist" class="se-section" aria-labelledby="h-blocklist">
  <h2 id="h-blocklist">{t("bl.title")}</h2>
  <p class="se-hint text-muted">{t("bl.intro")}</p>

  {#if failed}<LoadError {t} {onRetry} />{/if}
  <Toggle id="bl-pause" label={t("bl.pause")} hint={t("bl.pause.hint")} bind:checked={pauseLocal} onchange={onPause} />

  <ul class="se-rules" aria-label={t("bl.title")}>
    {#each draft.block_rules as rule, i (i)}
      <li class="se-rule glass-card">
        <div class="se-rule-main">
          <input class="glass-input se-mono" dir="ltr" aria-label={t("bl.pattern")} maxlength={LIMITS.blockPatternChars}
                 bind:value={rule.pattern} onblur={() => (rule.pattern = rule.pattern.trim())} aria-invalid={rowProblems[i] ? "true" : "false"} />
          <span class="chip">{t(`bl.kind.${guessKind(rule.pattern)}`)}</span>
        </div>
        <select class="glass-input se-select" aria-label={t("bl.action")} bind:value={rule.action}>
          {#each actions as a (a)}<option value={a}>{t(`bl.action.${a}`)}</option>{/each}
        </select>
        <button type="button" class="glass-button glass-button--danger" onclick={() => remove(i)}>{t("bl.delete")}</button>
        {#if rowProblems[i]}<p class="se-msg se-msg--error se-rule-msg">{problemText(rowProblems[i]!)}</p>{/if}
      </li>
    {:else}
      <li class="text-muted">{t("bl.empty")}</li>
    {/each}
  </ul>
  <p class="se-hint text-muted">{t("bl.count", { n: draft.block_rules.length, max: LIMITS.blockRules })}</p>

  <div class="se-add glass-card">
    <label class="se-label" for="bl-new">{t("bl.pattern")}</label>
    <div class="se-add-row">
      <input id="bl-new" class="glass-input se-mono" dir="ltr" maxlength={LIMITS.blockPatternChars} placeholder={t("bl.pattern.placeholder")}
             bind:value={newPattern} aria-invalid={touched && addProblem ? "true" : "false"}
             onkeydown={(e) => { if (e.key === "Enter") { e.preventDefault(); add(); } }} />
      <select class="glass-input se-select" aria-label={t("bl.action")} bind:value={newAction}>
        {#each actions as a (a)}<option value={a}>{t(`bl.action.${a}`)}</option>{/each}
      </select>
      <button type="button" class="glass-button glass-button--primary" onclick={add}>{t("bl.add")}</button>
    </div>
    {#if touched && addProblem}<p class="se-msg se-msg--error">{problemText(addProblem)}</p>{/if}
  </div>
</section>
