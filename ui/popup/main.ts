import { mount } from "svelte";
import { pickLang } from "../shared/boot";
import { applyAppearance, applyDir } from "../theme/theme";
import { mockEnabled, openIpc } from "./ipc";
import Popup from "./Popup.svelte";
import he from "./strings.he.json";
import en from "./strings.en.json";

const lang = pickLang();
const strings: Record<string, string> = lang === "en" ? en : he;
// UI language (chrome) is separate from the explanation language (answer container, set inside Popup).
applyDir(lang === "he" ? "rtl" : "ltr", lang);
document.title = strings.title ?? "";
const theme = new URLSearchParams(location.search).get("theme");
if (theme === "light" || theme === "dark") applyAppearance(theme);

const target = document.getElementById("app");
if (!target) throw new Error("#app missing");
const ipc = await openIpc();
if (mockEnabled()) document.body.classList.add("mock-desktop");
mount(Popup, { target, props: { ipc, strings } });
if (!mockEnabled()) void ipc.ready?.().catch(() => undefined); // only a mounted page counts as rendered
