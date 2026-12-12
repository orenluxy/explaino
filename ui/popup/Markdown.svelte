<script lang="ts">
  import { renderInto } from "./render";
  import type { LinkHandler } from "./render";
  let { text, onlink, final = true }: { text: string; onlink: LinkHandler; final?: boolean } = $props();
  // Svelte action: re-render the DOM tree of the answer when the text (or handler) changes. Text nodes only.
  function md(node: HTMLElement, p: { text: string; onlink: LinkHandler; final: boolean }) {
    let last = p;
    renderInto(node, p.text, p.onlink, p.final);
    return {
      update(n: { text: string; onlink: LinkHandler; final: boolean }) {
        if (n.text === last.text && n.onlink === last.onlink && n.final === last.final) return; // finished turns are not rebuilt
        last = n;
        renderInto(node, n.text, n.onlink, n.final);
      },
    };
  }
</script>

<div class="md" data-testid="md" use:md={{ text, onlink, final }}></div>

<style>
  .md :global(p) { margin-block: 0 var(--space-3); white-space: pre-line; overflow-wrap: anywhere; }
  .md :global(.chunk) { display: inline-block; max-inline-size: 100%; vertical-align: top; }
  .md :global(ul), .md :global(ol) { margin-block: 0 var(--space-3); padding-inline-start: var(--space-6); }
  .md :global(li) { margin-block-end: var(--space-1); overflow-wrap: anywhere; }
  .md :global(code) { padding-inline: var(--space-1); background-color: var(--color-surface); border-radius: var(--radius-sm); font-size: .92em; }
  .md :global(pre) { margin-block: 0 var(--space-3); padding: var(--space-3); overflow-x: auto; background-color: var(--color-surface); border-radius: var(--radius-sm); text-align: left; }
  .md :global(pre code) { padding: 0; background: transparent; }
  .md :global(.md-link) {
    font: inherit; color: var(--color-accent); background: transparent; border: 0; padding: 0; cursor: pointer;
    text-decoration: underline; text-underline-offset: 2px; text-align: start;
  }
  .md :global(.md-host) { color: var(--color-text-muted); font-size: .9em; unicode-bidi: isolate; }
  .md :global(:last-child) { margin-block-end: 0; }
</style>
