<script lang="ts">
  let { title, mock = false }: { title: string; mock?: boolean } = $props();
</script>

<main data-mock={mock ? "1" : "0"}>
  <h1>{title}</h1>
</main>
