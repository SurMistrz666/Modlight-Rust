/**
 * The duplicate clean-up keeps what was ticked over a new scan. Every action on that screen
 * ends in one, and upstream went back to "keep the oldest copy" in every set: after one set
 * was marked as kept, the button threw away the copy that had been chosen in another.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen } from "@testing-library/react";
import type { DuplicateGroup } from "@/lib/data/duplicates";
import { carryOver } from "@/components/duplicates/DuplicatesScreen";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

afterEach(() => setActionTransport(httpTransport));

function group(checksum: string, ids: string[], extra: Partial<DuplicateGroup> = {}): DuplicateGroup {
  return {
    checksum,
    copies: ids.length,
    size: 1,
    bytes: ids.length,
    reclaimable: ids.length - 1,
    dismissed: false,
    files: ids.map((id) => ({ id })),
    ...extra,
  } as unknown as DuplicateGroup;
}
const ticks = (set: ReadonlySet<string>) => [...set].sort();

describe("a new scan", () => {
  it("leaves the choice in the other sets alone", () => {
    const before = [group("a", ["a1", "a2"]), group("b", ["b1", "b2", "b3"])];
    // In b the middle copy is to stay; a has just been marked as kept.
    const chosen = new Set(["a2", "b1", "b3"]);
    const after = [group("a", ["a1", "a2"], { dismissed: true }), before[1]];
    expect(ticks(carryOver(chosen, before, after))).toEqual(["b1", "b3"]);
    // Counted again: the proposal, as for a set seen for the first time.
    expect(ticks(carryOver(new Set(["b1", "b3"]), after, before))).toEqual(["a2", "b1", "b3"]);
  });

  it("proposes for new sets and new copies", () => {
    const before = [group("b", ["b1", "b2"])];
    const after = [group("b", ["b1", "b2", "b4"]), group("c", ["c1", "c2"])];
    expect(ticks(carryOver(new Set(["b1"]), before, after))).toEqual(["b1", "b4", "c2"]);
    // Nothing ticked on purpose stays that way.
    expect(ticks(carryOver(new Set(), before, before))).toEqual([]);
  });

  it("never ends with every copy of a set ticked", () => {
    const before = [group("b", ["b1", "b2", "b3"])];
    // b2 was to stay, and somebody deleted it meanwhile.
    const after = [group("b", ["b1", "b3"])];
    expect(ticks(carryOver(new Set(["b1", "b3"]), before, after))).toEqual(["b3"]);
    // More copies than are listed: ticking every listed one empties nothing.
    const long = [group("b", ["b1", "b3"], { copies: 40 })];
    expect(ticks(carryOver(new Set(["b1", "b3"]), before, long))).toEqual(["b1", "b3"]);
  });
});

// The button only loaded the page once more, so "72 files have no checksum" stayed what it
// was: the files of the panel and of the desktop app had none.
describe("Scan again", () => {
  it("asks for a scan that reads the files, and then for the page", async () => {
    const asked: string[] = [];
    let answer = () => {};
    setActionTransport(async (module, name) => {
      asked.push(`${module}.${name}`);
      if (name === "scanMyDuplicates") await new Promise<void>((done) => (answer = done));
      return { ok: { ok: false, error: "failed" } };
    });
    const { view } = await openPanel("/dashboard/duplicates", () => {
      asked.push("page");
      return page("dashboard-duplicates");
    });
    expect(asked.filter((what) => what !== "page")).not.toContain("duplicates.scanMyDuplicates");
    asked.length = 0;
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Scan again" }));
    });
    expect(asked).toEqual(["duplicates.scanMyDuplicates"]);
    await act(async () => answer());
    await vi.waitFor(() => expect(asked).toEqual(["duplicates.scanMyDuplicates", "page"]));
    view.unmount();
  });
});

// Two windows on the same page, "keep the oldest" in one and "keep the newest" in the other:
// each left a copy, as far as it knew, and together they threw all of them away.
describe("The clean-up", () => {
  const ID = (n: number) => `dddddddd-0000-4000-8000-00000000000${n}`;
  const CHECKSUM = "ab".repeat(32);

  async function open(answer: () => unknown) {
    const asked: unknown[][] = [];
    let loaded = 0;
    setActionTransport(async (_module, name, args) => {
      asked.push([name, ...args]);
      return { ok: answer() };
    });
    const panel = await openPanel("/dashboard/duplicates", () => {
      loaded += 1;
      return page("dashboard-duplicates");
    });
    const trash = async () => {
      loaded = 0;
      await act(async () => void fireEvent.click(screen.getByRole("button", { name: /^Move .* to trash$/ })));
      await pause();
    };
    return { ...panel, asked, trash, loaded: () => loaded };
  }

  it("says which sets it leaves without a copy", async () => {
    const { view, asked, trash } = await open(() => ({ ok: true, trashed: 2, bytes: 1, skipped: 0 }));
    await trash();
    expect(asked).toEqual([["trashDuplicates", [ID(2), ID(3)], []]]);
    // The one it proposed to keep as well: it warns, and it is what was asked for.
    fireEvent.click(screen.getAllByRole("checkbox", { name: /photo\.jpg/ })[0]);
    asked.length = 0;
    await trash();
    expect(asked).toEqual([["trashDuplicates", [ID(1), ID(2), ID(3)], [CHECKSUM]]]);
    view.unmount();
  });

  it("shows the list of today when it was refused for an old one", async () => {
    const { view, trash, loaded } = await open(() => ({ ok: false, error: "changed" }));
    await trash();
    await screen.findByText(/^Your library has changed since this list was made/);
    expect(loaded()).toBe(1);
    view.unmount();
  });

  it("leaves the page alone when no answer comes", async () => {
    const { view, trash } = await open(() => {
      throw new TypeError("Failed to fetch");
    });
    await trash();
    await screen.findByText("Something went wrong. Please try again.");
    expect(screen.getAllByRole("checkbox", { name: /photo\.jpg/ })).toHaveLength(3);
    view.unmount();
  });
});
