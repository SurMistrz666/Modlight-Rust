/** A shared folder's pictures and videos over the page (src/viewer/GalleryPeek.tsx). */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent } from "@testing-library/react";
import type { PublicTileItem } from "@/components/public/types";
import { openPanel, page, pause } from "./panel";

const file = (code: string, filename: string, mimeType: string, size = 5000): PublicTileItem => ({
  id: code,
  code,
  ext: filename.split(".").pop()!,
  filename,
  mimeType,
  size,
  blurhash: null,
});
const FILES = [
  file("aaa", "morze.jpg", "image/jpeg"),
  file("bbb", "umowa.pdf", "application/pdf"),
  file("ccc", "film.mp4", "video/mp4"),
  file("ddd", "góry.jpg", "image/jpeg", 9 * 1024 * 1024),
];
const album = (at = "/a/alicja/tatry") =>
  openPanel(at, () => page("album", (props) => Object.assign(props, { ownerCode: "alicja", tiles: FILES })));

const tile = (code: string) => document.querySelector<HTMLAnchorElement>(`[data-peek="${code}"]`)!;
const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]');
const title = () => dialog()?.querySelector("h2")?.textContent;
const press = async (key: string) => {
  fireEvent.keyDown(dialog()!, { key });
  await pause();
};
const click = async (element: Element, how = {}) => {
  const event = fireEvent.click(element, { button: 0, ...how });
  await pause();
  return event;
};

const asked: { url: string; range: string }[] = [];
beforeEach(() => {
  asked.length = 0;
  vi.stubGlobal("fetch", async (url: string, init?: { headers?: { Range?: string } }) => {
    asked.push({ url, range: init?.headers?.Range ?? "" });
    return new Response("x");
  });
  // jsdom plays nothing.
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockReturnValue(undefined);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("shows one picture after the other, and goes back to the folder", async () => {
  const { router } = await album();
  expect(dialog()).toBeNull();
  await click(tile("aaa").querySelector("p")!);
  expect(title()).toBe("morze.jpg");
  expect(dialog()!.textContent).toMatch(/1 (z|of) 3/);
  expect(router.state.location.hash).toBe("#aaa");

  // The PDF is not shown here: the arrows pass over it.
  await press("ArrowRight");
  expect(title()).toBe("film.mp4");
  expect(dialog()!.querySelector("video source")!.getAttribute("src")).toBe("/alicja/ccc/raw.mp4");
  await press("End");
  expect(title()).toBe("góry.jpg");
  // The last one: nothing comes after it.
  await press("ArrowRight");
  expect(title()).toBe("góry.jpg");
  await press("Home");
  expect(title()).toBe("morze.jpg");
  await press("End");

  // One step back is the folder, however many were looked at, and the focus is on the last.
  await act(() => router.navigate(-1));
  await pause();
  expect(dialog()).toBeNull();
  expect(router.state.location.pathname).toBe("/a/alicja/tatry");
  expect(router.state.location.hash).toBe("");
  expect(document.activeElement).toBe(tile("ddd"));
});

it("leaves a new tab and other files to the browser", async () => {
  await album();
  const kept = vi.fn((event: Event) => event.preventDefault());
  document.addEventListener("click", kept);
  for (const how of [{ metaKey: true }, { ctrlKey: true }, { shiftKey: true }, { button: 1 }]) {
    await click(tile("aaa"), how);
    expect(dialog()).toBeNull();
  }
  await click(tile("bbb"));
  expect(dialog()).toBeNull();
  expect(tile("bbb").getAttribute("href")).toBe("/alicja/bbb.pdf");
  document.removeEventListener("click", kept);
});

it("opens at the file its address names, and closing leaves the folder", async () => {
  const { router } = await album("/a/alicja/tatry#ddd");
  expect(title()).toBe("góry.jpg");
  // A photo comes as a smaller copy first, and then whole.
  const picture = () => dialog()!.querySelector<HTMLImageElement>('img[alt="góry.jpg"]')!;
  expect(picture().getAttribute("src")).toBe("/alicja/ddd/raw.jpg?w=1200");
  fireEvent.load(picture());
  const whole = dialog()!.querySelector<HTMLImageElement>('img[src="/alicja/ddd/raw.jpg"]')!;
  expect(whole.hidden).toBe(true);
  fireEvent.load(whole);
  expect(picture().getAttribute("src")).toBe("/alicja/ddd/raw.jpg");
  await press("Escape");
  expect(dialog()).toBeNull();
  expect(router.state.location.pathname).toBe("/a/alicja/tatry");
  expect(router.state.location.hash).toBe("");
});

it("turns with a finger, but not with two or on the bar of a video", async () => {
  await album("/a/alicja/tatry#aaa");
  const swipe = async (from: number, to: number, fingers = 1, down = 0) => {
    const at = (clientX: number, clientY = 100) => ({ clientX, clientY, identifier: 1, target: dialog()! });
    const touches = Array.from({ length: fingers }, () => at(from));
    fireEvent.touchStart(dialog()!, { touches, changedTouches: touches });
    fireEvent.touchEnd(dialog()!, { changedTouches: [at(to, 100 + down)] });
    await pause();
  };
  await swipe(300, 100);
  expect(title()).toBe("film.mp4");
  await swipe(100, 300);
  expect(title()).toBe("morze.jpg");
  for (const [from, to, fingers, down] of [
    [300, 280, 1, 0],
    [300, 100, 2, 0],
    [300, 200, 1, 150],
  ]) {
    await swipe(from, to, fingers, down);
    expect(title()).toBe("morze.jpg");
  }
});

/** The page of a file counts who opens it; what was only passed over does not count. */
it("counts what was looked at, once", async () => {
  await album("/a/alicja/tatry#aaa");
  await press("ArrowRight");
  await press("ArrowRight");
  await pause(1200);
  await press("Home");
  await pause(1200);
  await press("End");
  await pause(1200);
  expect(asked).toEqual([
    { url: "/alicja/ddd/raw.jpg", range: "bytes=0-0" },
    { url: "/alicja/aaa/raw.jpg", range: "bytes=0-0" },
  ]);
});
