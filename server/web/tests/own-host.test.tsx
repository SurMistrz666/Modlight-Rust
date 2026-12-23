/**
 * What a page loads comes from the host the page was opened on (src/library/here.ts), not from
 * the one the owner's links are on. The session, a file's password and a view that was paid for are
 * cookies of one host: on another one the panel had no pictures of private files and could
 * not download them, its thumbnails used one-time links up, and whoever gave the right
 * password of a file saw nothing. What is copied still names the owner's host.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen } from "@testing-library/react";
import { openPanel, page, pause } from "./panel";

/** The owner's links in every fixture; the test's own page is on localhost. */
const LINKS = "https://files.example.com";
const copied = vi.fn(async (_text: string) => {});

beforeEach(() => {
  copied.mockClear();
  Object.defineProperty(navigator, "clipboard", { value: { writeText: copied }, configurable: true });
});

/** Every address on the page that loads or leads somewhere. */
const addresses = () =>
  [...document.querySelectorAll("[src], a[href]")].map((el) => el.getAttribute("src") ?? el.getAttribute("href")!);
const elsewhere = () => addresses().filter((url) => url.startsWith(LINKS));

describe("the library", () => {
  it.each([
    ["/dashboard?all=1", "dashboard", "grid"],
    ["/dashboard?all=1", "dashboard", "list"],
    ["/dashboard/trash", "dashboard-trash", undefined],
    ["/dashboard/admin/users/u2/files", "dashboard-admin-user-files", undefined],
  ])("has its pictures from the panel's host: %s %s %s", async (at, fixture, shown) => {
    const { view } = await openPanel(at, () => page(fixture, (props) => Object.assign(props, shown && { view: shown })));
    expect(addresses().some((url) => /\/raw(\.|\?|$)/.test(url))).toBe(true);
    expect(elsewhere()).toEqual([]);
    view.unmount();
  });

  it("downloads from it as well, and copies the link of the owner's", async () => {
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    fireEvent.contextMenu(screen.getByRole("option", { name: "screenshot-1.png" }));
    const download = await screen.findByRole("menuitem", { name: "Download" });
    expect(download.getAttribute("href")).toMatch(/^\/alicja\/[^/]+\/download$/);
    await act(async () => void fireEvent.click(screen.getByRole("menuitem", { name: "Copy link" })));
    expect(copied.mock.calls[0][0]).toMatch(new RegExp(`^${LINKS}/alicja/`));
    await pause();
    // The details, with a preview of the file.
    fireEvent.click(screen.getByRole("option", { name: "screenshot-1.png" }));
    const details = await screen.findByRole("dialog", undefined, { timeout: 3000 });
    expect(details.querySelector("img")!.getAttribute("src")).toMatch(/^\/alicja\/.+\/raw\.png\?/);
    expect(details.querySelector("a[href$='/download']")).toBeTruthy();
    expect(elsewhere()).toEqual([]);
    expect(details.textContent).toContain(`${LINKS}/alicja/`);
    view.unmount();
  });
});

describe("the page of a file", () => {
  it.each([
    ["a picture", "media", undefined, "img"],
    ["a film", "media-video", undefined, "source"],
    ["a text", "media-text", undefined, "a"],
    ["a sound", "media", { mimeType: "audio/mpeg", ext: "mp3", rawUrl: `${LINKS}/alicja/x/raw.mp3` }, "source"],
    // From another host it was refused by the browser, for everybody.
    ["a PDF", "media", { mimeType: "application/pdf", ext: "pdf", rawUrl: `${LINKS}/alicja/x/raw.pdf` }, "iframe"],
  ])("loads %s from its own host", async (_what, fixture, change, element) => {
    const { view } = await openPanel("/alicja/brisk-otter-1.png", () =>
      page(fixture, (props) => Object.assign(props.viewer, change)),
    );
    const own = [...document.querySelectorAll(element)].map((el) => el.getAttribute("src") ?? el.getAttribute("href"));
    expect(own.some((url) => url && /^\/alicja\/[^/]+\/raw\./.test(url))).toBe(true);
    expect(elsewhere()).toEqual([]);
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "Copy link" })));
    expect(copied.mock.calls[0][0]).toMatch(new RegExp(`^${LINKS}/alicja/`));
    view.unmount();
  });
});

describe("the page of a text", () => {
  /** The server gave the words of a film's subtitles, and the page a download. */
  it("shows what the server read, whatever the type is called", async () => {
    const { view } = await openPanel("/alicja/film.srt", () =>
      page("media-text", (props) =>
        Object.assign(props.viewer, {
          filename: "film.srt",
          mimeType: "application/x-subrip",
          ext: "srt",
          textContent: "1\n00:00:01,000 --> 00:00:03,500\nSkąd wiesz?\n",
        }),
      ),
    );
    expect(document.body.textContent).toContain("Skąd wiesz?");
    expect(document.body.textContent).toContain("Subtitles");
    expect(screen.queryByText(/No inline preview/)).toBeNull();
    view.unmount();
  });
});

describe("a public gallery", () => {
  it.each([
    ["/a/alicja/screenshots", "album"],
    ["/u/alicja", "user-gallery"],
  ])("stays on its own host: %s", async (at, fixture) => {
    const { view } = await openPanel(at, () => page(fixture));
    expect(addresses().some((url) => url.startsWith("/alicja/"))).toBe(true);
    expect(elsewhere()).toEqual([]);
    view.unmount();
  });
});
