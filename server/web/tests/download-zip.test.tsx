/**
 * Files as one ZIP (src/library/download-zip.ts). Upstream downloads a selection file by file,
 * which a browser asks about or stops after the first; a folder could not be downloaded at all.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { zipUrl } from "../src/library/download-zip";
import { openPanel, page, pause } from "./panel";

let status = 200;
const asked = vi.fn(async (_url: string, _init?: RequestInit) => new Response(null, { status }));
/** Where the page sent the browser to download something. */
let downloads: string[] = [];

beforeEach(() => {
  status = 200;
  downloads = [];
  asked.mockClear();
  vi.stubGlobal("fetch", asked);
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    if (this.hasAttribute("download")) downloads.push(this.getAttribute("href")!);
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const tile = (name: string) => screen.getByRole("option", { name });
const inBar = (name: string) =>
  [...screen.getByRole("region", { name: "Bulk actions" }).querySelectorAll("button")].find((b) =>
    b.textContent?.includes(name),
  )!;
async function choose(name: string) {
  const item = await screen.findByRole("menuitem", { name });
  await act(async () => void fireEvent.click(item));
  await pause();
}

describe("a selection", () => {
  it("fits an address when it is a whole page of files", () => {
    const id = "01234567-89ab-cdef-0123-456789abcdef";
    // The same 22 characters as in the server's test (uploads_zip.rs).
    expect(zipUrl({ ids: [id] })).toBe("/api/uploads/zip?ids=ASNFZ4mrze8BI0VniavN7w");
    expect(zipUrl({ ids: Array(120).fill(id) }).length).toBeLessThan(3000);
  });

  it("is downloaded as one ZIP, or file by file", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    // One file needs no archive, and no question.
    fireEvent.click(inBar("Download"));
    await pause(20);
    expect(downloads).toHaveLength(1);
    expect(asked).not.toHaveBeenCalled();

    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    downloads = [];
    fireEvent.keyDown(inBar("Download"), { key: "Enter" });
    await choose("As one ZIP file");
    expect(asked).toHaveBeenCalledTimes(1);
    const [url, init] = asked.mock.calls[0];
    expect(init?.method).toBe("HEAD");
    expect(new URL(url, "http://x").searchParams.get("ids")!.split(",")).toHaveLength(2);
    expect(downloads).toEqual([url]);
    await screen.findByText("The download of the ZIP has started");

    downloads = [];
    fireEvent.keyDown(inBar("Download"), { key: "Enter" });
    await choose("Each file separately");
    await waitFor(() => expect(downloads).toHaveLength(2));
    expect(asked).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("is what the menu of a selection downloads, and a file alone what its own does", async () => {
    // Upstream's "Download" in a menu headed "2 files" took the one under the pointer.
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    fireEvent.contextMenu(tile("clip.mp4"));
    await choose("Download 2 files as a ZIP");
    expect(downloads).toHaveLength(1);
    expect(new URL(downloads[0], "http://x").searchParams.get("ids")!.split(",")).toHaveLength(2);

    fireEvent.click(await screen.findByRole("button", { name: "Clear" }));
    fireEvent.contextMenu(tile("clip.mp4"));
    const link = await screen.findByRole("menuitem", { name: "Download" });
    expect(link.getAttribute("href")).toMatch(/\/download$/);
    view.unmount();
  });

  it("says why it cannot be downloaded", async () => {
    status = 423;
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.click(tile("screenshot-1.png"), { metaKey: true });
    fireEvent.click(tile("clip.mp4"), { metaKey: true });
    fireEvent.keyDown(inBar("Download"), { key: "Enter" });
    await choose("As one ZIP file");
    await screen.findByText("Unlock your encrypted files first");
    expect(downloads).toEqual([]);
    view.unmount();
  });
});

describe("a folder", () => {
  it("is downloaded from its menu", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    const link = view.container.querySelector<HTMLAnchorElement>('aside a[href*="/dashboard?folder="]')!;
    const id = new URL(link.href).searchParams.get("folder")!;
    fireEvent.contextMenu(link);
    await choose("Download as ZIP");
    expect(downloads).toEqual([`/api/uploads/zip?folder=${id}`]);
    view.unmount();
  });
});
