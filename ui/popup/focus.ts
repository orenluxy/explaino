// Dialog focus handling: move focus in when opened, trap Tab inside, restore on close.
const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select, textarea, [tabindex]:not([tabindex="-1"])';

/** Index to focus next when Tab (or Shift+Tab) is pressed on `current` (-1 = outside) among `count` items. */
export function nextFocusIndex(count: number, current: number, shift: boolean): number {
  if (count <= 0) return -1;
  if (current < 0) return shift ? count - 1 : 0;
  return shift ? (current - 1 + count) % count : (current + 1) % count;
}

export function trap(node: HTMLElement) {
  const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const items = () => Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE));
  (items()[0] ?? node).focus();
  function onKey(e: KeyboardEvent) {
    if (e.key !== "Tab") return;
    const list = items();
    if (list.length === 0) { e.preventDefault(); return; }
    e.preventDefault();
    const at = list.indexOf(document.activeElement as HTMLElement);
    list[nextFocusIndex(list.length, at, e.shiftKey)]?.focus();
  }
  node.addEventListener("keydown", onKey);
  return {
    destroy() {
      node.removeEventListener("keydown", onKey);
      if (previous && previous.isConnected) previous.focus();
    },
  };
}
