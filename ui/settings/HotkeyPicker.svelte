<script lang="ts">
  import { captureHotkey, hotkeyParts, validateHotkeyText } from "./hotkey";
  import type { HotkeyReport } from "./types";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { id, label, hint, value, report, checking, failed, localConflict, t, onchange, onRetry }: {
    id: string; label: string; hint: string; value: string | null;
    report: HotkeyReport | null; checking: boolean; failed: boolean; localConflict: boolean;
    t: T; onchange: (v: string | null) => void; onRetry: () => void;
  } = $props();

  let recording = $state(false);
  let warn = $state("");

  function onkeydown(e: KeyboardEvent) {
    if (!recording) return;
    const r = captureHotkey(e);
    // Tab must keep working (focus moves on), so it is never swallowed; it just ends recording.
    if (e.code !== "Tab") { e.preventDefault(); e.stopPropagation(); }
    if (r.kind === "pending") return;
    if (r.kind === "cancel") { recording = false; warn = ""; return; }
    if (r.kind === "need_modifier") { warn = t("hk.need_modifier"); return; }
    if (r.kind === "reserved") { warn = t("hk.conflict.os_reserved"); return; }
    warn = "";
    recording = false;
    onchange(r.text);
  }

  const parts = $derived(hotkeyParts(value ?? ""));
  const textProblem = $derived(value ? validateHotkeyText(value) : null);
  const problems = $derived.by(() => {
    const out: string[] = [];
    if (textProblem) out.push(textProblem === "reserved" ? t("hk.conflict.os_reserved") : t(`hk.${textProblem}`));
    if (localConflict) out.push(t("hk.conflict.same_as_other_hotkey"));
    for (const c of report?.conflicts ?? []) {
      if (c.kind === "same_as_other_hotkey" && localConflict) continue;
      const key = `hk.conflict.${c.kind}`;
      out.push(["os_reserved", "in_use_by_other_app", "same_as_other_hotkey", "invalid"].includes(c.kind)
        ? t(key) : t("hk.conflict.other", { detail: c.detail ?? c.kind }));
    }
    return out;
  });
</script>

<div class="se-field se-hotkey">
  <span class="se-label" id={`${id}-label`}>{label}</span>
  <p class="se-hint text-muted">{hint}</p>
  <div class="se-hotkey-row">
    <span class="se-keycaps" dir="ltr" aria-labelledby={`${id}-label`} data-testid={`${id}-value`}>
      {#if parts.length === 0}<span class="text-muted se-none" dir="auto">{t("hk.none")}</span>
      {:else}{#each parts as p, i (i)}<kbd class="se-kbd">{p}</kbd>{/each}{/if}
    </span>
    <button type="button" class="glass-button" {id} aria-describedby={`${id}-status`}
            onkeydown={onkeydown} onblur={() => { recording = false; warn = ""; }}
            onclick={() => { recording = !recording; warn = ""; }}>
      {recording ? t("hk.recording") : value ? t("hk.change") : t("hk.set")}
    </button>
    {#if value}<button type="button" class="glass-button" onclick={() => onchange(null)}>{t("hk.clear")}</button>{/if}
  </div>
  <div id={`${id}-status`} class="se-status" aria-live="polite">
    {#if warn}<p class="se-msg se-msg--warn">{warn}</p>{/if}
    {#each problems as p (p)}<p class="se-msg se-msg--error">{p}</p>{/each}
    {#if failed}<p class="se-msg se-msg--error">{t("hk.check_failed")} <button type="button" class="glass-button" onclick={onRetry}>{t("hk.retry")}</button></p>{/if}
    {#if value && !problems.length && !failed}
      <p class="se-msg text-muted">{checking ? t("hk.checking") : t("hk.available")}</p>
    {/if}
  </div>
</div>
