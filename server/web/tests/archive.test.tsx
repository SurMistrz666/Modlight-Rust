/** The page of a ZIP: what is in it (src/viewer/ArchiveView.tsx). */
import { afterEach, expect, it } from "vitest";
import { cleanup, fireEvent } from "@testing-library/react";
import { treeOf, type ArchiveList } from "../src/viewer/ArchiveView";
import { openPanel, page } from "./panel";

afterEach(cleanup);

const zip = (archive: ArchiveList | null) =>
  openPanel("/alicja/x", () =>
    page("media", (props) =>
      Object.assign(props.viewer, {
        filename: "wakacje.zip",
        mimeType: "application/zip",
        ext: "zip",
        archive,
      }),
    ),
  );
const words = () => document.querySelector('[data-stage="words"]')?.textContent ?? "";

it("shows the folders and files of an archive", async () => {
  await zip({
    files: [
      { path: "Dzień 10/morze.jpg", size: 3 * 1024 * 1024 },
      { path: "opis.txt", size: 12 },
      { path: "Dzień 2/film.mp4", size: 40 * 1024 * 1024 },
      { path: "Dzień 2/góry/szczyt.jpg", size: 1024 },
    ],
    count: 4,
    size: 43 * 1024 * 1024 + 1036,
    locked: true,
  });
  const rows = [...document.querySelectorAll("[data-stage] li")].map((row) => row.textContent!);
  // Folders first, and the second day before the tenth.
  expect(rows[0]).toMatch(/^Dzień 2/);
  expect(rows[1]).toMatch(/^góry/);
  expect(rows[2]).toMatch(/^szczyt\.jpg/);
  expect(rows[3]).toMatch(/^film\.mp4.*40\.0 MB/);
  expect(rows[4]).toMatch(/^Dzień 10/);
  expect(rows.at(-1)).toMatch(/^opis\.txt.*12 B/);
  expect(words()).toMatch(/4 (pliki|files) · 43\.0 MB/);
  expect(words()).toMatch(/hasło|password/);

  // So few are all open, and each folder closes.
  const folders = [...document.querySelectorAll<HTMLDetailsElement>("[data-stage] details")];
  expect(folders.map((folder) => folder.open)).toEqual([true, true, true]);
  fireEvent.click(folders[0].querySelector("summary")!);
  expect(folders[0].open).toBe(false);
});

it("opens the way to the files of a large one, and says how many it leaves out", async () => {
  const files = Array.from({ length: 1000 }, (_, i) => ({ path: `gra/dane/${i % 7}/${i}.bin`, size: 1 }));
  await zip({ files, count: 23410, size: null, locked: false });
  const folders = [...document.querySelectorAll<HTMLDetailsElement>("[data-stage] details")];
  expect(folders.map((folder) => folder.open)).toEqual([true, true, ...Array(7).fill(false)]);
  expect(words()).toMatch(/23\s410 pozycji|23,410 items/);
  expect(words()).toMatch(/1000|1,000/);
});

it("keeps the page of a file whose contents cannot be told", async () => {
  await zip(null);
  expect(words()).toBe("");
  expect(document.body.textContent).toContain("wakacje.zip");
});

it("does not nest as deep as an archive says", () => {
  const { folders } = treeOf([{ path: `${"a/".repeat(20_000)}b.txt`, size: 1 }]);
  let [deep, at] = [0, folders];
  while (at.size) [deep, at] = [deep + 1, [...at.values()][0].folders];
  expect(deep).toBe(20);
});
