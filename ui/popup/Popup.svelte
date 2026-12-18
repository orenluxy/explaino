<script lang="ts">
  import { onMount, onDestroy, tick, flushSync } from "svelte";
  import type { Unlisten } from "../mock/backend";
  import { applyAppearance, applyGlass, applyNoGlass } from "../theme/theme";
  import type { PopupIpc } from "./ipc";
  import { LANGUAGES, answerDir, currentLanguageCode, findLanguage } from "./languages";
  import { fill, errorKeys } from "./errors";
  import { answerText, copyPayload, busy, canMore, initialState, lastAnswer, nextStage, reduce, STAGES, type Action, type PopupState } from "./state";
  import { ACCEPT, MAX_FILES, bytesToBase64, classifySize, clipText, formatSize, planFiles, rejectionKey, safeDataImage } from "./attach";
  import { trap } from "./focus";
  import type { LinkInfo } from "./links";
  import { LEVELS, type AttachmentView, type LevelId, type MenuItem, type PopupContext, type SentInfo } from "./types";
  import { safeCut } from "./markdown";
  import Markdown from "./Markdown.svelte";

  import Menu from "./Menu.svelte";

  let { ipc, strings }: { ipc: PopupIpc; strings: Record<string, string>} = $props();

  const t = (key: string, vars: Record<string, string | number> = {}): string => fill(strings[key] ?? key, vars);

  let st = $state<PopupState>(initialState);
  let ctx = $state<PopupContext | null>(null);
  let chosenLang = $state<string | null>(null);
  let chosenLevel = $state<LevelId>("highschool");
  let sent = $state<SentInfo | null>(null);
  let pending = $state<AttachmentView[]>([]);
  let notes = $state<string[]>([]);
  let followText = $state("");
  let copied = $state(false);
  let langOpen = $state(false);
  let levelOpen = $state(false);
  let lightbox = $state<{ image: string | null; text: string | null } | null>(null);
  let confirmQueue = $state<File[]>([]);
  let linkConfirm = $state<LinkInfo | null>(null);
  let toast = $state("");
  let reads = $state(0);
  let dragging = $state(false);
  let scroller = $state<HTMLElement | undefined>();
  let fileInput = $state<HTMLInputElement | undefined>();
  let stick = true;
  const unlisten: Unlisten[] = [];

  // Stream events are coalesced: parsed and rendered at most once per animation frame (50 ms timer as fallback
  // for a hidden window). Anything the user does flushes the queue first, so order is kept.
  // If a frame took longer than ~20 ms from our flush to the next animation frame (build + layout + paint), the next one
  // waits twice as long, so the window never spends more than a third of its time rendering and the events pile up cheaply in the queue meanwhile.
  let queue: Action[] = [];
  let scheduled = false;
  let lastCost = 0;
  let flushes = 0;
  let root = $state<HTMLElement | undefined>();
  function flush() {
    scheduled = false;
    if (!queue.length) return;
    const t0 = performance.now();
    const q = queue;
    queue = [];
    st = q.reduce(reduce, st);
    flushSync(); // build the DOM now, so the cost can be measured
    const js = performance.now() - t0;
    lastCost = js;
    // style/layout/paint of this frame finish before the NEXT animation frame callback: include them in the cost
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => { lastCost = Math.max(js, performance.now() - t0); });
    if (root) root.dataset.flushes = String(++flushes);
  }
  function enqueue(a: Action) {
    queue.push(a);
    if (scheduled) return;
    scheduled = true;
    const go = () => { if (scheduled) flush(); };
    // long answers render less often: about one frame per 200 characters of text, at most every 300 ms
    const sizeDelay = Math.min(300, (lastAnswer(st)?.text.length ?? 0) / 200);
    const delay = Math.max(sizeDelay, lastCost > 20 ? Math.min(1000, lastCost * 2) : 0);
    if (delay > 16) { setTimeout(go, delay); return; }
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(go);
    setTimeout(go, 50);
  }
  function dispatch(a: Action) { flush(); st = reduce(st, a); }

  let toastTimer: ReturnType<typeof setTimeout> | undefined;
  function showToast(key: string) {
    toast = t(key);
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = ""), 4000);
  }

  const dir = $derived(ctx ? answerDir(ctx.language_mode, LANGUAGES, chosenLang) : "auto");
  const langCode = $derived(ctx ? currentLanguageCode(ctx.language_mode, chosenLang) : "");
  const langItems = $derived<MenuItem[]>(LANGUAGES.map((l) => ({ id: l.code, label: l.native_name, hint: l.english_name, dir: l.dir })));
  const levelItems = $derived<MenuItem[]>(LEVELS.map((id) => ({ id, label: t("level." + id), hint: t(`level.${id}.hint`) })));
  const isBusy = $derived(busy(st));
  const more = $derived(canMore(st));
  const nextIsFull = $derived(nextStage(st.stage) === "full");
  // Polite live region: announced once when a stage FINISHES, never per delta.
  // Only the start is read out: a screen reader does not need 200,000 characters, and the page must not lay them out twice.
  const ANNOUNCE_CHARS = 1500;
  const announce = $derived(st.phase === "done" ? safeCut(lastAnswer(st)?.text ?? "", ANNOUNCE_CHARS) : "");
  const reading = $derived(reads > 0);
  const sentThumb = $derived(safeDataImage(sent?.attachments.find((a) => a.kind === "image")?.thumbnail));

  function applyCtx(c: PopupContext) {
    ctx = c;
    chosenLang = null;
    chosenLevel = c.level;
    sent = null;
    pending = [];
    notes = [];
    if (c.appearance) applyAppearance(c.appearance);
    if (c.glass) applyGlass(c.glass);
    if (c.no_glass !== undefined) applyNoGlass(c.no_glass);
    dispatch({ type: "context", ctx: c });
  }

  onMount(async () => {
    unlisten.push(
      await ipc.onContext(applyCtx),
      await ipc.onTurn((p) => enqueue({ type: "turn", stage: p.stage, turn_id: p.turn_id })),
      await ipc.onStream((p) => enqueue({ type: "stream", turn_id: p.turn_id, event: p.event, offset: p.offset, provider_name: p.provider_name })),
      await ipc.onSent((s) => (sent = s)),
      await ipc.onAppearance((a) => {
        if (a.appearance) applyAppearance(a.appearance);
        if (a.glass) applyGlass(a.glass);
        if (a.no_glass !== undefined) applyNoGlass(a.no_glass);
      }),
    );
    try {
      const c = await ipc.getContext();
      if (c) applyCtx(c);
    } catch {
      showToast("toast.load_failed");
    }
  });
  onDestroy(() => { unlisten.forEach((u) => u()); clearTimeout(toastTimer); });

  // keep the newest text in view while streaming, unless the reader scrolled up
  $effect(() => {
    void st.turns;
    void st.phase;
    if (stick && scroller) {
      const el = scroller;
      void tick().then(() => { el.scrollTop = el.scrollHeight; });
    }
  });
  function onScroll() {
    if (scroller) stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  }

  /** A call that starts or restarts a stream: when it fails the answer area shows an error. */
  async function runStream(p: Promise<unknown>) {
    try { await p; } catch (e) {
      dispatch({ type: "fail", error: { kind: "other", detail: e instanceof Error ? e.message.slice(0, 200) : String(e).slice(0, 200) } });
    }
  }
  /** Any other call: a failure shows a small toast and the answer stays as it is. */
  async function runSide(p: Promise<unknown>, failKey: string): Promise<boolean> {
    try { await p; return true; } catch { showToast(failKey); return false; }
  }

  function doMore() {
    if (!more) return;
    sent = null; stick = true;
    dispatch({ type: "request", kind: "more" });
    void runStream(ipc.more());
  }
  function doStop() {
    dispatch({ type: "stop" });
    return runSide(ipc.stop(), "toast.stop_failed");
  }
  function doRetry() {
    sent = null;
    dispatch({ type: "request", kind: "retry" });
    void runStream(ipc.retry());
  }
  function pickLanguage(code: string) {
    chosenLang = code; sent = null; stick = true;
    dispatch({ type: "request", kind: "regen" });
    void runStream(ipc.setLanguage(code));
  }
  function pickLevel(id: string) {
    chosenLevel = id as LevelId; sent = null; stick = true;
    dispatch({ type: "request", kind: "regen" });
    void runStream(ipc.setLevel(id as LevelId));
  }
  async function closePopup() {
    if (busy(st)) await doStop(); // a running stream is stopped before the window goes away
    await runSide(ipc.close(), "toast.close_failed");
  }
  function submitFollow(e: Event) {
    e.preventDefault();
    const text = followText.trim();
    if (!text || isBusy || st.phase === "await_language") return;
    const ids = pending.map((p) => p.id);
    followText = ""; pending = []; notes = []; sent = null; stick = true;
    dispatch({ type: "request", kind: "follow", text });
    void runStream(ipc.followUp(text, ids));
  }

  async function copyAnswer() {
    const text = copyPayload(st, t("copy.shortened")); // says so when the text was cut on screen
    if (!answerText(st)) return;
    if (await runSide(ipc.copyText(text), "toast.copy_failed")) {
      copied = true;
      setTimeout(() => (copied = false), 1500);
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      // topmost first: the order is the reverse of the dialogs' order in the page
      if (lightbox) lightbox = null;
      else if (linkConfirm) linkConfirm = null;
      else if (confirmQueue.length) confirmQueue = [];
      else if (langOpen || levelOpen) { langOpen = false; levelOpen = false; }
      else void closePopup();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
      const ae = document.activeElement;
      const inField = (ae instanceof HTMLInputElement || ae instanceof HTMLTextAreaElement) && ae.selectionStart !== ae.selectionEnd;
      if (!inField && (window.getSelection()?.toString() ?? "") === "") {
        e.preventDefault();
        void copyAnswer();
      }
    }
  }
  function onWindowClick(e: MouseEvent) {
    if (!(e.target as Element | null)?.closest?.(".menu")) { langOpen = false; levelOpen = false; }
  }

  // ---- attachments
  function noteRejection(name: string, rejection?: string) {
    notes = [...notes, t("attach.rejected." + rejectionKey(rejection), { name })];
  }
  async function addFile(file: File) {
    const cls = classifySize(file.size); // guard again here: this is the function that reads the bytes
    if (cls === "empty" || cls === "too_large") { noteRejection(file.name, cls); return; }
    try {
      const data = bytesToBase64(new Uint8Array(await file.arrayBuffer()));
      const res = await ipc.attachFiles([{ name: file.name, size: file.size, data_base64: data }]);
      for (const r of res) {
        if (r.ok && r.attachment) pending = [...pending, r.attachment];
        else noteRejection(r.name, r.rejection);
      }
    } catch {
      noteRejection(file.name, "other");
    }
  }
  let chain: Promise<void> = Promise.resolve();
  /** Files are read one after the other, never in parallel. */
  function enqueueRead(f: File) {
    reads++;
    chain = chain.then(() => addFile(f)).finally(() => { reads--; });
  }
  function offerFiles(files: File[]) {
    notes = [];
    const plan = planFiles(files.map((f) => f.size), pending.length + confirmQueue.length + reads);
    for (const r of plan.rejected) noteRejection((files[r.index] as File).name, r.rejection);
    if (plan.overflow) notes = [...notes, t("attach.too_many", { n: MAX_FILES })];
    for (const p of plan.files) {
      const f = files[p.index] as File;
      if (p.action === "confirm") confirmQueue = [...confirmQueue, f];
      else enqueueRead(f);
    }
  }
  function confirmAdd(yes: boolean) {
    const [head, ...rest] = confirmQueue;
    confirmQueue = rest;
    if (yes && head) enqueueRead(head);
  }
  async function removePending(id: string) {
    if (await runSide(ipc.removeAttachment(id), "toast.remove_failed")) pending = pending.filter((p) => p.id !== id);
  }
  function onLink(url: string, info: LinkInfo) {
    if (info.needsConfirm) linkConfirm = info;
    else void runSide(ipc.openLink(url), "toast.link_failed");
  }
  async function openConfirmedLink() {
    const l = linkConfirm;
    linkConfirm = null;
    if (l) await runSide(ipc.openLink(l.url), "toast.link_failed");
  }
  function onDragOver(e: DragEvent) {
    if (e.dataTransfer?.types.includes("Files")) { e.preventDefault(); dragging = true; }
  }
  function onDragLeave(e: DragEvent) {
    if (e.target === e.currentTarget) dragging = false;
  }
  function onDrop(e: DragEvent) {
    e.preventDefault();
    dragging = false;
    if (e.dataTransfer?.files.length) offerFiles(Array.from(e.dataTransfer.files));
  }
  function onPaste(e: ClipboardEvent) {
    const files = Array.from(e.clipboardData?.files ?? []);
    if (files.length) { e.preventDefault(); offerFiles(files); }
  }
  function onPickFiles() {
    if (fileInput?.files) offerFiles(Array.from(fileInput.files));
    if (fileInput) fileInput.value = "";
  }

  async function openSent() {
    if (!sent) return;
    const img = sent.attachments.find((a) => a.kind === "image");
    let big: string | null = null;
    if (img) {
      try { big = safeDataImage(await ipc.getSentImage(img.id)) ?? safeDataImage(img.thumbnail); } catch { big = safeDataImage(img.thumbnail); }
    }
    lightbox = { image: big, text: sent.text };
  }

  const stageLabel = (s: string) => t("stage." + s);
  const attLabel = (a: AttachmentView) => (a.name ? a.name : t("origin." + a.origin));
</script>

<svelte:window onkeydown={onKey} onpaste={onPaste} onclick={onWindowClick} />

<main class="popup glass" bind:this={root} data-testid="popup" data-phase={st.phase} data-stage={st.stage}
  ondragenter={onDragOver} ondragover={onDragOver} ondragleave={onDragLeave} ondrop={onDrop}>

  <header class="top">
    <ol class="dots" aria-label={t("aria.stage")} data-testid="dots">
      {#each STAGES as s, i (s)}
        <li class="dot" class:on={STAGES.indexOf(st.stage) >= i} aria-current={st.stage === s ? "step" : undefined} title={stageLabel(s)}></li>
      {/each}
    </ol>
    <span class="grow"></span>
    <button type="button" class="icon-btn" onclick={copyAnswer} disabled={!answerText(st)} aria-label={copied ? t("copied") : t("copy")} title={copied ? t("copied") : t("copy")} data-testid="copy">
      {#if copied}<span aria-hidden="true">&#10003;</span>{:else}<svg aria-hidden="true" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V3.5a1.5 1.5 0 0 0-1.5-1.5H3.5A1.5 1.5 0 0 0 2 3.5V9a1.5 1.5 0 0 0 1.5 1.5h2"/></svg>{/if}
    </button>
    <button type="button" class="icon-btn" onclick={closePopup} aria-label={t("close")} title={t("close.hint")} data-testid="close"><span aria-hidden="true">&#10005;</span></button>
  </header>

  <div class="scroll" bind:this={scroller} onscroll={onScroll}>
    {#if st.phase === "empty"}
      <div class="empty" data-testid="empty"><strong>{t("empty.title")}</strong><p class="text-muted">{t("empty.body")}</p></div>
    {:else if st.phase === "await_language"}
      <div class="chooser" data-testid="lang-chooser">
        <strong>{t("lang.ask")}</strong>
        <div class="choices">
          {#each LANGUAGES as l (l.code)}
            <button type="button" class="glass-button" data-code={l.code} dir={l.dir} title={l.english_name} onclick={() => pickLanguage(l.code)}>{l.native_name}</button>
          {/each}
        </div>
      </div>
    {:else}
      <article class="answer" dir={dir} lang={langCode || undefined} data-testid="answer" data-dir={dir} aria-label={t("aria.answer")} aria-live="off" aria-busy={isBusy}>
        {#each st.turns as turn (turn.id)}
          {#if turn.kind === "question"}
            <div class="q" data-testid="question"><span class="text-muted">{t("follow.you")}</span><span dir="auto" class="auto-dir">{turn.text}</span></div>
          {:else if turn.text !== ""}
            <section class="turn" data-testid="turn" data-stage={turn.stage}>
              {#if turn.stage}<div class="stage-tag text-muted">{stageLabel(turn.stage)}</div>{/if}
              <Markdown text={turn.text} onlink={onLink} final={!(isBusy && turn.id === lastAnswer(st)?.id) && !turn.truncated} />
              {#if turn.truncated}<p class="text-muted shortened" data-testid="shortened">{t("answer.shortened")}</p>{/if}
            </section>
          {/if}
        {/each}
        {#if st.phase === "loading" || (st.phase === "streaming" && answerText(st) === "")}
          <p class="loading text-muted" data-testid="loading"><span class="spinner" aria-hidden="true"></span>{t("loading")}</p>
        {/if}
      </article>
    {/if}

    {#if st.phase === "error" && st.error}
      {@const k = errorKeys(st.error)}
      <div class="strip strip--danger err" role="alert" data-testid="error" data-kind={st.error.kind}>
        <div class="err-text">
          <strong>{t(k.title)}</strong>
          <span>{t(k.body, { n: st.error.retryAfterSecs ?? st.error.status ?? "", provider: st.error.provider ?? t("err.provider.unknown") })}</span>
          {#if st.error.detail}<span class="text-muted detail" dir="auto">{t("err.detail")}: <bdi>{st.error.detail}</bdi></span>{/if}
        </div>
        <div class="err-actions">
          {#if k.canRetry}<button type="button" class="glass-button small" onclick={doRetry} data-testid="retry">{t("retry")}</button>{/if}
          {#if k.canSettings}<button type="button" class="glass-button small" onclick={() => runSide(ipc.openSettings(), "toast.settings_failed")} data-testid="open-settings">{t("settings")}</button>{/if}
        </div>
      </div>
    {/if}

    {#if st.phase === "stopped"}
      <div class="strip stopped" data-testid="stopped">
        <span>{t("stopped")}</span>
        <button type="button" class="glass-button small" onclick={doRetry}>{t("retry")}</button>
      </div>
    {/if}
  </div>

  <div class="sr-only" role="status" aria-live="polite" data-testid="announce">{announce}</div>
  {#if toast}<div class="toast strip strip--danger" role="status" data-testid="toast">{toast}</div>{/if}

  {#if sent && st.phase === "done"}
    <button type="button" class="sent glass-card" onclick={openSent} data-testid="sent-strip" title={t("sent.enlarge")}>
      {#if sentThumb}<img class="thumb" src={sentThumb} alt="" data-testid="sent-thumb" />{/if}
      <span class="sent-body">
        <span class="text-muted">{t("sent.title")}</span>
        <span class="sent-text" dir="auto">
          {#if sent.text}<bdi>{clipText(sent.text, 70)}</bdi>
          {:else}{sent.attachments.map((a) => (a.kind === "pdf" ? t("sent.pdf") : t("sent.image"))).join(", ")}{/if}
        </span>
      </span>
      <span class="text-muted hint">{t("sent.enlarge")}</span>
    </button>
  {/if}

  <footer class="bottom" data-testid="footer">
    {#if ctx && (ctx.source_text || ctx.attachments.length)}
      <section class="meta text-muted" data-testid="context">
        {#if ctx.source_text}
          <span class="meta-item source" title={ctx.source_text} data-testid="source-chip">
            <span>{t("source.label")}</span><bdi>{clipText(ctx.source_text, 60)}</bdi>
          </span>
        {/if}
        {#each ctx.attachments as a (a.id)}
          <span class="meta-item" class:region={a.origin === "region"} data-testid="ctx-chip" data-origin={a.origin}>
            {#if safeDataImage(a.thumbnail)}<img class="chip-thumb" src={safeDataImage(a.thumbnail)} alt="" />{/if}
            <bdi>{attLabel(a)}</bdi><span>{formatSize(a.bytes_len)}</span>
          </span>
        {/each}
      </section>
    {/if}

    <div class="tools" data-testid="tools">
      {#if isBusy}
        <button type="button" class="glass-button small" onclick={doStop} data-testid="stop">{t("stop")}</button>
      {:else if more}
        <button type="button" class="glass-button glass-button--primary small" onclick={doMore} data-testid="more">{nextIsFull ? t("more.full") : t("more")}</button>
      {/if}
      <span class="grow"></span>
      {#if ctx}
        <section class="switches" data-testid="switches">
          <Menu up label={t("lang.menu")} current={langCode} fallback={t("lang.same")} items={langItems} bind:open={langOpen} onpick={pickLanguage} testid="lang-menu" />
          <Menu up label={t("level.menu")} current={chosenLevel} items={levelItems} bind:open={levelOpen} onpick={pickLevel} testid="level-menu" />
        </section>
      {/if}
    </div>

    {#if pending.length || reading || notes.length}
      <div class="pending" data-testid="pending">
        {#each pending as a (a.id)}
          <span class="chip" data-testid="pending-chip" data-kind={a.kind}>
            {#if safeDataImage(a.thumbnail)}<img class="chip-thumb" src={safeDataImage(a.thumbnail)} alt="" />{/if}
            <bdi>{attLabel(a)}</bdi><span class="text-muted">{formatSize(a.bytes_len)}</span>
            <button type="button" class="x" aria-label={t("attach.remove")} title={t("attach.remove")} onclick={() => removePending(a.id)}>&#10005;</button>
          </span>
        {/each}
        {#if reading}<span class="text-muted">{t("attach.reading")}</span>{/if}
        {#each notes as n}<span class="note" role="status" dir="auto">{n}</span>{/each}
        {#if pending.length}<span class="text-muted tiny">{t("attach.note")}</span>{/if}
      </div>
    {/if}

    <form class="follow" onsubmit={submitFollow}>
      <input class="glass-input" type="text" bind:value={followText} placeholder={t("follow.placeholder")} aria-label={t("follow.placeholder")} dir="auto" data-testid="follow-input" autocomplete="off" />
      <button type="button" class="glass-button" onclick={() => fileInput?.click()} title={t("attach.add")} aria-label={t("attach.add")} data-testid="attach-button">&#128206;</button>
      <button type="submit" class="glass-button glass-button--primary" disabled={!followText.trim() || isBusy || st.phase === "await_language"} data-testid="send">{t("follow.send")}</button>
      <input class="hidden" type="file" accept={ACCEPT} multiple bind:this={fileInput} onchange={onPickFiles} data-testid="file-input" tabindex="-1" />
    </form>
  </footer>

  {#if dragging}
    <div class="drop" data-testid="dropzone"><span>{t("attach.drop")}</span></div>
  {/if}

  {#if confirmQueue[0]}
    {@const f = confirmQueue[0]}
    <div class="overlay" role="alertdialog" aria-modal="true" aria-label={t("attach.confirm.title")} data-testid="confirm" use:trap>
      <div class="dialog glass-card">
        <strong>{t("attach.confirm.title")}</strong>
        <p>{t("attach.confirm.body", { name: f.name, size: formatSize(f.size) })}</p>
        <div class="row">
          <button type="button" class="glass-button" onclick={() => confirmAdd(false)} data-testid="confirm-no">{t("attach.confirm.no")}</button>
          <button type="button" class="glass-button glass-button--primary" onclick={() => confirmAdd(true)} data-testid="confirm-yes">{t("attach.confirm.yes")}</button>
        </div>
      </div>
    </div>
  {/if}

  {#if linkConfirm}
    <div class="overlay" role="alertdialog" aria-modal="true" aria-label={t("link.confirm.title")} data-testid="link-confirm" use:trap>
      <div class="dialog glass-card">
        <strong>{t("link.confirm.title")}</strong>
        <p>{t("link.confirm.body")}</p>
        <code class="full-url" dir="ltr" data-testid="link-confirm-url">{linkConfirm.url}</code>
        <div class="row">
          <button type="button" class="glass-button" onclick={() => (linkConfirm = null)} data-testid="link-confirm-no">{t("link.confirm.cancel")}</button>
          <button type="button" class="glass-button glass-button--primary" onclick={openConfirmedLink} data-testid="link-confirm-yes">{t("link.confirm.open")}</button>
        </div>
      </div>
    </div>
  {/if}

  {#if lightbox}
    <div class="overlay" role="dialog" aria-modal="true" aria-label={t("sent.title")} data-testid="lightbox" use:trap>
      <div class="dialog glass-card big">
        {#if lightbox.image}<img class="full" src={lightbox.image} alt="" data-testid="lightbox-image" />{:else}<p class="text-muted">{t("sent.noimage")}</p>{/if}
        {#if lightbox.text}<p class="sent-full" dir="auto"><bdi>{lightbox.text}</bdi></p>{/if}
        <div class="row"><button type="button" class="glass-button" onclick={() => (lightbox = null)} data-testid="lightbox-close">{t("sent.close")}</button></div>
      </div>
    </div>
  {/if}
</main>

<style>
  .popup {
    display: flex; flex-direction: column; gap: var(--space-2); box-sizing: border-box;
    block-size: 100vh; padding: var(--space-2) var(--space-4) var(--space-3); overflow: hidden;
  }
  /* ?mock=1 only: a busy fake desktop behind the window. The real OS backdrop blur (Mica/Acrylic) is NOT simulated. */
  :global(body.mock-desktop) { background-image: linear-gradient(135deg, #2b5fd0 0%, #e0488a 55%, #f3b33d 100%); }
  .top { display: flex; align-items: center; gap: var(--space-1); min-block-size: 22px; }
  .icon-btn {
    appearance: none; display: inline-flex; align-items: center; justify-content: center; inline-size: 24px; block-size: 24px; padding: 0;
    font: inherit; font-size: var(--font-size-sm); color: var(--color-text-muted); background: transparent; border: 0; border-radius: var(--radius-sm); cursor: pointer;
  }
  .icon-btn:hover:not(:disabled), .icon-btn:focus-visible { color: var(--color-text); background-color: var(--color-surface-raised); }
  .icon-btn:disabled { opacity: .4; cursor: not-allowed; }
  .grow { flex: 1; }
  .dots { display: flex; gap: var(--space-2); margin: 0; padding: 0; list-style: none; }
  .dot { inline-size: 6px; block-size: 6px; border-radius: 50%; border: 1px solid var(--color-border); background: transparent; }
  .dot.on { background-color: var(--color-accent); border-color: transparent; }
  .small { min-block-size: 26px; padding-block: var(--space-1); padding-inline: var(--space-3); font-size: var(--font-size-sm); }
  .switches { display: flex; gap: var(--space-2); align-items: center; }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); }
  /* quiet meta line: one row, small and muted, never wraps */
  .meta { display: flex; gap: var(--space-3); align-items: center; font-size: var(--font-size-sm); overflow: hidden; white-space: nowrap; }
  .meta-item { display: inline-flex; align-items: center; gap: var(--space-1); min-inline-size: 0; }
  .meta-item bdi { overflow: hidden; text-overflow: ellipsis; max-inline-size: 220px; }
  .meta-item.source { flex: 0 1 auto; min-inline-size: 0; }
  .meta-item.region { color: var(--color-text); }
  .chip-thumb { inline-size: 18px; block-size: 14px; object-fit: cover; border-radius: 3px; }
  .scroll { flex: 1 1 auto; min-block-size: 0; overflow-y: auto; padding-inline-end: var(--space-1); }
  .answer { font-size: var(--font-size-md); line-height: var(--line-height); }
  .turn { margin-block-end: var(--space-4); }
  .stage-tag { font-size: var(--font-size-sm); margin-block-end: var(--space-1); }
  .q { display: flex; gap: var(--space-2); margin-block: var(--space-3); padding: var(--space-2) var(--space-3); background-color: var(--color-surface-raised); border-radius: var(--radius-md); }
  .loading { display: flex; align-items: center; gap: var(--space-2); }
  .spinner { inline-size: 12px; block-size: 12px; border-radius: 50%; border: 2px solid var(--color-border); border-top-color: var(--color-accent); animation: spin .9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spinner { animation: none; } }
  .empty, .chooser { display: flex; flex-direction: column; gap: var(--space-3); align-items: center; text-align: center; padding-block: var(--space-6); }
  .choices { display: flex; flex-wrap: wrap; gap: var(--space-2); justify-content: center; }
  .err { margin-block-start: var(--space-3); flex-wrap: wrap; justify-content: space-between; border-radius: var(--radius-md); }
  .err-text { display: flex; flex-direction: column; gap: var(--space-1); }
  .err-actions { display: flex; gap: var(--space-2); }
  .detail { font-size: var(--font-size-sm); }
  .stopped { margin-block-start: var(--space-3); justify-content: space-between; border-radius: var(--radius-md); }
  .sent { display: flex; align-items: center; gap: var(--space-3); font: inherit; text-align: start; cursor: pointer; padding-block: var(--space-2); }
  .thumb { inline-size: 56px; block-size: 40px; object-fit: cover; border-radius: var(--radius-sm); border: 1px solid var(--color-border); flex: none; }
  .sent-body { display: flex; flex-direction: column; min-inline-size: 0; flex: 1; font-size: var(--font-size-sm); }
  .sent-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hint { font-size: var(--font-size-sm); flex: none; }
  .bottom { display: flex; flex-direction: column; gap: var(--space-2); padding-block-start: var(--space-2); border-block-start: 1px solid var(--color-border); }
  .pending { display: flex; flex-wrap: wrap; gap: var(--space-2); align-items: center; }
  .note { color: var(--color-danger); font-size: var(--font-size-sm); }
  .tiny { font-size: var(--font-size-sm); }
  .x { font: inherit; color: var(--color-text-muted); background: transparent; border: 0; cursor: pointer; padding: 0; }
  .follow { display: flex; gap: var(--space-2); align-items: stretch; }
  .hidden { display: none; }
  .drop {
    position: absolute; inset: 0; z-index: 40; display: flex; align-items: center; justify-content: center;
    border: 2px dashed var(--color-accent); border-radius: inherit; background-color: var(--glass-fill); font-weight: 600;
  }
  .overlay { position: absolute; inset: 0; z-index: 50; display: flex; align-items: center; justify-content: center; padding: var(--space-4); background-color: var(--glass-fill); border-radius: inherit; }
  .dialog { display: flex; flex-direction: column; gap: var(--space-3); max-inline-size: 100%; max-block-size: 100%; overflow: auto; box-shadow: var(--glass-shadow); }
  .dialog.big { align-items: center; }
  .full { max-inline-size: 100%; max-block-size: 60vh; object-fit: contain; border-radius: var(--radius-sm); }
  .sent-full { margin: 0; max-inline-size: 100%; overflow-wrap: anywhere; }
  .full-url { display: block; padding: var(--space-2); overflow-wrap: anywhere; background-color: var(--color-surface); border-radius: var(--radius-sm); }
  .toast { border-radius: var(--radius-md); }
  .sr-only { position: absolute; inline-size: 1px; block-size: 1px; margin: -1px; padding: 0; overflow: hidden; clip-path: inset(50%); white-space: nowrap; border: 0; }
  .row { display: flex; gap: var(--space-2); justify-content: flex-end; }
</style>
