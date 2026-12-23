/** The owner's pictures and videos as large as they fit (src/viewer/MediaPeek.tsx). */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, screen } from "@testing-library/react";
import type { FileItem } from "@/components/dashboard/types";
import { openPanel, page, pause } from "./panel";

const FILES: [string, string, string][] = [
  ["morze.jpg", "image/jpeg", "image"],
  ["umowa.pdf", "application/pdf", "document"],
  ["film.mp4", "video/mp4", "video"],
];
const library = (view: "grid" | "list" = "grid") =>
  openPanel("/dashboard?all=1", () =>
    page("dashboard", (props) => {
      const [one] = props.items as FileItem[];
      const item = ([filename, mimeType, kind]: (typeof FILES)[number]) => {
        const [code, ext] = filename.split(".");
        return { ...one, id: code, code, ext, filename, mimeType, kind, size: 5000 };
      };
      Object.assign(props, { view, items: FILES.map(item) });
    }),
  );

const press = async (element: Element, key?: string) => {
  if (key) fireEvent.keyDown(element, { key });
  else fireEvent.click(element);
  await pause();
};
const windows = () => [...document.querySelectorAll<HTMLElement>('[role="dialog"]')];
/** The viewer: the only window that covers everything. */
const large = () => windows().find((w) => w.className.includes("inset-0 "));
const details = () => windows().find((w) => w !== large())!;
const enlarge = () => details().querySelector<HTMLElement>('button[title="Show it large"]');
const title = (of: HTMLElement) => of.querySelector("h2")!.textContent;

const fetched = vi.fn(async () => new Response("x"));
const paused = vi.fn();
beforeEach(() => {
  vi.stubGlobal("fetch", fetched);
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(paused);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  paused.mockClear();
  fetched.mockClear();
});

/** One click opens what is known of a file, a moment later: it could be the first of two. */
const open = async (name: string) => {
  fireEvent.click(screen.getByText(name));
  await screen.findByRole("dialog", { name });
};

it.each(["grid", "list"] as const)("shows a picture of the library large, and the next one (%s)", async (view) => {
  await library(view);
  await open("morze.jpg");
  expect(title(details())).toBe("morze.jpg");
  expect(large()).toBeUndefined();

  await press(details().querySelector('img[alt="morze.jpg"]')!);
  expect(title(large()!)).toBe("morze.jpg");
  expect(large()!.textContent).toContain("1 of 2");
  // From the panel's own address, whatever host the links are made with.
  expect(large()!.querySelector("img")!.getAttribute("src")).toMatch(/^\/[^/]+\/morze\/raw\.jpg$/);

  // The PDF is passed over, and what is known of a file goes along behind.
  await press(large()!, "ArrowRight");
  expect(title(large()!)).toBe("film.mp4");
  expect(title(details())).toBe("film.mp4");

  await press(large()!, "Escape");
  expect(large()).toBeUndefined();
  expect(title(details())).toBe("film.mp4");
  expect(document.activeElement).toBe(enlarge());
  // Nobody's view: the owner looked.
  expect(fetched).not.toHaveBeenCalled();
});

it("stops the video that is shown small, and offers nothing for what cannot be shown", async () => {
  await library();
  await open("film.mp4");
  await press(enlarge()!);
  expect(paused).toHaveBeenCalled();
  expect(large()!.querySelector("video source")!.getAttribute("src")).toMatch(/\/film\/raw\.mp4$/);
  await press(large()!, "Escape");

  await press(details(), "ArrowLeft");
  expect(title(details())).toBe("umowa.pdf");
  expect(enlarge()).toBeNull();
});
