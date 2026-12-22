/** Uppy's own window in the panel's language. */
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import Uppy from "@uppy/core";
import { POLISH, polishForm, uppyWords } from "../src/library/uppy-words";
import { fixtureMessages } from "../src/fixtures/source";
import { openPanel, page, pause } from "./panel";

const require = createRequire(import.meta.url);

/** The English words of a package, as it ships them. */
async function shipped(name: string): Promise<Record<string, string | Record<number, string>>> {
  const root = path.dirname(require.resolve(`${name}/package.json`));
  const file = pathToFileURL(path.join(root, "lib", "locale.js")).href;
  return (await import(/* @vite-ignore */ file)).default.strings;
}

const forms = (words: string | Record<number, string>) =>
  typeof words === "string" ? [words] : Object.values(words);
const holes = (text: string) => [...text.matchAll(/%\{(\w+)\}/g)].map((m) => m[1]).sort();

describe("Uppy's words", () => {
  /** Only what its cloud sources say (Google Drive and the like) is left in English. */
  it("has a Polish word for every English one", async () => {
    const dashboard = await shipped("@uppy/dashboard");
    const core = await shipped("@uppy/core");
    const cloud =
      /companion|auth|provider|noFilesFound|noSearchResults|selectX|FolderNamed|logOut|logIn|pick|[fF]ilter|loadedXFiles|signIn|[sS]earch/;
    const missing = Object.keys({ ...core, ...dashboard }).filter((key) => !(key in POLISH.strings));
    expect(missing.filter((key) => !cloud.test(key))).toEqual([]);
    for (const [key, words] of Object.entries(POLISH.strings)) {
      const english = { ...core, ...dashboard }[key];
      expect(english, `${key} is no word of Uppy's`).toBeDefined();
      const allowed = new Set(forms(english).flatMap(holes));
      for (const text of forms(words)) {
        for (const hole of holes(text)) expect(allowed, `${key}: %{${hole}}`).toContain(hole);
      }
    }
  });

  it("counts files the Polish way", () => {
    const counts = [1, 2, 4, 5, 11, 12, 14, 21, 22, 25, 101, 102, 112, 122];
    expect(counts.map(polishForm)).toEqual([0, 1, 1, 2, 2, 2, 2, 2, 1, 2, 2, 1, 2, 1]);
  });

  it("changes with the language, and back", () => {
    const uppy = new Uppy();
    uppy.setOptions({ locale: uppyWords("pl") as never });
    expect(uppy.i18n("uploadXFiles", { smart_count: 22 })).toBe("Wyślij 22 pliki");
    expect(uppy.i18n("noDuplicates", { fileName: "a.png" })).toBe("Plik „a.png” jest już na liście");
    uppy.setOptions({ locale: uppyWords("en") as never });
    expect(uppy.i18n("noDuplicates", { fileName: "a.png" })).toMatch(/^Cannot add the duplicate file/);
  });

  /** The upload page of a Polish panel said "Drop files here or browse files". */
  it("is what the upload page shows", async () => {
    const upload = page("dashboard-upload");
    const { root } = (upload as { layouts: Record<string, any> }).layouts;
    root.locale = "pl";
    root.messages = fixtureMessages("pl");
    const panel = await openPanel("/dashboard/upload", () => upload);
    const shown = () => panel.view.container.querySelector(".uppy-Dashboard")?.textContent ?? "";
    for (let i = 0; i < 1000 && !shown().includes("wybierz"); i++) await pause(20);
    expect(shown()).toContain("Upuść pliki tutaj albo wybierz pliki");
    expect(shown()).not.toMatch(/browse|drop files/i);
  });
});
