import { mount } from "svelte";
import { pickLang } from "../shared/boot";
import { getBackend, isMockRequested, type Backend } from "../mock/backend";
import { applyAppearance, applyGlass, applyNoGlass } from "../theme/theme";
import Preview from "./Preview.svelte";
import he from "./strings.he.json";
import en from "./strings.en.json";

const lang = pickLang();
const strings = lang === "he" ? he : en;
document.documentElement.lang = lang;
document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
document.title = strings.title;

async function backend(): Promise<Backend> {
  // The mock chunk exists only in dev or in a build made with VITE_PREVIEW_MOCK=1 (dom-check does that).
  // A production build ignores ?mock=1 here: the branch is removed at build time.
  if ((import.meta.env.DEV || import.meta.env.VITE_PREVIEW_MOCK === "1") && isMockRequested()) {
    const { createPreviewMock } = await import("./mock");
    const t = new URLSearchParams(location.search).get("theme");
    if (t === "light" || t === "dark") applyAppearance(t);
    return createPreviewMock();
  }
  return getBackend(); // ?mock=1 -> mock, else the Tauri transport
}

const target = document.getElementById("app");
if (!target) throw new Error("#app missing");
const onAppearance = (a: { theme?: "light" | "dark" | "system"; glass?: "full" | "reduced" | "off"; no_glass?: boolean }) => {
  if (a.theme) applyAppearance(a.theme);
  if (a.glass) applyGlass(a.glass);
  if (a.no_glass !== undefined) applyNoGlass(a.no_glass);
};
void backend().then(
  (b) => mount(Preview, { target, props: { backend: b, strings, onAppearance } }),
  (e: unknown) => { target.textContent = String(e); },
);
