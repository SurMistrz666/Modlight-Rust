/** One search over the whole panel (src/finder), and the addresses it leads to. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, screen } from "@testing-library/react";
import type { FileItem } from "@/components/dashboard/types";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { meant } from "../src/finder/match";
import { openPanel, page, pause } from "./panel";

const FIXTURES: Record<string, string> = {
  "/dashboard/profile": "dashboard-profile",
  "/dashboard/admin": "dashboard-admin",
  "/dashboard/folders": "dashboard-folders",
};
let asked: string[] = [];
let answer: () => unknown;

const panel = (at: string) => openPanel(at, (url) => page(FIXTURES[url.pathname] ?? "dashboard"));

beforeEach(() => {
  asked = [];
  answer = () => ({ ok: { total: 0, items: [] } });
  setActionTransport(async (_module, name, args) => {
    if (name !== "findFiles") return { ok: name === "listAdminUsers" ? [] : null };
    asked.push(args[0] as string);
    return answer() as { ok: unknown };
  });
  vi.stubGlobal("fetch", async () => new Response("x"));
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  setActionTransport(httpTransport);
});

const hotkey = () => fireEvent.keyDown(document.activeElement ?? document.body, { key: "k", code: "KeyK", ctrlKey: true });
const field = () => screen.findByPlaceholderText("Find a file, a folder or a page");
const type = async (text: string, ms = 30) => {
  fireEvent.change(await field(), { target: { value: text } });
  await pause(ms);
};
const press = async (key: string) => {
  fireEvent.keyDown(await field(), { key });
  await pause(100);
};
const options = () => [...document.querySelectorAll('[role="dialog"] [role="option"]')].map((row) => row.textContent);
const here = ({ pathname, search, hash }: { pathname: string; search: string; hash: string }) => pathname + search + hash;

describe("the search over the panel", () => {
  it("opens with its key and with its button, and gives the focus back", async () => {
    await panel("/dashboard?all=1");
    const button = screen.getAllByRole("button", { name: /^Search/ })[0];
    button.focus();
    hotkey();
    const input = await field();
    expect(document.activeElement).toBe(input);
    // Every page, before anything is typed.
    expect(options()).toEqual(expect.arrayContaining(["Folders", "Trash", "Settings", "Admin"]));
    hotkey();
    await pause(100);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(button);
    fireEvent.click(button);
    await field();
  });

  it("stays away while another window is open", async () => {
    await panel("/dashboard?all=1");
    fireEvent.click(screen.getByRole("button", { name: "Menu" }));
    await pause();
    hotkey();
    await pause(100);
    expect(screen.queryByPlaceholderText("Find a file, a folder or a page")).toBeNull();
  });

  it("finds a card of the settings by what somebody calls it, and marks it there", async () => {
    const { router, settle } = await panel("/dashboard?all=1");
    hotkey();
    await type("2FA");
    expect(options()).toEqual(["SecuritySettings"]);
    await press("Enter");
    await settle();
    expect(here(router.state.location)).toBe("/dashboard/profile#security");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.querySelector("[data-marked]")!.textContent).toContain("Security");
  });

  it("finds files while somebody types, and opens the details of one", async () => {
    const files: FileItem[] = [];
    page("dashboard", (props) => files.push(...props.items));
    const file = files[1];
    answer = () => ({ ok: { total: 12, items: files.slice(0, 2) } });
    const { router, settle } = await panel("/dashboard/folders");
    hotkey();
    // One question for three letters, and none for a blank.
    await type(" ");
    await type("sc");
    await type("scr");
    await type("scr ", 300);
    expect(asked).toEqual(["scr"]);
    const found = options();
    expect(found.slice(-3)).toEqual([
      expect.stringContaining(files[0].filename),
      expect.stringContaining(file.filename),
      "Show all 12 files",
    ]);
    await press("End");
    await press("ArrowUp");
    await press("Enter");
    await settle();
    expect(here(router.state.location)).toBe(`/dashboard?all=1&search=scr#${file.code}`);
    expect((await screen.findByRole("dialog", { name: file.filename })).textContent).toContain(file.filename);
  });

  it("copies the link of the chosen file, the one its tile copies", async () => {
    let ending = "";
    const files: FileItem[] = [];
    page("dashboard", ({ items, userCode }) => {
      files.push(...items);
      ending = `${userCode}/${files[0].code}`;
    });
    const file = files[0];
    const copied: string[] = [];
    vi.stubGlobal("navigator", {
      ...{ platform: "Win32", userAgent: "x", language: "en" },
      clipboard: { writeText: async (text: string) => void copied.push(text) },
    });
    for (const [copyRaw, link] of [
      [false, `https://files.example.com/${ending}.${file.ext}`],
      [true, `https://files.example.com/${ending}/raw.${file.ext}`],
    ] as const) {
      answer = () => ({ ok: { total: 1, items: [file], linkBase: "https://files.example.com", copyRaw } });
      const { view } = await panel("/dashboard?all=1");
      hotkey();
      await type("qqqq", 300);
      fireEvent.keyDown(await field(), { key: "Enter", ctrlKey: true });
      await pause(100);
      expect(copied.pop()).toBe(link);
      expect(screen.queryByPlaceholderText("Find a file, a folder or a page")).toBeNull();
      view.unmount();
    }
    // Of a page there is no link to copy, and it does not open.
    const { router } = await panel("/dashboard?all=1");
    hotkey();
    await type("trash");
    fireEvent.keyDown(await field(), { key: "Enter", ctrlKey: true });
    await pause(100);
    expect(copied).toEqual([]);
    expect(router.state.location.pathname).toBe("/dashboard");
    await field();
  });

  it("says that nothing was found, and that it could not look", async () => {
    await panel("/dashboard?all=1");
    hotkey();
    await type("qqq", 300);
    expect((await screen.findByRole("status")).textContent).toBe("Nothing found");
    answer = () => {
      throw new Error("offline");
    };
    await type("qqqq", 300);
    expect((await screen.findByRole("alert")).textContent).toMatch(/^Couldn't search the files/);
  });
});

describe("the tabs of the administration", () => {
  it("have addresses", async () => {
    const { router } = await panel("/dashboard/admin#mail");
    const chosen = () => document.querySelector('[role="tab"][data-state="active"]')!.textContent!.trim();
    expect(chosen()).toMatch(/^Mail/);
    fireEvent.mouseDown(screen.getByRole("tab", { name: /^Users/ }), { button: 0 });
    await pause();
    expect(chosen()).toMatch(/^Users/);
    expect(here(router.state.location)).toBe("/dashboard/admin#users");
  });
});

it("knows which place is meant", () => {
  const places = [
    { name: "Zdjęcia", under: "" },
    { name: "Rzym", under: "Zdjęcia / 2026" },
    { name: "Stare zdjęcia", under: "" },
    { name: "Ustawienia", words: "hasło kod" },
  ];
  const names = (query: string) => meant(places, query, 9).map((place) => place.name);
  expect(names("zdjecia")).toEqual(["Zdjęcia", "Stare zdjęcia"]);
  // The folders above it tell one from another, but alone they are not what is looked for.
  expect(names("2026 rzym")).toEqual(["Rzym"]);
  expect(names("2026")).toEqual([]);
  // Another word for it: from its first letter, not from the middle.
  expect(names("HASLO")).toEqual(["Ustawienia"]);
  expect(names("aslo")).toEqual([]);
  expect(names("(")).toEqual([]);
  expect(names("  ")).toEqual([]);
});
