/**
 * The menu of a selection (src/overrides/components/dashboard/FileMenu.tsx). Its heading says
 * "2 files"; upstream's "Copy link" and "Make private" took the one under the pointer, and the
 * others stayed public. ("Download": download-zip.test.tsx.)
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

const copied = vi.fn(async (_text: string) => {});
let calls: [string, unknown[]][] = [];

beforeEach(() => {
  copied.mockClear();
  Object.defineProperty(navigator, "clipboard", { value: { writeText: copied }, configurable: true });
  calls = [];
  setActionTransport(async (_module, name, args) => {
    calls.push([name, [...args]]);
    return { ok: args[0] };
  });
});
afterEach(() => setActionTransport(httpTransport));

const tile = (name: string) => screen.getByRole("option", { name });
async function choose(name: string) {
  const item = await screen.findByRole("menuitem", { name });
  await act(async () => void fireEvent.click(item));
  await pause();
}

/** Two files selected, and the menu of one of them open. */
async function open(published: [boolean, boolean]) {
  let ids: string[] = [];
  const panel = await openPanel("/dashboard?all=1", () =>
    page("dashboard", (props) => {
      const [shot, clip] = ["screenshot-1.png", "clip.mp4"].map((name) =>
        props.items.find((i: { filename: string }) => i.filename === name),
      );
      [shot.published, clip.published] = published;
      ids = [shot.id, clip.id];
    }),
  );
  fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
  fireEvent.click(tile("clip.mp4"), { metaKey: true });
  fireEvent.contextMenu(tile("clip.mp4"));
  return { ...panel, ids };
}

describe("the menu of a selection", () => {
  it("copies the link of every file, one to a line", async () => {
    const { view } = await open([true, true]);
    await choose("Copy 2 links");
    const lines = copied.mock.calls[0][0].split("\n");
    expect(lines).toHaveLength(2);
    expect(new Set(lines).size).toBe(2);
    for (const line of lines) expect(line).toMatch(/^https?:\/\/\S+$/);
    await screen.findByText("2 links copied");
    view.unmount();
  });

  /** On a phone the way of a link leads into another app, not through the clipboard. */
  it("hands them to the other apps of a phone", async () => {
    const usual = window.matchMedia;
    const handed = vi.fn(async (_: ShareData) => {});
    Object.defineProperty(navigator, "share", { value: handed, configurable: true });
    // Safari on a Mac has it as well.
    const computer = await open([true, true]);
    await screen.findByRole("menuitem", { name: "Copy 2 links" });
    expect(screen.queryByRole("menuitem", { name: /^Share/ })).toBeNull();
    computer.view.unmount();

    window.matchMedia = (query) => ({ ...usual(query), matches: query === "(pointer: coarse)" });
    const { view } = await open([true, true]);
    await choose("Share 2 links…");
    window.matchMedia = usual;
    delete (navigator as { share?: unknown }).share;
    const [{ text, url }] = handed.mock.calls[0];
    expect(url).toBeUndefined();
    expect(text).toMatch(/^https:\S+\nhttps:\S+$/);
    view.unmount();
  });

  it("makes every file private", async () => {
    const { view, ids } = await open([true, true]);
    expect(screen.queryByRole("menuitem", { name: /public$/ })).toBeNull();
    await choose("Make 2 files private");
    expect(calls).toHaveLength(1);
    expect(calls[0][0]).toBe("publishFiles");
    expect(new Set(calls[0][1][0] as string[])).toEqual(new Set(ids));
    expect(calls[0][1][1]).toBe(false);
    view.unmount();
  });

  it("offers both ways for a mixed one, and says how many files change", async () => {
    const { view, ids } = await open([true, false]);
    await screen.findByRole("menuitem", { name: "Make 1 file private" });
    await choose("Make 1 file public");
    expect(calls).toEqual([["publishFiles", [[ids[1]], true]]]);
    view.unmount();
  });

  it("is a file's own for one file", async () => {
    const { view } = await open([true, true]);
    fireEvent.keyDown(await screen.findByRole("menu"), { key: "Escape" });
    fireEvent.click(await screen.findByRole("button", { name: "Clear" }));
    fireEvent.contextMenu(tile("clip.mp4"));
    await screen.findByRole("menuitem", { name: "Make private" });
    await choose("Copy link");
    expect(copied.mock.calls[0][0].split("\n")).toHaveLength(1);
    view.unmount();
  });
});

/**
 * "All files", and a selection of files that are in folders: the window said that they were
 * loose already, marked "No folder" as their place, and would not take them out of there.
 */
describe("moving a selection", () => {
  const FOLDERS = ["f1", "f2"];
  const openWith = async (folders: [string | null, string | null]) => {
    setActionTransport(async (_module, name, args) => {
      if (name === "listFolders") {
        return { ok: FOLDERS.map((id) => ({ id, parentId: null, name: id, slug: id, isPublic: false, count: 1 })) };
      }
      calls.push([name, [...args]]);
      return { ok: { moved: 2 } };
    });
    const { view } = await openPanel("/dashboard?all=1", () =>
      page("dashboard", (props) => {
        const names = ["screenshot-1.png", "clip.mp4"];
        props.items = props.items.filter((i: { filename: string }) => names.includes(i.filename));
        names.forEach((name, n) => {
          props.items.find((i: { filename: string }) => i.filename === name).folderId = folders[n];
        });
      }),
    );
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    return view;
  };
  const inTheWindow = async () => {
    const window = await screen.findByRole("dialog");
    await within(window).findByText("f1");
    const move = () => within(window).getByRole("button", { name: "Move 2 files" }) as HTMLButtonElement;
    const row = (name: RegExp) => within(window).getByRole("button", { name });
    return { move, row };
  };

  it.each([
    ["their folder", ["f1", "f1"]],
    ["several folders", ["f1", "f2"]],
  ] as const)("takes them out of %s, from the menu", async (_what, folders) => {
    const view = await openWith([...folders]);
    fireEvent.contextMenu(tile("clip.mp4"));
    await choose("Move 2 files to folder…");
    const { move, row } = await inTheWindow();
    // Nothing to do until something else is chosen.
    expect(move().disabled).toBe(true);
    expect(row(/^No folder/).textContent).not.toContain("Current");
    fireEvent.click(row(/^No folder/));
    expect(move().disabled).toBe(false);
    await act(async () => void fireEvent.click(move()));
    await pause();
    expect(calls).toEqual([["moveFiles", [expect.any(Array), null]]]);
    view.unmount();
  });

  it("takes them out of several folders, from the bar", async () => {
    const view = await openWith(["f1", "f2"]);
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: /^Move/ })));
    const { move, row } = await inTheWindow();
    fireEvent.click(row(/^No folder/));
    expect(move().disabled).toBe(false);
    view.unmount();
  });

  it("still knows where loose files are", async () => {
    const view = await openWith([null, null]);
    fireEvent.contextMenu(tile("clip.mp4"));
    await choose("Move 2 files to folder…");
    const { move, row } = await inTheWindow();
    expect([move().disabled, row(/^No folder/).textContent]).toEqual([true, expect.stringContaining("Current")]);
    view.unmount();
  });
});

/**
 * One file: upstream's "Make private" calls `togglePublish`, which turns round whatever it
 * finds. A file that the app, or another tab, had hidden since became public.
 */
describe("Make private, of one file", () => {
  const shot = () =>
    page("dashboard", (props) => {
      props.items = props.items.filter((i: { filename: string }) => i.filename === "screenshot-1.png");
      props.items[0].published = true;
    });

  it("makes it private from the menu", async () => {
    const { view } = await openPanel("/dashboard?all=1", shot);
    fireEvent.contextMenu(tile("screenshot-1.png"));
    await choose("Make private");
    expect(calls).toEqual([["publishFiles", [[expect.any(String)], false]]]);
    await screen.findByText("File set to private");
    view.unmount();
  });

  it("makes it private from the details", async () => {
    const { view } = await openPanel("/dashboard?all=1", shot);
    const file = tile("screenshot-1.png");
    fireEvent.focus(file);
    fireEvent.keyDown(file, { key: "Enter" });
    const drawer = await screen.findByRole("dialog");
    await act(async () => void fireEvent.click(within(drawer).getByRole("button", { name: "Make private" })));
    await pause();
    expect(calls).toEqual([["publishFiles", [[expect.any(String)], false]]]);
    await screen.findByText("File set to private");
    view.unmount();
  });

  it("says so when the file is gone", async () => {
    setActionTransport(async () => ({ ok: [] }));
    const { view } = await openPanel("/dashboard?all=1", shot);
    fireEvent.contextMenu(tile("screenshot-1.png"));
    await choose("Make private");
    await screen.findByText("Couldn't change visibility");
    view.unmount();
  });
});
