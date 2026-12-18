// First-run wizard entry. Own boot (not ui/shared bootPage) for the same reason as the settings window:
// the screen mounts with both string sets so the language follows the stored setting once it is read.
import { mount } from "svelte";
import Wizard from "./Wizard.svelte";
import { api } from "./ipc";
import { pickLang } from "../shared/boot";
import settingsHe from "../settings/strings.he.json";
import settingsEn from "../settings/strings.en.json";
import "../theme/native.css";
import "../settings/settings.css";
import "./wizard.css";
import he from "./strings.he.json";
import en from "./strings.en.json";

const explicit = new URLSearchParams(location.search).has("lang");
const lang = pickLang();
document.documentElement.lang = lang;
document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
document.title = (lang === "he" ? he : en).title;
const target = document.getElementById("app");
if (!target) throw new Error("#app missing");
// The wizard's own strings win over the settings strings they share keys with (`title`).
const all = { he: { ...settingsHe, ...he }, en: { ...settingsEn, ...en } };
mount(Wizard, { target, props: { all, urlLang: explicit ? lang : null } });
// Only a mounted page counts as "rendered"; the shell opens the window only after this. No backend (plain browser): ignore.
void api.uiReady().catch(() => undefined);
