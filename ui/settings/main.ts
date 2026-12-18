// Settings window entry. Own boot (instead of ui/shared bootPage) because it mounts App with both string sets
// so the app language can switch live. Same rules as bootPage: lang/dir/title first, mount into #app.
import { mount } from "svelte";
import App from "./App.svelte";
import { api } from "./ipc";
import { pickLang } from "../shared/boot";
import "../theme/native.css";
import "./settings.css";
import he from "./strings.he.json";
import en from "./strings.en.json";

const explicit = new URLSearchParams(location.search).has("lang");
const lang = pickLang();
document.documentElement.lang = lang;
document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
document.title = (lang === "he" ? he : en).title;
const target = document.getElementById("app");
if (!target) throw new Error("#app missing");
mount(App, { target, props: { all: { he, en }, urlLang: explicit ? lang : null } });
// Only a mounted page counts as "rendered" (an error page never gets here). No backend (plain browser): ignore.
void api.uiReady().catch(() => undefined);
