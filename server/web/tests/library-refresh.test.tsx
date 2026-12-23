/**
 * What a refresh may not take away. Every action, and every finished upload, brings the page's
 * data again; upstream started over with each: the selection was gone, the open details were
 * another file's, and a search box forgot the letters typed since.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

afterEach(() => setActionTransport(httpTransport));

type Item = { id: string; filename: string; code: string };

/** The library with these files on top of / instead of the fixture's. */
function library(edit: (items: Item[]) => Item[], fixture = "dashboard") {
  return page(fixture, (props) => {
    props.items = edit(props.items);
  });
}
const another = (items: Item[]): Item[] => [
  { ...items[0], id: "bbbbbbbb-0000-4000-8000-000000000001", code: "just-in", filename: "just-in.png" },
  ...items,
];
const tile = (name: string) => screen.getByRole("option", { name });
const bar = () => screen.queryByRole("region", { name: "Bulk actions" });

describe("a refresh of the library", () => {
  it("keeps the files that are selected, without the ones that are gone", async () => {
    let edit = (items: Item[]) => items;
    const { view, refresh } = await openPanel("/dashboard?all=1", () => library((items) => edit(items)));
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    expect(bar()?.textContent).toContain("2");

    edit = another;
    await refresh();
    expect(tile("just-in.png").getAttribute("aria-selected")).toBe("false");
    expect(tile("screenshot-1.png").getAttribute("aria-selected")).toBe("true");
    expect(bar()?.textContent).toContain("2");

    edit = (items) => items.filter((i) => i.filename !== "clip.mp4");
    await refresh();
    expect(bar()?.textContent).toContain("1");
    edit = (items) => items.filter((i) => i.filename !== "clip.mp4" && i.filename !== "screenshot-1.png");
    await refresh();
    expect(bar()).toBeNull();
    view.unmount();
  });

  for (const [view, start] of [
    ["grid", "/dashboard?all=1"],
    ["list", "/dashboard?all=1&view=list"],
  ] as const) {
    it(`leaves the open details with their file (${view})`, async () => {
      let edit = (items: Item[]) => items;
      const source = () => {
        const payload = library((items) => edit(items));
        (payload as unknown as { props: { view: string } }).props.view = view;
        return payload;
      };
      const panel = await openPanel(start, source);
      const file = view === "grid" ? tile("clip.mp4") : screen.getByText("clip.mp4").closest("tr")!;
      fireEvent.focus(file);
      fireEvent.keyDown(file, { key: "Enter" });
      const drawer = await screen.findByRole("dialog");
      expect(within(drawer).getAllByText("clip.mp4").length).toBeGreaterThan(0);

      edit = another;
      await panel.refresh();
      expect(within(screen.getByRole("dialog")).getAllByText("clip.mp4").length).toBeGreaterThan(0);
      // Gone: closed, not the file that took its place.
      edit = (items) => items.filter((i) => i.filename !== "clip.mp4");
      await panel.refresh();
      expect(screen.queryByRole("dialog")).toBeNull();
      panel.view.unmount();
    });
  }

  it("does not bring back a file that is being thrown away", async () => {
    let answer: ((answer: unknown) => void) | undefined;
    setActionTransport((_m, name) =>
      name === "trashFiles"
        ? new Promise((resolve) => (answer = resolve as (answer: unknown) => void))
        : Promise.resolve({ ok: null }),
    );
    const { view, refresh } = await openPanel("/dashboard?all=1", () => library((items) => items));
    const before = screen.getAllByRole("option").length;
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    fireEvent.click(within(bar()!).getByRole("button", { name: "Trash" }));
    await pause();
    expect(answer).toBeDefined();
    expect(screen.getAllByRole("option")).toHaveLength(before - 2);

    // Another action's refresh, read before these two were done.
    await refresh();
    expect(screen.getAllByRole("option")).toHaveLength(before - 2);
    // Both refused: the files are still there, and shown again.
    answer!({ error: { message: "no", digest: "1" } });
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(before));
    view.unmount();
  });
});

describe("a menu over the files", () => {
  for (const view of ["grid", "list"] as const) {
    it(`is closed with Escape, and the selection stays (${view})`, async () => {
      const panel = await openPanel(`/dashboard?all=1&view=${view}`, () => {
        const payload = library((items) => items);
        (payload as unknown as { props: { view: string } }).props.view = view;
        return payload;
      });
      const file = (name: string) =>
        view === "grid" ? tile(name) : screen.getByText(name).closest("tr")!;
      fireEvent.click(file("screenshot-1.png"), { metaKey: true });
      fireEvent.click(file("clip.mp4"), { metaKey: true });
      fireEvent.contextMenu(file("clip.mp4"));
      const menu = await screen.findByRole("menu");
      // Nor does the shortcut for "all" reach the files under it (all but the menu is hidden).
      fireEvent.keyDown(menu, { key: "a", metaKey: true });
      expect(screen.getByRole("region", { name: "Bulk actions", hidden: true }).textContent).toContain("2");
      fireEvent.keyDown(menu, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      expect(bar()?.textContent).toContain("2");
      // With no menu open it is the selection's key.
      fireEvent.keyDown(file("clip.mp4"), { key: "Escape" });
      await waitFor(() => expect(bar()).toBeNull());
      panel.view.unmount();
    });
  }
});

describe("a tile's checkbox", () => {
  /**
   * Pressed where a mouse or a finger presses it: on the label, for the control inside
   * takes no pointer. The label passed its click on to the control, that click came back
   * up, and the file was selected and unselected at once (found in a real browser).
   */
  it("selects the file it is on, and lets go of it", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => library((items) => items));
    const box = (name: string) => within(tile(name)).getByRole("checkbox");
    const label = (name: string) => box(name).closest("label")!;
    fireEvent.click(label("clip.mp4"));
    expect(box("clip.mp4").getAttribute("aria-checked")).toBe("true");
    expect(bar()).not.toBeNull();
    fireEvent.click(label("screenshot-1.png"));
    fireEvent.click(label("clip.mp4"));
    expect(box("clip.mp4").getAttribute("aria-checked")).toBe("false");
    expect(box("screenshot-1.png").getAttribute("aria-checked")).toBe("true");
    // By a screen reader, which presses the control itself.
    fireEvent.click(box("clip.mp4"));
    expect(box("clip.mp4").getAttribute("aria-checked")).toBe("true");
    view.unmount();
  });
});

describe("files moved to the trash", () => {
  it("come back with Undo, the ones that went there", async () => {
    const calls: [string, unknown][] = [];
    setActionTransport(async (_m, name, args) => {
      calls.push([name, args[0]]);
      // The other one is not there any more.
      if (name === "trashFiles") return { ok: ["aaaaaaaa-0000-4000-8000-000000000001"] };
      return { ok: name === "restoreFiles" ? args[0] : null };
    });
    const { view } = await openPanel("/dashboard?all=1", () => library((items) => items));
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    fireEvent.click(within(bar()!).getByRole("button", { name: "Trash" }));
    const undo = await screen.findByRole("button", { name: "Undo" });
    await act(async () => {
      fireEvent.click(undo);
    });
    await screen.findByText("File restored");
    // One request each, however many files.
    expect(calls.map(([name]) => name)).toEqual(["trashFiles", "restoreFiles"]);
    expect(calls[0][1]).toHaveLength(2);
    expect(calls[1][1]).toEqual(["aaaaaaaa-0000-4000-8000-000000000001"]);
    view.unmount();
  });
});

describe("the panel during an action", () => {
  it("still follows a link", async () => {
    let finish!: (answer: unknown) => void;
    setActionTransport(
      (_m, name) =>
        new Promise((resolve) => {
          if (name === "publishFiles") finish = resolve as (answer: unknown) => void;
          else resolve({ ok: null });
        }),
    );
    const { router, view, go } = await openPanel("/dashboard?all=1", (url) =>
      url.pathname === "/dashboard/trash" ? page("dashboard-trash") : page("dashboard"),
    );
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(within(bar()!).getByRole("button", { name: /^(Publish|Unpublish)$/ }));
    await pause();
    expect(finish).toBeTypeOf("function");
    await go("/dashboard/trash");
    expect(router.state.location.pathname).toBe("/dashboard/trash");
    expect(screen.getByRole("heading", { level: 1, name: "Trash" })).toBeTruthy();
    await act(async () => finish({ ok: ["aaaaaaaa-0000-4000-8000-000000000001"] }));
    await pause();
    view.unmount();
  });
});

describe("the search box", () => {
  it("keeps the letters typed while its search is loading", async () => {
    const asked: string[] = [];
    let slow = 0;
    const { view, settle, go } = await openPanel("/dashboard?all=1", async (url) => {
      const search = url.searchParams.get("search") ?? undefined;
      if (search) asked.push(search);
      await new Promise((r) => setTimeout(r, slow));
      return page("dashboard", (props) => {
        props.search = search;
      });
    });
    slow = 150;
    const box = view.container.querySelector<HTMLInputElement>("main input")!;
    fireEvent.change(box, { target: { value: "scr" } });
    await pause(340);
    expect(asked).toEqual(["scr"]);
    fireEvent.change(box, { target: { value: "scree" } });
    // The answer to "scr" is here, "scree" has not been asked for yet.
    await pause(200);
    expect(box.value).toBe("scree");
    await pause(200);
    await settle();
    expect(asked).toEqual(["scr", "scree"]);
    expect(box.value).toBe("scree");
    // Changed from outside, it still follows.
    slow = 0;
    await go("/dashboard?all=1");
    expect(box.value).toBe("");
    view.unmount();
  });
});

describe("a trash with more files than one page", () => {
  it("has pages", async () => {
    const seen: string[] = [];
    const { view, settle } = await openPanel("/dashboard/trash", (url) => {
      seen.push(url.search);
      return page("dashboard-trash", (props) => {
        props.total = 130;
        props.page = Number(url.searchParams.get("page") ?? 1);
      });
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    });
    await settle();
    expect(seen).toEqual(["", "?page=2"]);
    view.unmount();
  });
});

describe("Upload, inside a folder", () => {
  const FOLDER = "11111111-1111-4111-8111-111111111111";
  it("uploads into that folder", async () => {
    const inside = await openPanel(`/dashboard/folders?folder=${FOLDER}`, () => page("dashboard-folders-inside"));
    const main = inside.view.container.querySelector("main")!;
    expect(main.querySelector(`a[href="/dashboard/upload?folder=${FOLDER}"]`)).toBeTruthy();
    expect(main.querySelector('a[href="/dashboard/upload"]')).toBeNull();
    inside.view.unmount();

    const empty = await openPanel(`/dashboard?folder=${FOLDER}`, () =>
      page("dashboard-list-folder", (props) => {
        props.items = [];
        props.result.total = 0;
      }),
    );
    expect(empty.view.container.querySelector(`main a[href="/dashboard/upload?folder=${FOLDER}"]`)).toBeTruthy();
    empty.view.unmount();
  });
});
