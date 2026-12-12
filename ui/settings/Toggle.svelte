<script lang="ts">
  // A labelled on/off switch built on a native checkbox (keyboard and screen readers just work).
  let { checked = $bindable(), label, hint = "", onchange, id }: {
    checked: boolean; label: string; hint?: string; onchange?: (v: boolean) => void; id: string;
  } = $props();
</script>

<div class="se-toggle">
  <input type="checkbox" {id} role="switch" bind:checked aria-describedby={hint ? `${id}-hint` : undefined}
         onchange={(e) => onchange?.(e.currentTarget.checked)} />
  <label for={id}>{label}</label>
  {#if hint}<p class="se-hint text-muted" id={`${id}-hint`}>{hint}</p>{/if}
</div>
