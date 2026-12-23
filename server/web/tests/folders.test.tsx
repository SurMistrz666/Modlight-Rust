/**
 * Folders in the panel (src/overrides/components/dashboard/{FolderTree,FolderBrowser,Toolbar,
 * EmptyState}.tsx). Each test tells what the page said or did instead.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { MASKED_SERVER_ERROR } from "../src/runtime/errors";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import type { PagePayload } from "../src/runtime/payload";
import { openPanel, page, pause } from "./panel";

const DOCS = "33333333-3333-4333-8333-333333333333";
const SHOTS = "11111111-1111-4111-8111-111111111111";
/** Inside "Screenshots". */
const YEAR = "22222222-2222-4222-8222-222222222222";

let calls: [string, unknown[]][] = [];
let answer: (name: string, args: unknown[]) => unknown = () => null;
beforeEach(() => {
  calls = [];
  answer = () => null;
  setActionTransport(async (_module, name, args) => {
    calls.push([name, [...args]]);
    return { ok: answer(name, args), revalidate: true };
  });
});
afterEach(() => {
  vi.useRealTimers();
  setActionTransport(httpTransport);
});

type Node = { id: string; name: string; slug: string; isPublic: boolean; children: Node[] };
/** The folder of the sidebar with this id, to be changed. */
function inSidebar(payload: PagePayload, id: string): Node {
  const { sidebar } = (payload as any).layouts["(app)"];
  const walk = (nodes: Node[]): Node | undefined =>
    nodes.map((n) => (n.id === id ? n : walk(n.children))).find(Boolean);
  return walk(sidebar.folders)!;
}

async function choose(name: string | RegExp) {
  const item = await screen.findByRole("menuitem", { name });
  await act(async () => void fireEvent.click(item));
  await pause();
}

describe("the share window of a folder", () => {
  // Said "Only you can see this folder" of a folder that had just become a public gallery,
  // showed no link, and the next click made it public again instead of private.
  it("shows, from the sidebar, what the switch did, and takes it back", async () => {
    let isPublic = false;
    answer = (name, args) => {
      if (name === "setFolderVisibility") isPublic = args[1] as boolean;
      return null;
    };
    const { view } = await openPanel("/dashboard?all=1", () => {
      const payload = page("dashboard");
      inSidebar(payload, DOCS).isPublic = isPublic;
      return payload;
    });
    const row = screen.getByRole("link", { name: "Docs" }).parentElement!;
    fireEvent.contextMenu(row);
    await choose("Share publicly…");
    const window = await screen.findByRole("dialog");
    const toggle = () => within(window).getByRole("switch");
    expect(toggle().getAttribute("aria-checked")).toBe("false");

    await act(async () => void fireEvent.click(toggle()));
    await waitFor(() => expect(toggle().getAttribute("aria-checked")).toBe("true"));
    expect((within(window).getByRole("textbox") as HTMLInputElement).value).toMatch(/\/a\/alicja\/docs$/);

    await waitFor(() => expect((toggle() as HTMLButtonElement).disabled).toBe(false));
    await act(async () => void fireEvent.click(toggle()));
    await waitFor(() => expect(toggle().getAttribute("aria-checked")).toBe("false"));
    expect(calls.map(([name, args]) => [name, args[1]])).toEqual([
      ["setFolderVisibility", true],
      ["setFolderVisibility", false],
    ]);
    view.unmount();
  });

  // Offered `/a/alicja/docs`, the address of ANOTHER folder called "Docs": the server gives the
  // second one `docs-2` when it is made public.
  it("offers, among the folders, the address the folder was given", async () => {
    let shared = false;
    answer = (name) => {
      if (name === "setFolderVisibility") shared = true;
      return null;
    };
    const { view } = await openPanel("/dashboard/folders", () =>
      page("dashboard-folders", (props) => {
        const folder = props.children.find((f: { id: string }) => f.id === DOCS);
        Object.assign(folder, shared ? { isPublic: true, slug: "docs-2" } : { isPublic: false, slug: "docs" });
      }),
    );
    fireEvent.contextMenu(screen.getByRole("option", { name: "Docs" }));
    await choose("Share publicly…");
    const window = await screen.findByRole("dialog");
    await act(async () => void fireEvent.click(within(window).getByRole("switch")));
    const link = (await within(window).findByRole("textbox")) as HTMLInputElement;
    expect(link.value).toMatch(/\/a\/alicja\/docs-2$/);
    view.unmount();
  });
});

/** What a drag writes and a drop reads. */
function dataTransfer() {
  const data = new Map<string, string>();
  return {
    setData: (type: string, value: string) => void data.set(type, value),
    getData: (type: string) => data.get(type) ?? "",
    get types() {
      return [...data.keys()];
    },
    setDragImage: () => {},
    effectAllowed: "",
    dropEffect: "",
  };
}

describe("dragging files onto a folder", () => {
  /** Drags the selected files by `grabbed` onto the folder "Docs" of the sidebar. */
  async function drag(folders: [string | null, string | null], grabbed: string, view: "grid" | "list" = "grid") {
    answer = () => ({ moved: 2, from: [] });
    const names = ["screenshot-1.png", "clip.mp4"];
    const panel = await openPanel(`/dashboard?all=1&view=${view}`, () =>
      page("dashboard", (props) => {
        props.view = view;
        names.forEach((name, n) => {
          props.items.find((i: { filename: string }) => i.filename === name).folderId = folders[n];
        });
      }),
    );
    const tile = (name: string) =>
      view === "grid" ? screen.getByRole("option", { name }) : screen.getByText(name).closest("tr")!;
    for (const name of names) fireEvent.click(tile(name), { metaKey: true });
    const dt = dataTransfer();
    fireEvent.dragStart(tile(grabbed), { dataTransfer: dt });
    fireEvent.drop(screen.getByRole("link", { name: "Docs" }).parentElement!, { dataTransfer: dt });
    await pause();
    panel.view.unmount();
    return calls.filter(([name]) => name === "moveFiles");
  }

  // Nothing happened, and nothing was said: the folder of the one file under the pointer was
  // taken for the folder of them all.
  it.each(["grid", "list"] as const)("moves a selection from several folders (%s)", async (view) => {
    const moved = await drag([DOCS, SHOTS], "screenshot-1.png", view);
    expect(moved).toHaveLength(1);
    expect(moved[0][1][0]).toHaveLength(2);
    expect(moved[0][1][1]).toBe(DOCS);
  });

  // Let go over the wrong folder they had to be looked for there and moved back one folder at
  // a time. Where each of them was the server says: the page may be an hour old.
  it("takes it back, each file to where it was", async () => {
    const panel = await openPanel("/dashboard?all=1", () => page("dashboard", () => {}));
    const dt = dataTransfer();
    fireEvent.dragStart(screen.getByRole("option", { name: "clip.mp4" }), { dataTransfer: dt });
    const from = [
      { folderId: null, ids: ["a", "b"] },
      { folderId: SHOTS, ids: ["c"] },
    ];
    answer = () => ({ moved: 3, from });
    fireEvent.drop(screen.getByRole("link", { name: "Docs" }).parentElement!, { dataTransfer: dt });
    const undo = await screen.findByRole("button", { name: "Undo" });
    calls.length = 0;
    // The folder of the third is not there any more.
    answer = (_name, [ids, to]) => {
      if (to === SHOTS) throw new Error("Folder not found");
      return { moved: (ids as string[]).length, from: [] };
    };
    fireEvent.click(undo);
    await screen.findByText("2 files are back where they were");
    await screen.findByText(/^Couldn't move the file back/);
    expect(calls.filter(([name]) => name === "moveFiles")).toEqual([
      ["moveFiles", [["a", "b"], null]],
      ["moveFiles", [["c"], SHOTS]],
    ]);
    panel.view.unmount();
  });

  it("still does nothing for files that are all there", async () => {
    expect(await drag([DOCS, DOCS], "clip.mp4")).toEqual([]);
  });
});

// The server could move a folder all along, and nothing in the panel asked it to.
describe("moving a folder", () => {
  const moves = () => calls.filter(([name]) => name === "moveFolder").map(([, args]) => args);
  /** A folder's row in the sidebar. */
  const row = (id: string) => document.querySelector(`a[href="/dashboard?folder=${id}"]`)!.parentElement!;
  const tile = (name: string) => screen.getByRole("option", { name });
  const button = (name: string, where: ParentNode = document) =>
    [...where.querySelectorAll("button")].find((b) => b.textContent!.startsWith(name))!;
  const click = async (element: Element) => {
    await act(async () => void fireEvent.click(element));
    await pause();
  };
  const said = (text: string) => waitFor(() => expect(document.body.textContent).toContain(text));
  /** The second level of the sidebar's folders, which is closed at first. */
  const unfold = () => click(document.querySelector('button[aria-label="Expand"]')!);

  const folder = (id: string, name: string, parentId: string | null = null) => ({
    ...{ id, name, parentId, slug: name.toLowerCase(), isPublic: false, count: 1 },
  });
  const ALL = [folder(SHOTS, "Screenshots"), folder(YEAR, "2026", SHOTS), folder(DOCS, "Docs")];

  /** "Move to…" from the menu of "Screenshots", with these folders in the account. */
  async function ask(folders: unknown[]) {
    answer = (name) => (name === "listFolders" ? folders : null);
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.contextMenu(row(SHOTS));
    await choose("Move to…");
    const window = await waitFor(() => {
      const found = document.querySelector('[role="dialog"]')!;
      expect(button("Docs", found)).toBeDefined();
      return found;
    });
    return { view, window };
  }

  it("asks where to, and takes it back", async () => {
    const { view, window } = await ask(ALL);
    // Neither itself nor what it holds; and it is at the top already.
    expect([button("Screenshots", window), button("2026", window)]).toEqual([undefined, undefined]);
    expect(button("Top level", window).textContent).toContain("Current");
    expect(button("Move folder", window).disabled).toBe(true);
    await click(button("Docs", window));
    await click(button("Move folder", window));
    expect(moves()).toEqual([[SHOTS, DOCS]]);
    await said("Screenshots is now in Docs");
    await click(button("Undo"));
    expect(moves()[1]).toEqual([SHOTS, null]);
    await said("Screenshots is back where it was");
    view.unmount();
  });

  // The tenth day stood before the second.
  it("lists the folders in the order of their numbers", async () => {
    const days = ["Day 10", "Day 2"].map((name, n) => folder(`${n}`.repeat(8) + YEAR.slice(8), name, DOCS));
    const { view, window } = await ask([...days, ...ALL]);
    const names = [...window.querySelectorAll("button")].map((b) => b.textContent!);
    expect(names.filter((name) => /^Da|^Do/.test(name)).map((name) => name.slice(0, 5))).toEqual([
      ...["Docs1", "Day 2", "Day 1"],
    ]);
    view.unmount();
  });

  it("offers no place too deep for what the folder holds", async () => {
    const ids = [1, 2, 3, 4, 5, 6, 7].map((n) => `${n}`.repeat(8) + "-0000-4000-8000-000000000000");
    const { view, window } = await ask([
      ...ALL,
      ...ids.map((id, n) => folder(id, `level ${n + 1}`, ids[n - 1] ?? null)),
    ]);
    // "Screenshots" and the folder in it are two levels, and there are eight at most.
    expect([6, 7].map((n) => button(`level ${n}`, window).disabled)).toEqual([false, true]);
    view.unmount();
  });

  /** Drags one thing onto another; whether the page would have taken it. */
  function drag(from: Element, to: Element): boolean {
    const dt = dataTransfer();
    fireEvent.dragStart(from, { dataTransfer: dt });
    fireEvent.dragEnter(to, { dataTransfer: dt });
    const taken = !fireEvent.dragOver(to, { dataTransfer: dt });
    fireEvent.drop(to, { dataTransfer: dt });
    fireEvent.dragEnd(from, { dataTransfer: dt });
    return taken;
  }

  it("drags in the sidebar", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    await unfold();
    const heading = button("Your folders").parentElement!;
    // Into itself, into its own folder, and where it is already: nothing to do.
    expect(drag(row(SHOTS), row(SHOTS))).toBe(false);
    expect(drag(row(SHOTS), row(YEAR))).toBe(false);
    expect(drag(row(YEAR), row(SHOTS))).toBe(false);
    expect(drag(row(DOCS), heading)).toBe(false);
    expect(moves()).toEqual([]);
    expect(drag(row(YEAR), row(DOCS))).toBe(true);
    await pause();
    expect(drag(row(YEAR), heading)).toBe(true);
    await pause();
    expect(moves()).toEqual([
      [YEAR, DOCS],
      [YEAR, null],
    ]);
    view.unmount();
  });

  it("drags among the tiles, and from there into the sidebar", async () => {
    const { view } = await openPanel("/dashboard/folders", () => page("dashboard-folders"));
    expect(drag(tile("Docs"), tile("Docs"))).toBe(false);
    expect(drag(tile("Docs"), tile("Screenshots"))).toBe(true);
    await pause();
    // The tiles do not know what lies in what; the sidebar does.
    await unfold();
    expect(drag(tile("Screenshots"), row(YEAR))).toBe(false);
    expect(drag(tile("Docs"), row(YEAR))).toBe(true);
    await pause();
    expect(moves()).toEqual([
      [DOCS, SHOTS],
      [DOCS, YEAR],
    ]);
    view.unmount();
  });

  it("drags a tile up, to the line above the folders", async () => {
    const { view } = await openPanel(`/dashboard/folders?folder=${SHOTS}`, () =>
      page("dashboard-folders", (props) => {
        const { id, name, slug } = folder(SHOTS, "Screenshots");
        props.current = { id, name, slug, isPublic: false, count: 12, size: 1 };
        props.breadcrumb = [{ id, name, slug }];
        props.children = [{ ...props.children[1], ...folder(YEAR, "2026", SHOTS) }];
      }),
    );
    const line = document.querySelector('nav[aria-label="Current location"]')!;
    expect(drag(tile("2026"), line.querySelector('a[href="/dashboard/folders"]')!)).toBe(true);
    await pause();
    expect(moves()).toEqual([[YEAR, null]]);
    view.unmount();
  });

  // The server's words are masked in production, and only "Couldn't move the folder" was left.
  it("says why not", async () => {
    let reason: string | undefined = "too-deep";
    setActionTransport(async () => ({ error: { message: MASKED_SERVER_ERROR, digest: "1", reason } }));
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    drag(row(DOCS), row(SHOTS));
    await said("Folders can be nested at most 8 levels deep.");
    reason = undefined;
    drag(row(DOCS), row(SHOTS));
    await said("Couldn't move the folder. Try again.");
    view.unmount();
  });
});

describe("the list of all files", () => {
  // The file left the list as if it had been thrown away, until the list came back: "all
  // files" was told that it was "Unsorted".
  it("keeps a file that is moved into a folder", async () => {
    let done: (value: unknown) => void = () => {};
    setActionTransport(async (_module, name) => {
      if (name === "listFolders") {
        return { ok: [{ id: DOCS, parentId: null, name: "Docs", slug: "docs", isPublic: false, count: 1 }] };
      }
      return new Promise((resolve) => (done = () => resolve({ ok: { moved: 1 }, revalidate: true })));
    });
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.contextMenu(screen.getByRole("option", { name: "clip.mp4" }));
    await choose("Move to folder…");
    const window = await screen.findByRole("dialog");
    fireEvent.click(await within(window).findByRole("button", { name: /^Docs/ }));
    await act(async () => void fireEvent.click(within(window).getByRole("button", { name: /^Move/ })));
    await pause();
    expect(screen.queryByRole("option", { name: "clip.mp4", hidden: true })).not.toBeNull();
    await act(async () => done(null));
    await pause();
    view.unmount();
  });
});

describe("an empty page of the library", () => {
  const emptied = (change: (props: Record<string, any>) => void) =>
    page("dashboard", (props) => {
      props.items = [];
      props.result = { total: 0, page: 1, perPage: 30 };
      change(props);
    });
  const href = (name: string) => screen.getByRole("link", { name }).getAttribute("href");

  // "No files yet. Upload your first file": of a library whose files are all in folders.
  it("does not say that there are no files when every one is in a folder", async () => {
    const { view } = await openPanel("/dashboard?folder=none", () => emptied((p) => (p.folderId = null)));
    expect(screen.queryByText("No files yet")).toBeNull();
    screen.getByText("No loose files");
    expect(href("Browse all files")).toBe("/dashboard?all=1");
    view.unmount();
  });

  // Led out of "Unsorted", to all files.
  it("clears the filters where they are", async () => {
    const { view } = await openPanel("/dashboard?folder=none&search=x", () =>
      emptied((p) => Object.assign(p, { folderId: null, search: "x", filtering: true })),
    );
    expect(href("Clear filters")).toBe("/dashboard?folder=none");
    view.unmount();
  });

  // Led to the folders: that is where a bare /dashboard goes once there are any.
  it("shows all files from an empty folder", async () => {
    const { view } = await openPanel(`/dashboard?folder=${DOCS}`, () =>
      emptied((p) => {
        p.folderId = DOCS;
        p.currentFolder = { id: DOCS, name: "Docs", slug: "docs", isPublic: false };
      }),
    );
    expect(href("Browse all files")).toBe("/dashboard?all=1");
    view.unmount();
  });
});

describe("the toolbar of an open folder", () => {
  const openWith = (query: string, change: (props: Record<string, any>) => void = () => {}) =>
    openPanel(`/dashboard?${query}`, () => page("dashboard", change));
  const upload = () =>
    screen.getAllByRole("link", { name: "Upload" }).map((a) => a.getAttribute("href"));

  // Uploaded into the account's default folder, or into none.
  it("uploads into the folder", async () => {
    const inside = await openWith(`folder=${DOCS}`, (p) => (p.folderId = DOCS));
    expect(upload()).toContain(`/dashboard/upload?folder=${DOCS}`);
    inside.view.unmount();
    const all = await openWith("all=1");
    expect(upload()).toContain("/dashboard/upload");
    all.view.unmount();
  });

  // Sent "2026-12-23", which the server took for its own day, in UTC: what was uploaded in the
  // first hour of a day in Warsaw was not from "Today".
  it("begins today at the reader's midnight", async () => {
    const { view, router } = await openWith("all=1");
    fireEvent.click(screen.getByRole("button", { name: "Filters" }));
    await act(async () => void fireEvent.click(await screen.findByRole("button", { name: "Today" })));
    await waitFor(() => expect(router.state.location.search).toContain("after="));
    const after = new URLSearchParams(router.state.location.search).get("after")!;
    const midnight = new Date();
    midnight.setHours(0, 0, 0, 0);
    expect(after).toBe(midnight.toISOString());
    view.unmount();
  });

  it("names the day of a date that is no preset", async () => {
    const day = new Date(2026, 2, 4);
    const { view } = await openWith(`all=1&after=${day.toISOString()}`, (p) =>
      Object.assign(p, { rawAfter: day.toISOString(), filtering: true }),
    );
    screen.getByText("Since 2026-03-04");
    view.unmount();
  });
});
