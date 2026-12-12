<script lang="ts">
  // Self-test screen: run the checks, show one row per check, copy the report text.
  // Logic (states, copy fallback, answer validation) is in logic.ts.
  import { onMount } from "svelte";
  import type { SelfTestIpc } from "./ipc";
  import { createSelfTest, type Clipboard, type ViewState } from "./logic";

  let {
    labels,
    ipc,
    clipboard = null,
    mock = false,
  }: { labels: Record<string, string>; ipc: SelfTestIpc; clipboard?: Clipboard | null; mock?: boolean } = $props();

  let view = $state<ViewState>({ phase: "idle", report: null, copy: "none" });
  // The controller is created once per mount; ipc and clipboard are fixed props for the life of the page.
  // svelte-ignore state_referenced_locally
  const controller = createSelfTest(ipc, clipboard, (s) => (view = s));

  const summaryText = $derived(
    view.report
      ? (labels.summary ?? "")
          .replace("{ok}", String(view.report.summary.ok))
          .replace("{fail}", String(view.report.summary.fail))
          .replace("{unknown}", String(view.report.summary.unknown))
      : "",
  );

  onMount(() => {
    void controller.run();
  });
</script>

<main class="glass shell" data-mock={mock ? "1" : "0"} data-phase={view.phase} data-copy={view.copy}>
  <h1>{labels.title}</h1>
  <p class="text-muted intro">{labels.intro}</p>

  <div class="actions">
    <button class="glass-button" type="button" id="run" disabled={view.phase === "running"} onclick={() => void controller.run()}>
      {view.phase === "running" ? labels.running : labels.run}
    </button>
    <button
      class="glass-button glass-button--primary"
      type="button"
      id="copy"
      disabled={!view.report || view.phase === "running"}
      onclick={() => void controller.copy()}
    >
      {labels.copy}
    </button>
  </div>

  <div class="status-line" role="status" aria-live="polite">
    {#if view.copy === "copied"}<span class="ok-text">{labels.copied}</span>{/if}
    {#if view.copy === "failed"}<span class="bad-text">{labels.copy_failed}</span>{/if}
    {#if view.phase === "error"}<span class="bad-text">{labels.error}</span>{/if}
  </div>

  {#if view.report}
    <p class="summary" id="summary">{summaryText}</p>
    <ul class="rows glass-card">
      {#each view.report.results as r (r.name)}
        <li class="row" data-name={r.name} data-status={r.status}>
          <span class="badge badge-{r.status}">{labels[`status_${r.status}`] ?? r.status}</span>
          <span class="check-name">{labels[r.name] ?? r.name}</span>
          <span class="detail text-muted"><bdi dir="ltr">{r.detail}</bdi></span>
        </li>
      {/each}
    </ul>
    <div class="raw-label" id="raw-label">{labels.report_label}</div>
    <textarea id="raw" class="glass-input raw" dir="ltr" readonly rows="10" aria-label={labels.report_label}>{view.report.text}</textarea>
  {/if}
</main>

<style>
  .shell {
    padding: var(--space-5);
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-height: 100vh;
    box-sizing: border-box;
  }
  h1 {
    margin: 0;
    font-size: var(--font-size-lg);
  }
  .intro {
    margin: 0;
    font-size: var(--font-size-sm);
  }
  .actions {
    display: flex;
    gap: var(--space-3);
    flex-wrap: wrap;
  }
  .status-line {
    min-height: 1.5em;
    font-size: var(--font-size-sm);
  }
  .ok-text {
    color: var(--color-ok);
  }
  .bad-text {
    color: var(--color-danger);
  }
  .summary {
    margin: 0;
    font-weight: 600;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: var(--space-2) var(--space-3);
  }
  .row {
    display: grid;
    grid-template-columns: 7em 1fr;
    column-gap: var(--space-3);
    padding: var(--space-2) 0;
    border-block-end: 1px solid var(--color-border);
  }
  .row:last-child {
    border-block-end: 0;
  }
  .detail {
    grid-column: 2;
    font-size: var(--font-size-sm);
    overflow-wrap: anywhere;
  }
  .badge {
    grid-row: 1 / span 2;
    align-self: start;
    font-size: var(--font-size-sm);
    font-weight: 600;
  }
  .badge-ok {
    color: var(--color-ok);
  }
  .badge-fail {
    color: var(--color-danger);
  }
  .badge-unknown {
    color: var(--color-warning);
  }
  .raw-label {
    font-size: var(--font-size-sm);
  }
  .raw {
    font-family: var(--font-mono);
    font-size: var(--font-size-sm);
    width: 100%;
    box-sizing: border-box;
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
</style>
