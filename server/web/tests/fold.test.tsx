/**
 * What a search in the panel's own lists finds (src/runtime/fold.ts). They compared small
 * letters only, so "zolc" did not find "Żółć".
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { fold } from "../src/runtime/fold";
import { actionsNamed } from "../src/admin/audit-entry";
import { openPanel, page, pause } from "./panel";

const folder = (id: string, name: string) => ({ id, parentId: null, name, isPublic: false, count: 0 });

beforeEach(() =>
  setActionTransport(async () => ({ ok: [folder("f1", "Zażółć gęślą"), folder("f2", "Rechnungen"), folder("f3", "Größe")] })),
);
afterEach(() => setActionTransport(httpTransport));

describe("a search without accents", () => {
  it("compares the letters alone", () => {
    for (const text of ["Zażółć", "ZAŻÓŁĆ", "zaz\u0307o\u0301\u0142c\u0301", "zazolc"]) expect(fold(text)).toBe("zazolc");
    expect(fold("Đorđe Ødegård")).toBe("dorde odegard");
    expect(fold("Größe 100%")).toBe("große 100%");
    expect(fold("Ёлка")).toBe("елка");
  });

  it("finds a folder to move a file to", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard", () => {}));
    fireEvent.contextMenu(screen.getByRole("option", { name: "screenshot-1.png" }));
    const entry = await screen.findByRole("menuitem", { name: /^Move to folder/ });
    await act(async () => void fireEvent.click(entry));
    await pause();
    const dialog = within(await screen.findByRole("dialog"));
    const search = dialog.getByPlaceholderText("Search folders…");
    for (const [typed, found] of [["gesla", "Zażółć gęślą"], ["ŻÓŁ", "Zażółć gęślą"], ["grose", null], ["grö", "Größe"]] as const) {
      fireEvent.change(search, { target: { value: typed } });
      for (const name of ["Zażółć gęślą", "Größe", "Rechnungen"]) {
        expect(dialog.queryByText(name) !== null, `${typed}: ${name}`).toBe(name === found);
      }
    }
    view.unmount();
  });

  it("finds an entry of the log by what it is called", () => {
    const names = { admin: { user: { banned: "Zablokowano użytkownika" }, upload: { renamed: "Zmieniono nazwę pliku" } } };
    expect(actionsNamed("uzytk", names)).toEqual(["admin.user.banned"]);
    expect(actionsNamed("NAZWE", names)).toEqual(["admin.upload.renamed"]);
  });
});
