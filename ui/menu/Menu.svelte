<script lang="ts">
  // Mini menu: a flat list of the quick actions. Keyboard, focus and close rules are in keyboard.ts.
  import { onMount, tick } from "svelte";
  import { MENU_ACTIONS, type MenuAction, type MenuIpc } from "./ipc";
  import { keyIntent } from "./keyboard";
  import { createClickAway, createFocusGuard, createMenuGate, FOCUS_GRACE_MS, type MenuResult } from "./menu-state";

  let {
    labels,
    ipc,
    mock = false,
  }: { labels: Record<string, string>; ipc: MenuIpc; mock?: boolean } = $props();

  let focused = $state(0);
  let chosen = $state<MenuResult>("");
  let buttons: HTMLButtonElement[] = [];
  // The gate is created once per mount; ipc is a fixed prop for the life of the page.
  // svelte-ignore state_referenced_locally
  const gate = createMenuGate(ipc, (result) => (chosen = result));
  const guard = createFocusGuard();
  const clickAway = createClickAway({
    guard,
    now: () => Date.now(),
    hasFocus: () => document.hasFocus(),
    setTimer: (fn, ms) => setTimeout(fn, ms),
    dismiss: () => void dismiss(),
  });

  async function focusItem(index: number): Promise<void> {
    focused = index;
    await tick();
    buttons[index]?.focus();
  }

  function choose(action: MenuAction): Promise<void> {
    return gate.choose(action);
  }

  function dismiss(): Promise<void> {
    return gate.dismiss();
  }

  function onKeydown(event: KeyboardEvent): void {
    const intent = keyIntent(event, focused, MENU_ACTIONS.length);
    if (intent.kind === "none") return;
    event.preventDefault();
    if (intent.kind === "move") void focusItem(intent.index);
    else if (intent.kind === "choose") void choose(MENU_ACTIONS[intent.index] as MenuAction);
    else void dismiss();
  }

  // Close when the menu loses focus. A focus move between items stays inside the menu.
  function onFocusout(event: FocusEvent): void {
    const container = event.currentTarget as HTMLElement;
    const next = event.relatedTarget as Node | null;
    if (next && container.contains(next)) return;
    clickAway.focusout();
  }

  // The window is only hidden between uses, never reloaded: every open event starts a fresh round.
  function onOpened(): void {
    gate.reset();
    guard.open(Date.now());
    // Fallback when the window already has focus and no focus event will come.
    setTimeout(() => {
      if (document.hasFocus()) guard.focused();
    }, FOCUS_GRACE_MS);
    void focusItem(0);
  }

  onMount(() => {
    const onWindowFocus = (): void => guard.focused();
    window.addEventListener("focus", onWindowFocus);
    let unlisten: (() => void) | undefined;
    let gone = false;
    void ipc.onOpen(onOpened).then((off) => {
      if (gone) off();
      else unlisten = off;
    });
    // The window is hidden until an open event, which focuses the first item. Only the browser mock has no event.
    if (mock) void focusItem(0);
    return () => {
      gone = true;
      window.removeEventListener("focus", onWindowFocus);
      unlisten?.();
    };
  });
</script>

<main class="menu native" data-mock={mock ? "1" : "0"} data-chosen={chosen}>
  <div
    class="menu-list"
    role="menu"
    tabindex="-1"
    aria-label={labels.aria}
    onkeydown={onKeydown}
    onfocusout={onFocusout}
  >
    {#each MENU_ACTIONS as action, index (action)}
      <div role="none">
        <button
          bind:this={buttons[index]}
          class="menu-item"
          type="button"
          role="menuitem"
          tabindex={index === focused ? 0 : -1}
          data-action={action}
          onclick={() => void choose(action)}
        >
          <span class="menu-number">{index + 1}</span>
          <span>{labels[action]}</span>
        </button>
      </div>
    {/each}
  </div>
</main>
