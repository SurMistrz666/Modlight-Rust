/**
 * A picture no browser draws and the server makes no thumbnail of (an iPhone's HEIC, an SVG,
 * which is served as text, a PSD) is shown as what it is: a mark with its type. Only the tiles
 * of the library did so. In a public folder, on a profile, in the list, the trash, the
 * duplicates and the details its place stayed an empty rectangle, for which the browser had
 * loaded the whole original: that is what `raw?w=` answers when there is no thumbnail.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, screen } from "@testing-library/react";
import { openPanel, page } from "./panel";

afterEach(cleanup);

/** What an iPhone sends. */
const PHOTO = { filename: "IMG_0042.heic", ext: "heic", mimeType: "image/heic", blurhash: null };
const LOGO = { filename: "logo.svg", ext: "svg", mimeType: "image/svg+xml", blurhash: null };

/** Everything the page loads of the file with this code. */
const loaded = (code: string) =>
  [...document.querySelectorAll("img[src], video[src], source[src]")]
    .map((el) => el.getAttribute("src")!)
    .filter((src) => src.includes(`/${code}/`));

/** Where each page keeps its files. */
const PLACES: [string, string, string, (props: any) => any][] = [
  ["a public profile", "/u/alicja", "user-gallery", (p) => p.items[0]],
  ["a public folder", "/a/alicja/screenshots", "album", (p) => p.tiles[0]],
  ["the library as a list", "/dashboard?all=1", "dashboard", (p) => ((p.view = "list"), p.items[0])],
  ["the library as tiles", "/dashboard?all=1", "dashboard", (p) => ((p.view = "grid"), p.items[0])],
  ["the trash", "/dashboard/trash", "dashboard-trash", (p) => p.items[0]],
  ["the duplicates", "/dashboard/duplicates", "dashboard-duplicates", (p) => p.scan.groups[0].files[0]],
];

describe.each(PLACES)("%s", (_place, at, fixture, file) => {
  it.each([PHOTO, LOGO])("draws a mark for $filename and loads nothing for it", async (like) => {
    let code = "";
    await openPanel(at, () => page(fixture, (props) => void (code = Object.assign(file(props), like).code)));
    expect(screen.getAllByText(like.filename).length).toBeGreaterThan(0);
    expect(loaded(code)).toEqual([]);
  });

  it("still shows a picture that can be shown", async () => {
    let code = "";
    await openPanel(at, () => page(fixture, (props) => void (code = file(props).code)));
    expect(loaded(code).length).toBeGreaterThan(0);
  });
});

describe("a public folder", () => {
  it("says what a file is when its thumbnail does not come", async () => {
    await openPanel("/a/alicja/screenshots", () => page("album"));
    const tile = screen.getByRole("link", { name: /screenshot-1\.png/ });
    expect(tile.querySelector("svg")).toBeNull();
    fireEvent.error(tile.querySelector("img")!);
    expect(tile.querySelector("img")).toBeNull();
    expect(tile.querySelector("svg")).not.toBeNull();
  });
});

describe("the details of a file", () => {
  it("draw a mark for a photo of an iPhone", async () => {
    let code = "";
    await openPanel("/dashboard?all=1", () => page("dashboard", (p) => void (code = Object.assign(p.items[0], PHOTO).code)));
    fireEvent.click(screen.getByRole("option", { name: PHOTO.filename }));
    const details = await screen.findByRole("dialog", undefined, { timeout: 3000 });
    expect(details.textContent).toContain(PHOTO.filename);
    expect(loaded(code)).toEqual([]);
  });
});
