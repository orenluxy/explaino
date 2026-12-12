// Self-test entry. Mounts SelfTest.svelte instead of the shared placeholder page (docs/UI-BUILD.md).
import { mount } from "svelte";
import { isMockRequested } from "../mock/backend";
import { pickLang } from "../shared/boot";
import SelfTest from "./SelfTest.svelte";
import { openSelfTestIpc } from "./ipc";
import he from "./strings.he.json";
import en from "./strings.en.json";

const strings = { he, en };
const lang = pickLang();
const texts = strings[lang];
document.documentElement.lang = lang;
document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
document.title = texts.title;

const target = document.getElementById("app");
if (!target) throw new Error("#app missing");

// Mock only in a development-mode build (see openSelfTestIpc); a production build never shows fake data.
const mock = import.meta.env.DEV && isMockRequested();
const ipc = await openSelfTestIpc();

mount(SelfTest, {
  target,
  props: { labels: texts, ipc, mock, clipboard: globalThis.navigator?.clipboard ?? null },
});
