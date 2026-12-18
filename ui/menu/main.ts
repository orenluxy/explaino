// Mini menu entry. Mounts Menu.svelte instead of the shared placeholder page (docs/UI-BUILD.md).
import { mount } from "svelte";
import { isMockRequested } from "../mock/backend";
import { pickLang } from "../shared/boot";
import "../theme/native.css";
import "./menu.css";
import Menu from "./Menu.svelte";
import { createMenuIpc } from "./ipc";
import { registerMenuMock } from "./mock";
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

const mock = isMockRequested();
if (mock) registerMenuMock();

const ipc = createMenuIpc();
mount(Menu, {
  target,
  props: { labels: texts, ipc, mock },
});
if (!mock) void ipc.ready?.().catch(() => undefined); // only a mounted page counts as rendered
