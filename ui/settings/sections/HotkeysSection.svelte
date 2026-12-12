<script lang="ts">
  import HotkeyPicker from "../HotkeyPicker.svelte";
  import { sameHotkey } from "../hotkey";
  import type { HotkeySlot, Settings } from "../types";
  import type { Slots } from "../save-logic";
  type T = (k: string, v?: Record<string, string | number>) => string;
  let { draft = $bindable(), t, slots, onRetry }: {
    draft: Settings; t: T; slots: Slots; onRetry: (slot: HotkeySlot) => void;
  } = $props();
  const same = $derived(sameHotkey(draft.hotkey, draft.region_hotkey));
</script>

<section id="sec-hotkeys" class="se-section" aria-labelledby="h-hotkeys">
  <h2 id="h-hotkeys">{t("hk.title")}</h2>
  <HotkeyPicker id="hk-main" label={t("hk.main")} hint={t("hk.main.hint")} value={draft.hotkey || null}
    report={slots.main.report} checking={slots.main.checking} failed={slots.main.failed} localConflict={same} {t}
    onchange={(v) => (draft.hotkey = v ?? "")} onRetry={() => onRetry("main")} />
  <HotkeyPicker id="hk-region" label={t("hk.region")} hint={t("hk.region.hint")} value={draft.region_hotkey}
    report={slots.region.report} checking={slots.region.checking} failed={slots.region.failed} localConflict={same} {t}
    onchange={(v) => (draft.region_hotkey = v)} onRetry={() => onRetry("region")} />
</section>
