/**
 * A phone: nothing is dragged, dropped, clicked twice or with another button there. The pages
 * of the library told it to do all of that, and nothing about what a finger does instead.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act } from "@testing-library/react";
import { openPanel, page, pause } from "./panel";

const usual = window.matchMedia;
/** A connection drops on a phone as well. */
const FOR_A_MOUSE = /\bdrag|drop files|drop anywhere|right-click|double-click|clipboard/i;
const FOLDER = "/dashboard?folder=11111111-1111-4111-8111-111111111111";

/** What a page says under its heading and below, without the menus around it. */
async function said(address: string, source: ReturnType<typeof page>): Promise<string> {
  const panel = await openPanel(address, () => source);
  if (address === "/dashboard/upload") {
    const shown = () => panel.view.container.querySelector(".uppy-Dashboard")?.textContent ?? "";
    for (let i = 0; i < 1000 && !/browse|choose/i.test(shown()); i++) await act(async () => pause(20));
  }
  return panel.view.container.querySelector("main")!.textContent!;
}

/** The pages that spoke of dragging. */
const pages: [string, string, () => ReturnType<typeof page>][] = [
  ["the folders", "/dashboard/folders", () => page("dashboard-folders")],
  [
    "an account without folders",
    "/dashboard/folders",
    () => page("dashboard-folders", (props) => void Object.assign(props, { children: [], totalFolders: 0 })),
  ],
  ["the files of a folder", FOLDER, () => page("dashboard-list-folder")],
  [
    "an empty folder",
    FOLDER,
    () =>
      page(
        "dashboard-list-folder",
        (props) => void Object.assign(props, { items: [], filtering: false, result: { total: 0, page: 1, perPage: 30 } }),
      ),
  ],
  ["the page to upload on", "/dashboard/upload", () => page("dashboard-upload")],
];

describe("with a mouse", () => {
  it.each(pages)("%s speaks of dragging", async (_name, address, source) => {
    expect(await said(address, source())).toMatch(FOR_A_MOUSE);
  });
});

describe("with a finger", () => {
  beforeEach(() => {
    window.matchMedia = (query) => ({ ...usual(query), matches: query.includes("coarse") });
  });
  afterEach(() => void (window.matchMedia = usual));

  it.each(pages)("%s does not", async (_name, address, source) => {
    expect(await said(address, source())).not.toMatch(FOR_A_MOUSE);
  });
});
