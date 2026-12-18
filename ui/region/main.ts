// Region overlay entry (V6). Plain DOM, no component: three elements and the controller (controller.ts).
import { isMockRequested } from "../mock/backend";
import { pickLang } from "../shared/boot";
import { createRegionController, type Surface } from "./controller";
import { createRegionIpc } from "./ipc";
import { registerRegionMock } from "./mock";
import type { View } from "./selection";
import he from "./strings.he.json";
import en from "./strings.en.json";
import "./region.css";

const lang = pickLang();
const texts = { he, en }[lang];
document.documentElement.lang = lang;
document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
document.title = texts.title;

const app = document.getElementById("app");
if (!app) throw new Error("#app missing");
const dim = document.createElement("div");
dim.className = "region-dim";
const box = document.createElement("div");
box.className = "region-box";
box.hidden = true;
const hint = document.createElement("div");
hint.className = "region-hint";
hint.setAttribute("role", "status");
hint.textContent = texts.hint;
app.append(dim, box, hint);

const surface: Surface = {
  render(v: View) {
    app.classList.toggle("region-clear", v.clear);
    dim.hidden = !v.dimAll;
    box.hidden = v.box === null;
    hint.hidden = v.clear;
    if (v.box) {
      // element.style from script is allowed under style-src 'self' (docs/TAURI-NOTES.md).
      box.style.left = `${v.box.x}px`;
      box.style.top = `${v.box.y}px`;
      box.style.width = `${v.box.width}px`;
      box.style.height = `${v.box.height}px`;
    }
  },
  viewport: () => ({ width: window.innerWidth, height: window.innerHeight }),
  afterPaint: () => new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(() => ok()))),
};

const mock = isMockRequested();
if (mock) registerRegionMock();
const ipc = createRegionIpc();
const ctl = createRegionController(ipc, surface);
surface.render({ dimAll: true, box: null, clear: false });

const at = (e: PointerEvent) => ({ x: e.clientX, y: e.clientY });
document.addEventListener("pointerdown", (e) => {
  if (e.button === 0) document.documentElement.setPointerCapture?.(e.pointerId);
  ctl.pointerDown(at(e), e.button);
});
document.addEventListener("pointermove", (e) => ctl.pointerMove(at(e)));
document.addEventListener("pointerup", (e) => ctl.pointerUp(at(e), e.button));
document.addEventListener("contextmenu", (e) => {
  e.preventDefault();
  ctl.contextMenu();
});
document.addEventListener("keydown", (e) => {
  if (ctl.key(e)) e.preventDefault();
});
window.addEventListener("blur", () => ctl.blur());
// No event from the shell (no listen permission): the page notices the show itself. Shown and focused = open,
// hidden = reset. `opened()` is a no-op while open, so a focus event in the middle of a drag changes nothing.
window.addEventListener("focus", () => ctl.opened());
document.addEventListener("visibilitychange", () => (document.visibilityState === "visible" ? ctl.opened() : ctl.hidden()));
if (!mock) void ipc.ready?.().catch(() => undefined); // only a mounted page counts as rendered
