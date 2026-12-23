/**
 * The window of "Convert" (src/overrides/components/dashboard/ConvertDialog.tsx) after a file
 * was replaced. The page is read again then, and the file on it is one with nothing left to
 * convert: upstream's window said "1 of 0 converted" over an empty list.
 */
import { afterEach, expect, it } from "vitest";
import { act, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

afterEach(() => setActionTransport(httpTransport));

it("shows what became of the files that were replaced", async () => {
  let replaced = false;
  setActionTransport(async (_module, name, [id, to, mode]) => {
    expect([name, to, mode]).toEqual(["convertUpload", "webp", "replace"]);
    replaced = true;
    return { ok: { status: "converted", uploadId: id, size: 2048, note: "clipped" } };
  });
  const { view, settle } = await openPanel("/dashboard?all=1", () =>
    page("dashboard", (props) => {
      props.items = props.items.filter((i: { filename: string }) => i.filename === "screenshot-1.png");
      if (replaced) Object.assign(props.items[0], { filename: "screenshot-1.webp", ext: "webp", mimeType: "image/webp" });
    }),
  );
  fireEvent.contextMenu(screen.getByRole("option", { name: "screenshot-1.png" }));
  const convert = await screen.findByRole("menuitem", { name: "Convert" });
  await act(async () => void fireEvent.keyDown(convert, { key: "ArrowRight" }));
  const [webp] = (await screen.findAllByRole("menuitem", { name: /^WEBP/ })).slice(-1);
  await act(async () => void fireEvent.click(webp));
  const window = await screen.findByRole("dialog");
  fireEvent.click(within(window).getByRole("radio", { name: /^Replace this file/ }));
  await act(async () => void fireEvent.click(within(window).getByRole("button", { name: "Replace the file" })));
  await settle();
  await pause(100);
  // The page has the new file, and the window still says what was done.
  expect(document.querySelector("[role=option]")?.getAttribute("aria-label")).toBe("screenshot-1.webp");
  expect(within(window).getByRole("heading").textContent).toBe("1 of 1 converted");
  const [row] = within(window).getAllByRole("listitem");
  expect(row.textContent).toMatch(/^screenshot-1\.png.*2\.0 KB$/);
  view.unmount();
});
