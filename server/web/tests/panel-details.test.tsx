/** Small things of the panel's own ports, each wrong once. */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { NextIntlClientProvider, useTimeZone } from "next-intl";
import { Dialog, DialogContent, DialogFooter, DialogTitle } from "@/components/ui/dialog";
import { TextView } from "@/components/viewer/TextView";
import RootLayout from "../src/pages/layout";
import { fixtureMessages } from "../src/fixtures/source";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import type { RootLayoutData } from "../src/contract/layouts";
import layouts from "../fixtures/layouts.json";
import { openPanel, page, pause } from "./panel";

afterEach(() => setActionTransport(httpTransport));

describe("a dialog", () => {
  it("is closed in the reader's language", () => {
    render(
      <NextIntlClientProvider locale="pl" messages={fixtureMessages("pl")} timeZone="UTC">
        <Dialog open>
          <DialogContent>
            <DialogTitle>x</DialogTitle>
            <DialogFooter showCloseButton />
          </DialogContent>
        </Dialog>
      </NextIntlClientProvider>,
    );
    // The cross and the button; both said "Close".
    expect(screen.getAllByRole("button", { name: "Zamknij" })).toHaveLength(2);
  });
});

describe("code on the page of a file", () => {
  it("has nothing on an empty line that is copied with it", () => {
    const { container } = render(
      <NextIntlClientProvider locale="en" messages={fixtureMessages("en")} timeZone="UTC">
        <TextView content={"def f():\n\n  return 1\n"} size={22} />
      </NextIntlClientProvider>,
    );
    const code = container.querySelector("code:not([aria-hidden])")!;
    expect(code.children).toHaveLength(3);
    // A zero-width space was: Python and most others refuse the code that was selected and copied.
    expect(code.textContent).toBe("def f():  return 1");
    expect(code.children[1].querySelector("br"), "the line keeps its height").toBeTruthy();
  });
});

// The way back to the panel lay on "Source", on the first line of a document and on the first
// button of a PDF: the click that was to stop an uploaded page led to the panel. The rules that
// make room for it (src/styles/touch.css) go by these marks.
describe("the way back to the panel", () => {
  const open = async (shown: object) =>
    (await openPanel("/alicja/x", () => page("media-text", (props) => Object.assign(props.viewer, shown)))).view;

  it("has room beside the buttons of an uploaded page", async () => {
    const html = { mimeType: "text/html", ext: "html", textContent: "<p>hello</p>", renderPath: "/alicja/x/render" };
    const view = await open(html);
    expect(view.container.querySelector('a[href="/dashboard"]')).toBeTruthy();
    const line = () => view.container.querySelector('[data-stage="words"] > * > :first-child')!;
    expect(line().contains(screen.getByRole("button", { name: "Source" }))).toBe(true);
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "Render page" })));
    expect(view.container.querySelector("iframe")).toBeTruthy();
    expect(line().contains(screen.getByRole("button", { name: "Source" }))).toBe(true);
    view.unmount();
  });

  it("has room above a PDF", async () => {
    const view = await open({ kind: "pdf", mimeType: "application/pdf", ext: "pdf", textContent: null });
    expect(view.container.querySelector('[data-stage="below"] > iframe')).toBeTruthy();
    view.unmount();
  });
});

describe("times", () => {
  it("are the reader's, not the server's", () => {
    function Zone() {
      return <p>{useTimeZone()}</p>;
    }
    const here = Intl.DateTimeFormat().resolvedOptions().timeZone;
    const data = { ...(layouts.root as unknown as RootLayoutData), timeZone: "Pacific/Kiritimati" };
    const { container } = render(
      <RootLayout data={data} messages={{}}>
        <Zone />
      </RootLayout>,
    );
    expect(container.querySelector("p")!.textContent).toBe(here);
  });
});

describe("emptying the trash from the menu", () => {
  const empty = async (answer: { deleted: number; bytes: number; failed: number }) => {
    setActionTransport(async (_m, name) => ({ ok: name === "emptyTrash" ? answer : null }));
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    const row = [...view.container.querySelectorAll("a")].find((a) => a.getAttribute("href") === "/dashboard/trash")!;
    await act(async () => {
      fireEvent.contextMenu(row);
    });
    await act(async () => {
      fireEvent.click(await screen.findByRole("menuitem", { name: "Empty trash" }));
    });
    await pause();
    const dialog = await screen.findByRole("dialog");
    await act(async () => {
      fireEvent.click([...dialog.querySelectorAll("button")].find((b) => /empty trash|delete/i.test(b.textContent ?? ""))!);
    });
    await waitFor(() => expect(document.querySelector("[data-sonner-toast]")).toBeTruthy());
    await pause();
    const said = [...document.querySelectorAll("[data-sonner-toast]")].map((t) => t.textContent).join("|");
    view.unmount();
    return said;
  };

  it("says that files stayed behind", async () => {
    const said = await empty({ deleted: 0, bytes: 0, failed: 3 });
    expect(said).toContain("Some files stayed in the trash");
    expect(said).not.toContain("already empty");
  });
});

describe("signing out", () => {
  it("says so when nobody answered", async () => {
    setActionTransport(async () => ({ ok: null }));
    const { router, view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    const failing = vi.spyOn(globalThis, "fetch").mockRejectedValue(new TypeError("Failed to fetch"));
    await act(async () => {
      fireEvent.keyDown(screen.getByRole("button", { name: "Alicja" }), { key: "Enter" });
    });
    await act(async () => {
      fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out" }));
    });
    await screen.findByText(/Something went wrong/);
    expect(router.state.location.pathname).toBe("/dashboard");
    failing.mockRestore();
    view.unmount();
  });
});
