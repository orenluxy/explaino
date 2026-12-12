<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Backend } from "../mock/backend";
  import { getPayload, onShow, type PreviewPayload } from "./ipc";
  import { createController } from "./controller";
  import { countMasked, displayText, effectiveVariant, fill, fillParts, formatBytes, knownOr, normalizeSegments, showsLowWarning, trapTab, type Part } from "./logic";
  import SegmentedText from "./SegmentedText.svelte";

  type S = Record<string, string>;
  let { backend, strings, onAppearance }: {
    backend: Backend;
    strings: S;
    onAppearance?: (a: NonNullable<PreviewPayload["appearance"]>) => void;
  } = $props();

  // svelte-ignore state_referenced_locally (the backend prop is fixed for the life of the window)
  const ctl = createController({ backend, onChange: () => { v = ctl.view(); } });
  let v = $state(ctl.view());
  let loadError = $state(false);
  let lightbox = $state(false);
  let root: HTMLElement | undefined = $state();
  let lightboxEl: HTMLElement | undefined = $state();
  let enlargeBtn: HTMLButtonElement | undefined = $state();
  let heading: HTMLElement | undefined = $state();

  const t = (k: string): string => strings[k] ?? k;
  const payload = $derived(v.payload);
  const segments = $derived(payload ? normalizeSegments(payload.segments) : []);
  const maskedCount = $derived(countMasked(segments));
  const variant = $derived(payload ? effectiveVariant(payload) : "preview");
  const rating = $derived(payload?.provider.rating ?? "unknown");
  const ratingKey = $derived(knownOr(rating, ["high", "medium_high", "medium", "low", "unknown"] as const, "unknown"));
  const img = $derived(payload?.image ?? null);
  const showImg = $derived(img !== null && (v.imageState === "pending" || v.imageState === "loaded"));
  const sendLabel = $derived(variant === "confirm_once" ? t("send_confirm") : t("send"));

  // A swap moves focus to the heading (never to Send) and closes the enlarged image.
  $effect(() => {
    void v.focusToken;
    lightbox = false;
    void tick().then(() => heading?.focus());
  });

  function applyPayload(p: PreviewPayload): void {
    if (p.appearance) onAppearance?.(p.appearance);
    ctl.show(p);
  }

  onMount(() => {
    let off: (() => void) | undefined;
    getPayload(backend).then(applyPayload, () => (loadError = true));
    onShow(backend, applyPayload).then((u) => (off = u), () => {});
    return () => off?.();
  });

  function closeLightbox(): void {
    lightbox = false;
    void tick().then(() => enlargeBtn?.focus());
  }
  async function openLightbox(): Promise<void> {
    if (v.imageState !== "loaded") return;
    lightbox = true;
    await tick();
    lightboxEl?.querySelector<HTMLElement>("button")?.focus();
  }

  function focusables(scope: HTMLElement | undefined): HTMLElement[] {
    if (!scope) return [];
    return Array.from(scope.querySelectorAll<HTMLElement>('button, input, [tabindex="0"]'))
      .filter((el) => !(el as HTMLButtonElement).disabled && el.offsetParent !== null);
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === "Tab") {
      const list = focusables(lightbox ? lightboxEl : root);
      const idx = list.indexOf(document.activeElement as HTMLElement);
      const next = trapTab(list.length, idx, e.shiftKey);
      if (next !== null) { e.preventDefault(); list[next]?.focus(); }
      return;
    }
    const target = e.target as HTMLElement | null;
    const a = ctl.keydown(e, { targetTag: target?.tagName ?? "", editable: target?.isContentEditable === true, lightboxOpen: lightbox });
    if (a === null) return;
    e.preventDefault();
    if (a === "send") void ctl.send();
    else if (a === "cancel") void ctl.cancel();
    else closeLightbox();
  }
  const onKeyup = (e: KeyboardEvent): void => ctl.keyup(e.key);

  const maskLabel = (m: string): string => t(`mask_${m}`);
  const chipText = (kind: string): string => fill(t("mask_chip"), { kind });
  const dt = displayText;
  const parts = (key: string, vars: Record<string, string | number>, ltrKeys: string[] = []): Part[] => fillParts(t(key), vars, ltrKeys);
  const ATT_KINDS = ["image", "pdf"] as const;
  const ATT_ORIGINS = ["screenshot", "region", "file", "clipboard"] as const;
</script>

{#snippet rich(ps: Part[])}{#each ps as p, i (i)}{#if p.ltr}<bdi dir="ltr">{p.text}</bdi>{:else}{p.text}{/if}{/each}{/snippet}

<svelte:window onkeydown={onKeydown} onkeyup={onKeyup} />

<main class="glass shell" bind:this={root} aria-busy={v.busy || (!payload && !loadError)}>
  {#if loadError}
    <p class="state" role="alert">{t("error_load")}</p>
  {:else if !payload}
    <p class="state" role="status">{t("loading")}</p>
  {:else}
    <header>
      <h1 tabindex="-1" bind:this={heading}>{variant === "confirm_once" ? t("heading_confirm") : t("heading_preview")}</h1>
      <p class="lead text-muted">
        {variant === "confirm_once" ? fill(t("lead_confirm"), { provider: dt(payload.provider.name) }) : t("lead_preview")}
      </p>
    </header>

    <div class="body">
      <section class="glass-card" aria-labelledby="h-text">
        <h2 id="h-text">{t("section_text")}</h2>
        {#if segments.length === 0}
          <p class="text-muted">{t("text_empty")}</p>
        {:else}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrollable text box must be keyboard reachable) -->
          <div class="sent-text auto-dir" tabindex="0" role="region" aria-label={t("text_region_label")}>
            <SegmentedText {segments} kindLabel={maskLabel} {chipText} />
          </div>
          <p class="note text-muted">{#if maskedCount > 0}{@render rich(parts("mask_note", { count: maskedCount }, ["count"]))}{:else}{t("mask_note_none")}{/if}</p>
        {/if}
      </section>

      <section class="glass-card" aria-labelledby="h-image">
        <h2 id="h-image">{t("section_image")}</h2>
        {#if img}
          {#if showImg}
            <!-- keyed by request: a new request with the same bytes still gets a fresh <img> and a fresh load event -->
            {#key payload.request_id}
              <button class="thumb" type="button" bind:this={enlargeBtn} onclick={openLightbox} aria-haspopup="dialog">
                <img src={img.src} alt={img.origin === "region" ? t("image_alt_region") : t("image_alt_screenshot")}
                  onload={() => ctl.imageLoaded()} onerror={() => ctl.imageError()} />
                <span class="zoom-hint">{t("image_enlarge")}</span>
              </button>
            {/key}
            <p class="note">
              <strong>{img.origin === "region" ? t("image_region") : t("image_screenshot")}</strong>
              <span class="text-muted"> · {@render rich(parts("image_size", { dims: `${img.width}×${img.height}`, size: formatBytes(img.bytes_len) }, ["dims", "size"]))}</span>
            </p>
            {#if img.masked_areas > 0}<p class="note text-muted">{@render rich(parts("image_areas", { count: img.masked_areas }, ["count"]))}</p>{/if}
          {:else}
            <p class="imgfail" role="alert" data-state={v.imageState}>
              <strong>{t("image_failed_title")}</strong>
              {v.imageState === "refused" ? t("image_refused") : t("image_failed")}
            </p>
          {/if}
        {:else}
          <p class="text-muted">{t("image_none")}</p>
        {/if}
      </section>

      <section class="glass-card" aria-labelledby="h-det">
        <h2 id="h-det">{t("section_details")}</h2>
        <dl>
          <dt>{t("detail_window")}</dt><dd><bdi>{dt(payload.window_title) || t("detail_none")}</bdi></dd>
          <dt>{t("detail_process")}</dt><dd><bdi>{dt(payload.process_name) || t("detail_none")}</bdi></dd>
          <dt>{t("detail_url")}</dt><dd>{#if payload.url}<bdi class="url">{dt(payload.url)}</bdi>{:else}{t("detail_none")}{/if}</dd>
        </dl>
      </section>

      <section class="glass-card" aria-labelledby="h-att">
        <h2 id="h-att">{t("section_attachments")}</h2>
        {#if payload.attachments.length === 0}
          <p class="text-muted">{t("attach_none")}</p>
        {:else}
          <ul class="files">
            {#each payload.attachments as a, i (i)}
              {@const kind = knownOr(a.kind, ATT_KINDS, "other")}
              {@const origin = knownOr(a.origin, ATT_ORIGINS, "other")}
              <li>
                <bdi>{dt(a.name || t(`attach_${kind}`))}</bdi>
                <span class="text-muted"> · {t(`attach_${kind}`)} · {t(`origin_${origin}`)} · <bdi dir="ltr">{formatBytes(a.bytes_len)}</bdi></span>
              </li>
            {/each}
          </ul>
        {/if}
      </section>

      <section class="glass-card provider" class:low={showsLowWarning(rating)} aria-labelledby="h-prov">
        <h2 id="h-prov">{t("section_provider")}</h2>
        <p><strong><bdi>{fill(t("provider_name"), { name: dt(payload.provider.name) })}</bdi></strong>
          <span class="chip rating" data-rating={ratingKey}>{t(`rating_${ratingKey}`)}</span></p>
        <p class="note text-muted">{t(`why_${ratingKey}`)}</p>
      </section>
    </div>

    <footer>
      <label class="always">
        <input type="checkbox" checked={v.always} onchange={(e) => ctl.setAlways(e.currentTarget.checked)} disabled={v.busy} />
        <span>{t("always_label")}<small class="text-muted">{t("always_hint")}</small></span>
      </label>
      <p class="live" aria-live="polite">{v.busy ? t("sending") : ""}</p>
      {#if v.error}<p class="err" role="alert">{v.error === "save" ? t("error_save") : t("error_send")}</p>{/if}
      <div class="actions">
        <span class="keys text-muted" aria-hidden="true">{t("keys_hint")}</span>
        <button class="glass-button" type="button" onclick={() => ctl.cancel()} disabled={!v.canCancel}>{t("cancel")}</button>
        <button class="glass-button glass-button--primary" type="button" data-primary onclick={() => ctl.send()} disabled={!v.canSend}>
          {v.busy ? t("sending") : sendLabel}
        </button>
      </div>
    </footer>

    {#if lightbox && img && showImg}
      <div class="backdrop" role="presentation" onclick={closeLightbox}>
        <div class="lightbox glass-card" role="dialog" aria-modal="true" aria-label={t("lightbox_label")} bind:this={lightboxEl}
          onclick={(e) => e.stopPropagation()} onkeydown={() => {}} tabindex="-1">
          <button class="glass-button close" type="button" onclick={closeLightbox}>{t("lightbox_close")}</button>
          <img src={img.src} alt={img.origin === "region" ? t("image_alt_region") : t("image_alt_screenshot")} />
        </div>
      </div>
    {/if}
  {/if}
</main>

<style>
  .shell { box-sizing: border-box; display: flex; flex-direction: column; block-size: 100vh; border-radius: 0; margin: 0; }
  header { padding-block: var(--space-4) var(--space-2); padding-inline: var(--space-5); }
  h1 { margin: 0; font-size: var(--font-size-lg); overflow-wrap: anywhere; }
  h1:focus { outline: none; }
  li, strong, bdi, dd, p, label { overflow-wrap: anywhere; }
  .live { margin: 0; min-block-size: 0; font-size: var(--font-size-sm); color: var(--color-text-muted); }
  .imgfail { margin: 0; padding: var(--space-3); border: 1px solid var(--color-danger); border-radius: var(--radius-sm); color: var(--color-danger); }
  .imgfail strong { display: block; }
  h2 { margin: 0 0 var(--space-2); font-size: var(--font-size-md); }
  .lead { margin: var(--space-1) 0 0; }
  .body { flex: 1; overflow: auto; padding-block: var(--space-2); padding-inline: var(--space-5); display: grid; gap: var(--space-3); align-content: start; }
  section p { margin-block: var(--space-1); }
  .note { font-size: var(--font-size-sm); }
  .state { margin: auto; padding: var(--space-6); }
  .sent-text {
    max-block-size: 11em; overflow: auto; user-select: text; cursor: text;
    padding: var(--space-2) var(--space-3); border-radius: var(--radius-sm);
    border: 1px solid var(--color-border); background: var(--color-surface);
    line-height: var(--line-height);
  }
  .thumb { all: unset; box-sizing: border-box; display: block; inline-size: min(100%, 440px); position: relative; cursor: zoom-in; border-radius: var(--radius-sm); overflow: hidden; border: 1px solid var(--color-border); max-inline-size: 100%; }
  .thumb:focus-visible { outline: var(--focus-ring) solid var(--color-accent); outline-offset: 2px; }
  .thumb img { display: block; inline-size: 100%; max-block-size: 220px; object-fit: contain; background: var(--color-surface); }
  .zoom-hint { position: absolute; inset-block-end: var(--space-2); inset-inline-end: var(--space-2); font-size: var(--font-size-sm); padding: 2px var(--space-2); border-radius: 999px; color: var(--color-text); background: var(--glass-fill-solid); border: 1px solid var(--color-border); }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: var(--space-1) var(--space-3); margin: 0; }
  dt { color: var(--color-text-muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .url { font-family: var(--font-mono); font-size: var(--font-size-sm); }
  .files { margin: 0; padding-inline-start: var(--space-5); }
  .provider.low { border-color: var(--color-warning); }
  .rating[data-rating="low"] { color: var(--color-warning); border-color: var(--color-warning); font-weight: 600; }
  .rating[data-rating="high"] { color: var(--color-ok); border-color: var(--color-ok); }
  footer { padding: var(--space-3) var(--space-5) var(--space-4); border-block-start: 1px solid var(--color-border); display: grid; gap: var(--space-2); }
  .always { display: flex; gap: var(--space-2); align-items: flex-start; cursor: pointer; }
  .always small { display: block; }
  .always input { margin-block-start: 3px; inline-size: 16px; block-size: 16px; accent-color: var(--color-accent); }
  .actions { display: flex; gap: var(--space-2); align-items: center; justify-content: flex-end; }
  .keys { margin-inline-end: auto; font-size: var(--font-size-sm); }
  .err { margin: 0; color: var(--color-danger); font-weight: 600; }
  .backdrop { position: fixed; inset: 0; z-index: 10; display: grid; place-items: center; background: rgba(0, 0, 0, .6); padding: var(--space-4); }
  .lightbox { position: relative; max-inline-size: 100%; max-block-size: 100%; overflow: auto; }
  .lightbox img { display: block; max-inline-size: 100%; max-block-size: calc(100vh - 120px); margin-inline: auto; }
  .close { margin-block-end: var(--space-2); }
</style>
