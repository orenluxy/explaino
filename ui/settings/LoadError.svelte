<script lang="ts">
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { t, onRetry }: { t: T; onRetry: () => void } = $props();
</script>

<p class="strip strip--warning se-loaderr" role="alert">
  <span>{t("load.part_failed")}</span>
  <button type="button" class="glass-button" onclick={onRetry}>{t("load.retry")}</button>
</p>
