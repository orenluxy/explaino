// Shared entry helper. Every ui/<name>/main.ts calls bootPage() with its two strings files.
// Real screens replace the placeholder Page component; the build setup stays as is (docs/UI-BUILD.md).
import { mount } from "svelte";
import Page from "./Page.svelte";
import { isMockRequested } from "../mock/backend";

export type Strings = { title: string } & Record<string, string>;
export type Lang = "he" | "en";

export function pickLang(search: string = globalThis.location?.search ?? ""): Lang {
  return new URLSearchParams(search).get("lang") === "en" ? "en" : "he";
}

export function bootPage(all: { he: Strings; en: Strings }): void {
  const lang = pickLang();
  const strings = all[lang];
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === "he" ? "rtl" : "ltr";
  document.title = strings.title;
  const target = document.getElementById("app");
  if (!target) throw new Error("#app missing");
  mount(Page, { target, props: { title: strings.title, mock: isMockRequested() } });
}
