<script lang="ts">
  // Renders the text that will be sent. Plain text nodes only (no raw-html tag); masked runs become chips.
  // Direction-control characters in the page text are shown as visible markers and every run is its own bidi
  // isolate, so page text cannot reorder the chips around it.
  import { displayText, type RenderSeg } from "./logic";
  let { segments, kindLabel, chipText }: {
    segments: RenderSeg[];
    kindLabel: (mask: string) => string;
    chipText: (kind: string) => string;
  } = $props();
</script>

{#each segments as seg, i (i)}{#if seg.kind === "text"}<bdi class="t">{displayText(seg.text)}</bdi>{:else}<span class="chip masked" data-mask={seg.mask} role="img" aria-label={chipText(kindLabel(seg.mask))}><span aria-hidden="true">▒▒</span> {chipText(kindLabel(seg.mask))}</span>{/if}{/each}

<style>
  .t { white-space: pre-wrap; overflow-wrap: anywhere; unicode-bidi: isolate; }
  .masked {
    margin-inline: 2px;
    color: var(--color-warning);
    border-color: var(--color-warning);
    font-weight: 600;
    user-select: none;
    vertical-align: baseline;
  }
</style>
