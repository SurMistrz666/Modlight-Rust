/**
 * Folders in the panel (src/overrides/components/dashboard/{FolderTree,FolderBrowser,Toolbar,
 * EmptyState}.tsx). Each test tells what the page said or did instead.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import type { PagePayload } from "../src/runtime/payload";
import { openPanel, page, pause } from "./panel";

const DOCS = "33333333-3333-4333-8333-333333333333";
const SHOTS = "11111111-1111-4111-8111-111111111111";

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
    answer = () => ({ moved: 2 });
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
    return calls.filter(([name]) => name === "moveUploadsToFolder");
  }

  // Nothing happened, and nothing was said: the folder of the one file under the pointer was
  // taken for the folder of them all.
  it.each(["grid", "list"] as const)("moves a selection from several folders (%s)", async (view) => {
    const moved = await drag([DOCS, SHOTS], "screenshot-1.png", view);
    expect(moved).toHaveLength(1);
    expect(moved[0][1][0]).toHaveLength(2);
    expect(moved[0][1][1]).toBe(DOCS);
  });

  it("still does nothing for files that are all there", async () => {
    expect(await drag([DOCS, DOCS], "clip.mp4")).toEqual([]);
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
