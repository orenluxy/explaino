<script lang="ts">
  import type { MenuItem } from "./types";
  let {
    label, current, fallback = "", items, open = $bindable(false), onpick, testid, up = false,
  }: { up?: boolean; label: string; current: string; fallback?: string; items: MenuItem[]; open?: boolean; onpick: (id: string) => void; testid: string } = $props();
  const shown = $derived(items.find((i) => i.id === current)?.label ?? fallback);
</script>

<div class="menu">
  <button type="button" class="chip trigger" aria-haspopup="menu" aria-expanded={open} aria-label={label} title={label}
    data-testid={testid} onclick={() => (open = !open)}>
    <span class="cap">{label}</span><span class="val">{shown}</span><span aria-hidden="true">&#9662;</span>
  </button>
  {#if open}
    <ul class="list glass-card" class:up role="menu" aria-label={label} data-testid={testid + "-list"}>
      {#each items as it (it.id)}
        <li role="none">
          <button type="button" role="menuitemradio" aria-checked={it.id === current} class="item" title={it.hint ?? ""}
            data-id={it.id} onclick={() => { open = false; onpick(it.id); }}>
            <span class="tick" aria-hidden="true">{it.id === current ? "✓" : ""}</span>
            <span dir={it.dir ?? "auto"}>{it.label}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .menu { position: relative; }
  .trigger { cursor: pointer; font: inherit; font-size: var(--font-size-sm); background-color: transparent; }
  .cap { color: var(--color-text-muted); }
  .val { font-weight: 600; }
  .list {
    position: absolute; inset-block-start: calc(100% + var(--space-1)); inset-inline-start: 0; z-index: 20;
    margin: 0; padding: var(--space-1); list-style: none; min-inline-size: 160px; box-shadow: var(--glass-shadow);
  }
  .list.up { inset-block-start: auto; inset-block-end: calc(100% + var(--space-1)); }
  .item {
    display: flex; align-items: center; gap: var(--space-2); inline-size: 100%; box-sizing: border-box;
    padding-block: var(--space-2); padding-inline: var(--space-3); font: inherit; color: var(--color-text);
    background: transparent; border: 0; border-radius: var(--radius-sm); cursor: pointer; text-align: start;
  }
  .item:hover, .item:focus-visible { background-color: var(--color-surface); }
  .tick { inline-size: 1em; color: var(--color-accent); }
</style>
