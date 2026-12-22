/** Small things of the panel's own ports, each wrong once. */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { NextIntlClientProvider, useTimeZone } from "next-intl";
import { Dialog, DialogContent, DialogFooter, DialogTitle } from "@/components/ui/dialog";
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
    await waitFor(() => expect(document.querySelector("[data-sonner-toast]")).toBeTruthy(), { timeout: 5_000 });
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
    await screen.findByText(/Something went wrong/, undefined, { timeout: 5_000 });
    expect(router.state.location.pathname).toBe("/dashboard");
    failing.mockRestore();
    view.unmount();
  });
});
