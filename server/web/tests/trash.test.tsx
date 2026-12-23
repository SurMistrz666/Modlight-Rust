/**
 * Several files of the trash at once (src/overrides/components/dashboard/TrashList.tsx).
 * Upstream restores one at a time: thirty files thrown away by mistake were thirty clicks.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

type Item = { id: string; filename: string };
const IDS = ["aaaaaaaa-0000-4000-8000-000000000001", "aaaaaaaa-0000-4000-8000-000000000002"];

let calls: [string, unknown[]][] = [];
/** What the server answers: the files that came back. */
let restored: (ids: string[]) => string[] = (ids) => ids;

beforeEach(() => {
  calls = [];
  restored = (ids) => ids;
  setActionTransport(async (_module, name, args) => {
    calls.push([name, [...args]]);
    return { ok: name === "restoreFiles" ? restored(args[0] as string[]) : null };
  });
});
afterEach(() => setActionTransport(httpTransport));

/** The trash of the fixture, less the files that have left it. */
function open() {
  let gone: string[] = [];
  const panel = openPanel("/dashboard/trash", () =>
    page("dashboard-trash", (props) => {
      props.items = props.items.filter((i: Item) => !gone.includes(i.id));
    }),
  );
  return panel.then((p) => ({ ...p, leave: (ids: string[]) => (gone = [...gone, ...ids]) }));
}
const box = (name: string) => screen.getByRole("checkbox", { name });
const bar = () => screen.queryByRole("region", { name: "Bulk actions" });
async function restore(name: string) {
  await act(async () => void fireEvent.click(within(bar()!).getByRole("button", { name })));
  await pause();
}

describe("the files selected in the trash", () => {
  it("come back with one request", async () => {
    const { view, leave } = await open();
    expect(bar()).toBeNull();
    fireEvent.click(box("Select all"));
    leave(IDS);
    await restore("Restore 2 files");
    expect(calls).toEqual([["restoreFiles", [IDS]]]);
    await screen.findByText("2 files restored");
    expect(bar()).toBeNull();
    expect(screen.getByRole("heading", { name: "Trash is empty" })).toBeTruthy();
    view.unmount();
  });

  it("are the ones that are still there", async () => {
    const { view, leave, refresh } = await open();
    fireEvent.click(box("Select screenshot-1.png"));
    expect(box("Select all").getAttribute("aria-checked")).toBe("mixed");
    fireEvent.click(box("Select clip.mp4"));
    expect(box("Select all").getAttribute("aria-checked")).toBe("true");
    // Restored in another window.
    leave([IDS[0]]);
    await refresh();
    await restore("Restore 1 file");
    expect(calls).toEqual([["restoreFiles", [[IDS[1]]]]]);
    view.unmount();
  });

  it("are counted when some stay", async () => {
    restored = (ids) => ids.slice(1);
    const { view, leave } = await open();
    fireEvent.click(box("Select all"));
    leave([IDS[1]]);
    await restore("Restore 2 files");
    await screen.findByText("File restored");
    await screen.findByText("Couldn't restore the file. It is still in the trash.");
    // Listed again, and no longer selected.
    expect(box("Select screenshot-1.png").getAttribute("aria-checked")).toBe("false");
    expect(bar()).toBeNull();
    view.unmount();
  });
});
