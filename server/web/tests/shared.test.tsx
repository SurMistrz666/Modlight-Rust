/**
 * What other apps of a phone share with the panel: the worker that takes it
 * (server/public/share-target.js) and the question that is asked about it
 * (src/library/SharedDialog.tsx); and the panel as an app (src/library/install.ts). Not upstream,
 * where a photo of the phone came into Modlight only through the file picker of its browser.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, within } from "@testing-library/react";
import Uppy from "@uppy/core";
import type { ModlightUppy } from "@/components/upload/uppy-client";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

const engines = vi.hoisted(() => [] as unknown[]);
vi.mock("@/components/upload/uppy-client", async (original) => ({
  ...(await original<typeof import("@/components/upload/uppy-client")>()),
  // The panel's engine without the plugin that sends.
  createUppy: () => {
    const uppy = new Uppy({ autoProceed: false });
    engines.push(uppy);
    return uppy;
  },
}));
vi.mock("@/components/upload/duplicate-preflight", () => ({
  preflightDuplicates: async () => ({ hits: [], checked: 0, unchecked: 0 }),
}));

/** As much of a `Response` as the two of them need. jsdom's files are strangers to Node's. */
class Answer {
  headers: Headers;
  constructor(
    private body: unknown,
    init: { headers?: HeadersInit } = {},
  ) {
    this.headers = new Headers(init.headers);
  }
  static json = (value: unknown) => new Answer(JSON.stringify(value));
  static redirect = (to: string, status: number) => ({ to, status });
  text = async () => String(this.body);
  json = async () => JSON.parse(String(this.body));
  blob = async () => this.body;
}

/** The storage of the browser, which the worker and the panel have in common. */
let stored: Map<string, Map<string, Answer>>;
/** After so many entries there is no room left. */
let room = Infinity;
const address = (of: string | { url: string }) =>
  new URL(typeof of === "string" ? of : of.url, "https://files.example.com").href;
const storage = {
  has: async (name: string) => stored.has(name),
  delete: async (name: string) => stored.delete(name),
  open: async (name: string) => {
    if (!stored.has(name)) stored.set(name, new Map());
    const kept = stored.get(name)!;
    return {
      keys: async () => [...kept.keys()].map((url) => ({ url })),
      match: async (of: string) => kept.get(address(of)),
      delete: async (of: string | { url: string }) => kept.delete(address(of)),
      put: async (of: string, answer: Answer) => {
        if (kept.size >= room) throw new DOMException("no room", "QuotaExceededError");
        kept.set(address(of), answer);
      },
    };
  },
};
const names = () =>
  [...(stored.get("modlight-shared")?.entries() ?? [])]
    .filter(([url]) => !url.endsWith("/owner"))
    .map(([, answer]) => decodeURIComponent(answer.headers.get("X-Name") ?? "words"));

/** What a phone does with the form of the manifest; answers where the browser goes then. */
async function share(form: { files?: File[]; title?: string; text?: string; url?: string }) {
  await pause(2); // The time is the number of a share.
  type On = (event: object) => void;
  const on: Record<string, On> = {};
  const self = { addEventListener: (name: string, listener: On) => (on[name] = listener), skipWaiting: () => {} };
  const code = readFileSync(resolve(__dirname, "../../public/share-target.js"), "utf8");
  new Function("self", "caches", "Response", "File", code)(self, storage, Answer, File);
  let answer: Promise<{ to: string; status: number }> | undefined;
  const formData = async () => ({
    get: (name: keyof typeof form) => form[name] ?? null,
    getAll: (name: keyof typeof form) => form[name] ?? [],
  });
  on.fetch({ request: { method: "POST", formData }, respondWith: (a: typeof answer) => (answer = a) });
  const { to, status } = await answer!;
  // Any other answer than "see other" would have the browser post the form to the panel.
  expect(status).toBe(303);
  return to;
}
/** In the layout of the fixtures. */
const DOCS = "33333333-3333-4333-8333-333333333333";
const photo = (name: string) => new File([name], name, { type: "image/jpeg", lastModified: 1_700_000_000_000 });

async function panel(at = "/dashboard", account = "u1") {
  const opened = await openPanel(at, () => {
    const payload = page("dashboard");
    (payload as { layouts: Record<string, any> }).layouts["(app)"].user.id = account;
    return payload;
  });
  await pause(50);
  return opened;
}
/** The queue of the panel. It is there once the first files are on their way into it. */
async function queue(): Promise<ModlightUppy> {
  for (let i = 0; i < 1000 && !(engines[0] as ModlightUppy)?.getFiles().length; i++) await pause(20);
  return engines[0] as ModlightUppy;
}
/** What jsdom's browser does not have. */
const given = new Set<string>();
function give(name: string, value: object) {
  given.add(name);
  Object.defineProperty(navigator, name, { configurable: true, value });
}
/** The page is loaded anew. */
function leave() {
  cleanup();
  engines.length = 0;
}
const press = async (name: string) => {
  // The queue below has a "Cancel" of its own.
  const place = within(screen.queryByRole("dialog") ?? document.body);
  await act(async () => void fireEvent.click(place.getByRole("button", { name })));
  await pause(50);
};

beforeEach(() => {
  stored = new Map();
  room = Infinity;
  engines.length = 0;
  vi.stubGlobal("caches", storage);
  vi.stubGlobal("Response", Answer);
  // jsdom makes no addresses of files.
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:picture");
  vi.spyOn(URL, "revokeObjectURL").mockReturnValue();
  setActionTransport(async () => ({ ok: null }));
});
afterEach(() => {
  leave();
  for (const name of given) delete (navigator as unknown as Record<string, unknown>)[name];
  given.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  setActionTransport(httpTransport);
});

describe("shared files", () => {
  it("are shown first, and sent to the folder chosen for them", async () => {
    const to = await share({ title: "Photos", files: [photo("sea.jpg"), photo("zażółć.jpg")] });
    expect(to).toBe("/dashboard#shared");
    const { settle } = await panel();
    const dialog = screen.getByRole("dialog", { name: "2 shared files" });
    expect(dialog.textContent).toContain("sea.jpg");
    expect(dialog.textContent).toContain("zażółć.jpg");
    expect(dialog.textContent).toContain("Nothing has been sent yet.");
    expect(engines).toEqual([]);

    const folder = within(dialog).getByRole("combobox", { name: "Folder" });
    await act(async () => void fireEvent.keyDown(folder, { key: "Enter" }));
    const docs = await screen.findByRole("option", { name: "Docs" });
    await act(async () => void fireEvent.keyDown(docs, { key: "Enter" }));
    await settle();
    await press("Upload");
    expect(screen.queryByRole("dialog")).toBeNull();
    const uppy = await queue();
    const [sea, polish] = uppy.getFiles();
    expect([sea.name, polish.name]).toEqual(["sea.jpg", "zażółć.jpg"]);
    expect(sea.type).toBe("image/jpeg");
    // The same file to an upload that was interrupted.
    expect((sea.data as File).lastModified).toBe(1_700_000_000_000);
    expect([sea.meta.folderId, polish.meta.folderId]).toEqual([DOCS, DOCS]);

    // Kept until they have arrived, or are called off.
    expect(names()).toEqual(["sea.jpg", "zażółć.jpg"]);
    const link = "https://files.example.com/alicja/sea.jpg";
    uppy.emit("upload-success", sea, { status: 204, body: { xhr: { getResponseHeader: () => link } as never } });
    await pause();
    expect(names()).toEqual(["zażółć.jpg"]);
    uppy.removeFile(polish.id);
    await pause();
    expect(stored.size).toBe(0);

    // And the link goes on to another app.
    const handed = vi.fn(async () => {});
    give("share", handed);
    const usual = window.matchMedia;
    window.matchMedia = (query) => ({ ...usual(query), matches: query === "(pointer: coarse)" });
    uppy.emit("complete", { successful: [sea], failed: [] });
    const button = await screen.findByRole("button", { name: "Share" });
    window.matchMedia = usual;
    await act(async () => void fireEvent.click(button));
    expect(handed.mock.calls).toEqual([[{ title: undefined, url: link }]]);
  });

  it("wait for an answer, and go when they are discarded", async () => {
    await share({ files: [photo("sea.jpg")] });
    await panel();
    fireEvent.keyDown(screen.getByRole("dialog", { name: "A shared file" }), { key: "Escape" });
    await pause(50);
    expect(screen.queryByRole("dialog")).toBeNull();
    leave();
    // Together with what is shared next.
    await share({ files: [photo("land.jpg")] });
    await panel();
    expect(screen.getByRole("dialog", { name: "2 shared files" })).toBeTruthy();
    await press("Discard");
    expect(engines).toEqual([]);
    expect(stored.size).toBe(0);
  });

  it("and a text are asked about one after the other", async () => {
    await share({ files: [photo("sea.jpg")] });
    await share({ text: "Look: https://example.com/a_(b), and more." });
    await panel();
    await press("Upload");
    expect((await queue()).getFiles().map((file) => file.name)).toEqual(["sea.jpg"]);
    expect(screen.getByRole("dialog", { name: "A shared text" })).toBeTruthy();
    const asked: unknown[] = [];
    setActionTransport(async (_, name, args) => {
      if (name === "createShortLink") asked.push(args[0]);
      return { ok: { ok: false, reason: "invalid-url" } };
    });
    await press("Shorten the link");
    expect(asked).toEqual([{ target: "https://example.com/a_(b)" }]);
    await press("Cancel");
    expect(screen.queryByRole("dialog")).toBeNull();
    // Still on its way, and nobody is asked again by a page that comes back to the panel.
    expect(names()).toEqual(["sea.jpg"]);
  });

  it("are for the account that saw them first, and for one window", async () => {
    await share({ files: [photo("sea.jpg")] });
    await panel("/dashboard", "u1");
    expect(screen.getByRole("dialog", { name: "A shared file" })).toBeTruthy();
    leave();
    await panel("/dashboard", "u2");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(names()).toEqual(["sea.jpg"]);
    leave();

    // Another window has been showing the next one: it is sending it perhaps.
    await share({ files: [photo("land.jpg")] });
    const taken = [...stored.get("modlight-shared")!.keys()].at(-1)!.split("/").at(-2);
    give("locks", {
      request: async (name: string, _: object, hold: (lock: object | null) => unknown) =>
        hold(name === `modlight-shared/${taken}` ? null : { name }),
    });
    await panel("/dashboard", "u1");
    const dialog = screen.getByRole("dialog", { name: "A shared file" });
    expect(dialog.textContent).toContain("sea.jpg");
  });

  it("are gone after a day", async () => {
    await share({ files: [photo("sea.jpg")] });
    const later = Date.now() + 25 * 60 * 60 * 1000;
    const clock = vi.spyOn(Date, "now").mockReturnValue(later);
    await panel();
    clock.mockRestore();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(stored.size).toBe(0);
  });

  it("are taken whole or not at all", async () => {
    await share({ files: [photo("sea.jpg")] });
    room = 2;
    expect(await share({ files: [photo("a.jpg"), photo("b.jpg")] })).toBe("/dashboard#not-shared");
    expect(names()).toEqual(["sea.jpg"]);
  });
});

describe("a shared text", () => {
  const asked: unknown[] = [];
  beforeEach(() => {
    asked.length = 0;
    setActionTransport(async (module, name, args) => {
      asked.push([module, name, ...args]);
      if (name === "createShortLink") return { ok: { ok: true, code: "x", url: "https://s.example.com/x" } };
      if (name === "createPaste") return { ok: { code: "p", url: "https://files.example.com/a/p", published: false } };
      return { ok: null };
    });
  });

  it("that is an address becomes a short link", async () => {
    // As Chrome shares a page.
    await share({ title: "An article", text: "https://example.com/article?a=1" });
    await panel();
    const dialog = screen.getByRole("dialog", { name: "A shared link" });
    expect(dialog.textContent).toContain("An article");
    await press("Shorten the link");
    expect(asked).toContainEqual(["shortlinks", "createShortLink", { target: "https://example.com/article?a=1" }]);
    expect(screen.getByRole("dialog", { name: "The link is ready" }).textContent).toContain("https://s.example.com/x");
    expect(stored.size).toBe(0);
  });

  it("becomes a paste, and says who can open it", async () => {
    await share({ title: "Shopping", text: "milk\nbread" });
    await panel();
    expect(screen.getByRole("dialog", { name: "A shared text" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Shorten the link" })).toBeNull();
    await press("Save as a paste");
    expect(asked).toContainEqual(["pastes", "createPaste", { content: "milk\nbread", title: "Shopping" }]);
    const made = screen.getByRole("dialog", { name: "The link is ready" });
    expect(made.textContent).toContain("https://files.example.com/a/p");
    expect(made.textContent).toContain("the link opens for you only");
  });

  it("that is too long is said to be, and is not lost", async () => {
    setActionTransport(async (_, name) => ({ ok: name === "createPaste" ? { refused: "tooLong" } : null }));
    await share({ text: "long" });
    await panel();
    await press("Save as a paste");
    expect(await screen.findByText(/too long for a paste/)).toBeTruthy();
    expect(screen.getByRole("dialog", { name: "A shared text" })).toBeTruthy();
    expect(names()).toEqual(["words"]);
  });
});

describe("the panel as an app", () => {
  it("asks for the share once more when there was no worker yet", async () => {
    window.history.replaceState(null, "", "/dashboard#share-again");
    await panel("/dashboard#share-again");
    expect(await screen.findByText(/Share it once more/)).toBeTruthy();
    // Not with every reload.
    expect(window.location.hash).toBe("");
  });

  it("takes what is shared only once it is one", async () => {
    const register = vi.fn(async () => ({}));
    give("serviceWorker", { register });
    await panel();
    expect(register).not.toHaveBeenCalled();
    leave();
    const usual = window.matchMedia;
    window.matchMedia = (query) => ({ ...usual(query), matches: query.includes("standalone") });
    await panel();
    window.matchMedia = usual;
    expect(register.mock.calls).toEqual([["/share-target.js", { scope: "/dashboard/share" }]]);
    expect(document.head.querySelector('meta[name="theme-color"]')).toBeTruthy();
    leave();
    expect(document.head.querySelector('meta[name="theme-color"]')).toBeNull();
  });

  it("can be installed from the page of integrations", async () => {
    await openPanel("/dashboard/tokens", () => page("dashboard-tokens"));
    expect(screen.queryByRole("button", { name: "Install on this device" })).toBeNull();
    const prompt = vi.fn(async () => ({ outcome: "accepted" }));
    const offer = Object.assign(new Event("beforeinstallprompt", { cancelable: true }), { prompt });
    act(() => void window.dispatchEvent(offer));
    // No banner over the page.
    expect(offer.defaultPrevented).toBe(true);
    await press("Install on this device");
    expect(prompt).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("button", { name: "Install on this device" })).toBeNull();
    await press("QR code of the panel");
    expect(await screen.findByRole("img", { name: `QR code of ${window.location.origin}/dashboard` })).toBeTruthy();
  });
});
