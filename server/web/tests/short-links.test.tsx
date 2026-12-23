/**
 * The page of short links (src/links): one page of them at a time, a search, a filter and an
 * order, and links that can be changed. Upstream's page listed every link of the account and
 * could only make and delete them.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, within } from "@testing-library/react";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

let calls: [string, unknown[]][] = [];
let answer: (name: string) => unknown;

beforeEach(() => {
  calls = [];
  answer = () => ({ ok: true });
  setActionTransport(async (_module, name, args) => {
    calls.push([name, args]);
    return { ok: answer(name) };
  });
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: vi.fn(async () => {}) },
  });
});
afterEach(() => {
  cleanup();
  setActionTransport(httpTransport);
});

const link = (n: number, more: object = {}) => ({
  id: `aaaaaaaa-0000-4000-8000-${String(n).padStart(12, "0")}`,
  code: `alicja/l${n}`,
  url: `https://files.example.com/s/alicja/l${n}`,
  target: `https://example.org/${n}`,
  clicks: n,
  hasPassword: false,
  lastUsedAt: null,
  expiresAt: null,
  createdAt: "2026-10-01T09:00:00.000Z",
  ...more,
});

/** The page as the server answers it for `url`, out of `all` links. */
function links(url: URL, all: ReturnType<typeof link>[], more: object = {}) {
  return page("dashboard-links", (props) => {
    const search = url.searchParams.get("search") ?? "";
    const found = all.filter((l) => l.code.includes(search));
    const at = Number(url.searchParams.get("page") ?? 1);
    props.links = found.slice((at - 1) * 30, at * 30);
    props.result = { total: found.length, all: all.length, expired: 0, page: at, perPage: 30, ...more };
    props.search = search;
    props.sort = url.searchParams.get("sort") ?? "newest";
    props.show = url.searchParams.get("show") ?? "";
  });
}

const many = (n: number) => Array.from({ length: n }, (_, i) => link(i + 1));
const codes = () => [...document.querySelectorAll("li code")].map((c) => c.textContent);
const type = (el: Element, value: string) => fireEvent.change(el, { target: { value } });

describe("the page of links", () => {
  it("asks the server for a search, and starts it at the first page", async () => {
    const asked: string[] = [];
    const { router } = await openPanel("/dashboard/links?page=2", (url) => {
      asked.push(url.search);
      return links(url, many(64));
    });
    expect(codes()).toHaveLength(30);
    // The badge counts the account's links, not those of the page.
    expect(screen.getByText("64", { selector: "[data-slot=badge]" })).toBeTruthy();

    type(screen.getByRole("textbox", { name: "Search by address or name" }), " l64 ");
    await pause(400);
    expect(router.state.location.search).toBe("?search=l64");
    expect(asked.at(-1)).toBe("?search=l64");
    expect(codes()).toEqual(["files.example.com/s/alicja/l64"]);

    type(screen.getByRole("textbox", { name: "Search by address or name" }), "nowhere");
    await pause(400);
    expect(screen.getByText("No link matches")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Show all links" }));
    await pause();
    expect(router.state.location.search).toBe("");
    expect((screen.getByRole("textbox", { name: "Search by address or name" }) as HTMLInputElement).value).toBe("");
    expect(codes()).toHaveLength(30);
  });

  it("does without a search for a handful of links", async () => {
    await openPanel("/dashboard/links", (url) => links(url, many(5)));
    expect(codes()).toHaveLength(5);
    expect(screen.queryByRole("search")).toBeNull();
  });

  it("shows a new link, wherever in the list one was", async () => {
    answer = () => ({ ok: true, code: "alicja/new", url: "https://files.example.com/s/alicja/new" });
    const { router } = await openPanel("/dashboard/links?page=2&sort=oldest", (url) => links(url, many(64)));
    type(screen.getByLabelText("Destination URL"), "https://example.org/new");
    fireEvent.click(screen.getByRole("button", { name: "Create short link" }));
    await pause(60);
    expect(calls[0][0]).toBe("createShortLink");
    expect(router.state.location.search).toBe("");
  });

  it("refuses a password of spaces instead of making an open link", async () => {
    await openPanel("/dashboard/links", (url) => links(url, []));
    type(screen.getByLabelText("Destination URL"), "https://example.org/new");
    type(screen.getByLabelText(/^Password/), "   ");
    fireEvent.click(screen.getByRole("button", { name: "Create short link" }));
    await pause(60);
    expect(calls).toEqual([]);
    expect(screen.getByText("A password can't be only spaces")).toBeTruthy();
  });

  it("shows on a domain of the links' own the address they have there", async () => {
    await openPanel("/dashboard/links", (url) => {
      const payload = links(url, [link(1, { url: "https://s.example.com/alicja/l1" })]);
      const layouts = (payload as unknown as { layouts: { root: { config: { shortUrl: string } } } }).layouts;
      layouts.root = { ...layouts.root, config: { ...layouts.root.config, shortUrl: "https://s.example.com" } };
      return payload;
    });
    expect(codes()).toEqual(["s.example.com/alicja/l1"]);
    fireEvent.click(screen.getByRole("button", { name: "Copy short link" }));
    await pause();
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith("https://s.example.com/alicja/l1");
    type(screen.getByLabelText(/^Custom code/), "Promo 2026");
    expect(screen.getByText("https://s.example.com/alicja/promo-2026")).toBeTruthy();
  });

  it("deletes those that have expired together, once that is confirmed", async () => {
    answer = () => 3;
    await openPanel("/dashboard/links", (url) => links(url, many(8), { expired: 3 }));
    const button = () => screen.getByRole("button", { name: "Delete 3 expired links" });
    fireEvent.click(button(), { detail: 1 });
    // The second click of a double click is no answer.
    fireEvent.click(button(), { detail: 2 });
    await pause(60);
    expect(calls).toEqual([]);
    expect(screen.getByText("This cannot be undone. Their addresses will be free again.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByText(/This cannot be undone/)).toBeNull();

    fireEvent.click(button(), { detail: 1 });
    fireEvent.click(button(), { detail: 1 });
    await pause(60);
    expect(calls).toEqual([["deleteExpiredShortLinks", []]]);
    expect(screen.getByText("3 expired links deleted")).toBeTruthy();
    expect(screen.queryByText(/This cannot be undone/)).toBeNull();
  });
});

describe("a link that is changed", () => {
  async function openEditor(more: object = {}) {
    await openPanel("/dashboard/links", (url) => links(url, [link(1, more)]));
    fireEvent.click(screen.getByRole("button", { name: "Edit short link" }));
    await pause();
    const dialog = within(screen.getByRole("dialog"));
    const save = dialog.getByRole("button", { name: "Save" }) as HTMLButtonElement;
    return { dialog, save };
  }

  it("sends only what is different", async () => {
    const { dialog, save } = await openEditor({ expiresAt: "2030-05-04T10:20:37.123Z" });
    expect(save.disabled).toBe(true);
    // The seconds the field does not show are no change.
    type(dialog.getByLabelText("Destination URL"), "https://example.org/other");
    fireEvent.click(save);
    await pause(60);
    expect(calls).toEqual([["editShortLink", [link(1).id, { target: "https://example.org/other" }]]]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("Short link saved")).toBeTruthy();
  });

  it("takes the password and the expiry off", async () => {
    const { dialog, save } = await openEditor({ expiresAt: "2030-05-04T10:20:37.123Z", hasPassword: true });
    fireEvent.click(dialog.getByRole("button", { name: "Never" }));
    fireEvent.click(dialog.getByRole("checkbox", { name: "Remove password" }));
    fireEvent.click(save);
    await pause(60);
    expect(calls).toEqual([["editShortLink", [link(1).id, { expiresAt: null, password: null }]]]);
  });

  it("says that a time in the past ends the link, and what the server refuses", async () => {
    const { dialog, save } = await openEditor();
    expect(dialog.getByText("Never expires.")).toBeTruthy();
    type(dialog.getByLabelText("Expiry"), "2026-01-01T10:00");
    expect(dialog.getByText("This time has passed: the link stops working at once.")).toBeTruthy();
    fireEvent.click(dialog.getByRole("button", { name: "Never" }));
    type(dialog.getByLabelText("Destination URL"), "not an address");
    answer = () => ({ ok: false, reason: "invalid-url" });
    await act(async () => fireEvent.click(save));
    await pause(60);
    expect(screen.getByText("Enter a valid http(s) URL")).toBeTruthy();
    // What was typed is still there to be put right.
    expect((dialog.getByLabelText("Destination URL") as HTMLInputElement).value).toBe("not an address");
  });
});
