import { describe, expect, it } from "vitest";
import { readdirSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { pickLang } from "./boot";
import { createMockBackend, isMockRequested, mockReplies } from "../mock/backend";

const uiDir = join(__dirname, "..");
const pages = readdirSync(uiDir).filter((n) => existsSync(join(uiDir, n, "index.html")));

describe("ui pages", () => {
  it("finds the 7 windows", () => {
    expect(pages.sort()).toEqual(["menu", "popup", "preview", "region", "selftest", "settings", "wizard"]);
  });
  it.each(pages)("%s: he and en strings have the same keys and a title", (p) => {
    const he = JSON.parse(readFileSync(join(uiDir, p, "strings.he.json"), "utf8"));
    const en = JSON.parse(readFileSync(join(uiDir, p, "strings.en.json"), "utf8"));
    expect(Object.keys(he).sort()).toEqual(Object.keys(en).sort());
    expect(typeof he.title).toBe("string");
  });
});

describe("helpers", () => {
  it("pickLang defaults to he", () => {
    expect(pickLang("")).toBe("he");
    expect(pickLang("?lang=en")).toBe("en");
  });
  it("mock flag and canned replies", async () => {
    expect(isMockRequested("?mock=1")).toBe(true);
    expect(isMockRequested("?mock=0")).toBe(false);
    mockReplies["ping"] = "pong";
    expect(await createMockBackend().invoke("ping")).toBe("pong");
    await expect(createMockBackend().invoke("nope")).rejects.toThrow();
  });
});
