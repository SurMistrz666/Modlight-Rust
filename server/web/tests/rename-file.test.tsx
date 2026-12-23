/**
 * Another name for a file (src/library/RenameFile.tsx): not upstream, where a file is called
 * for good what it was called when it was sent.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { splitName } from "../src/library/RenameFile";
import { openPanel, page, pause } from "./panel";

let calls: [string, unknown[]][] = [];
let answer: (name: string) => unknown;

beforeEach(() => {
  calls = [];
  answer = (filename) => ({ ok: true, filename });
  setActionTransport(async (_module, name, args) => {
    calls.push([name, [...args]]);
    return { ok: answer(args[1] as string) };
  });
});
afterEach(() => setActionTransport(httpTransport));

async function library(view?: "list") {
  let id = "";
  const panel = await openPanel("/dashboard?all=1", () =>
    page("dashboard", (props) => {
      if (view) props.view = view;
      id = props.items.find((i: { filename: string }) => i.filename === "screenshot-1.png").id;
    }),
  );
  return { ...panel, id };
}

const tile = () => screen.getByRole("option", { name: "screenshot-1.png" });
const dialog = () => screen.findByRole("dialog", { name: "Rename" });
const field = async () => within(await dialog()).getByRole<HTMLInputElement>("textbox", { name: "File name" });

async function fromMenu() {
  fireEvent.contextMenu(tile());
  const entry = await screen.findByRole("menuitem", { name: "Rename…" });
  await act(async () => void fireEvent.click(entry));
  await pause();
}

async function save(value: string) {
  const input = await field();
  fireEvent.change(input, { target: { value } });
  await act(async () => void fireEvent.submit(input.form!));
  await pause();
}

describe("renaming a file", () => {
  it("asks for the name, and leaves the extension alone", async () => {
    const { view, id } = await library();
    await fromMenu();
    const input = await field();
    expect(input.value).toBe("screenshot-1");
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, input.value.length]);
    expect(within(await dialog()).getByText(".png")).toBeTruthy();
    await save(" Żaglówka ");
    expect(calls).toEqual([["renameFile", [id, "Żaglówka.png"]]]);
    await screen.findByText("Renamed to Żaglówka.png");
    expect(screen.queryByRole("dialog", { name: "Rename" })).toBeNull();
    view.unmount();
  });

  it("does not add an extension that was typed", async () => {
    const { view, id } = await library();
    await fromMenu();
    await save("Plan.PNG");
    expect(calls).toEqual([["renameFile", [id, "Plan.PNG"]]]);
    view.unmount();
  });

  it("says at once what a name cannot have", async () => {
    const { view } = await library();
    await fromMenu();
    for (const wrong of ["12/05", "a\\b"]) {
      await save(wrong);
      expect(within(await dialog()).getByRole("alert").textContent).toBe("A name cannot have / or \\ in it.");
    }
    for (const empty of ["", "  ", ".", ".png"]) await save(empty);
    expect(calls).toEqual([]);
    view.unmount();
  });

  it("says why the server would not, and lets it be tried again", async () => {
    const { view } = await library();
    await fromMenu();
    answer = () => ({ ok: false, error: "not-found" });
    await save("Plan");
    expect(within(await dialog()).getByRole("alert").textContent).toBe("This file is not there any more.");
    answer = () => {
      throw new Error("offline");
    };
    await save("Plan 2");
    expect(within(await dialog()).getByRole("alert").textContent).toBe("Couldn't rename the file. Try again.");
    answer = (filename) => ({ ok: true, filename });
    await save("Plan 3");
    expect(screen.queryByRole("dialog", { name: "Rename" })).toBeNull();
    view.unmount();
  });

  it("opens with F2, as in the folders", async () => {
    const { view } = await library();
    tile().focus();
    fireEvent.keyDown(tile(), { key: "F2" });
    expect((await field()).value).toBe("screenshot-1");
    view.unmount();

    const list = await library("list");
    const row = screen.getByText("screenshot-1.png").closest("tr")!;
    row.focus();
    fireEvent.keyDown(row, { key: "F2" });
    expect((await field()).value).toBe("screenshot-1");
    list.view.unmount();
  });

  it("knows where a name ends", () => {
    expect(splitName("a.b.png")).toEqual(["a.b", ".png"]);
    expect(splitName("backup.tar.gz")).toEqual(["backup", ".tar.gz"]);
    expect(splitName("Makefile")).toEqual(["Makefile", ""]);
    expect(splitName(".env")).toEqual([".env", ""]);
    expect(splitName(".tar.gz")).toEqual([".tar.gz", ""]);
    expect(splitName("raport v1. wersja")).toEqual(["raport v1. wersja", ""]);
  });
});
