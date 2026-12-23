/**
 * The panel's upload queue (src/overrides/components/transfers/TransfersProvider.tsx):
 * a file picked in Uppy's own Dashboard goes to the folder the page names, and a second
 * batch with duplicates waits for the first one's answer. Upstream sent the first to the
 * account's default folder, and replaced the first batch's question with the second's: the
 * first batch then stood still for good. And files dropped while the engine cannot be
 * loaded are not forgotten without a word. What is pasted is uploaded like a drop, and
 * nothing that lands on the page of the encrypted uploader leaves unencrypted
 * (src/library/bring-files.ts).
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen } from "@testing-library/react";
import Uppy from "@uppy/core";
import type { ModlightUppy } from "@/components/upload/uppy-client";
import { createEngine } from "../src/overrides/components/upload/EncryptedUploader";
import { encryptedEngine, forgetEncryptedUploads } from "../src/encrypted-uploads/store";
import { adaptEngine, whyNot } from "../src/library/upload-engine";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

const engines = vi.hoisted(() => [] as unknown[]);
const gone = vi.hoisted(() => ({ value: false }));
vi.mock("@/components/upload/uppy-client", async (original) => ({
  ...(await original<typeof import("@/components/upload/uppy-client")>()),
  // The panel's engine without the plugin that sends.
  createUppy: () => {
    if (gone.value) throw new TypeError("Failed to fetch dynamically imported module");
    const uppy = new Uppy({ autoProceed: false });
    engines.push(uppy);
    return uppy;
  },
}));
const signOut = vi.hoisted(() => vi.fn(async () => ({})));
vi.mock("@/lib/auth-client", async (original) => ({
  ...(await original<typeof import("@/lib/auth-client")>()),
  signOut,
}));
vi.mock("@/components/upload/duplicate-preflight", () => ({
  preflightDuplicates: async (files: { id: string; name: string; size: number }[]) => ({
    hits: files.map((f) => ({
      ...f,
      checksum: "ab",
      copies: 1,
      existing: { id: f.id, code: "c", filename: `old ${f.name}`, url: "https://x.test/c", createdAt: "2026-01-01T00:00:00Z" },
    })),
    checked: files.length,
    unchecked: 0,
  }),
}));

afterEach(() => {
  act(() => forgetEncryptedUploads());
  setActionTransport(httpTransport);
  gone.value = false;
  engines.length = 0;
});

async function uploadPage(at: string) {
  setActionTransport(async () => ({ ok: null }));
  const panel = await openPanel(at, () => page("dashboard-upload"));
  for (let i = 0; i < 1000 && engines.length === 0; i++) await pause(20);
  return { ...panel, uppy: engines[0] as ModlightUppy };
}
const add = (uppy: ModlightUppy, name: string) =>
  uppy.addFile({ name, type: "text/plain", data: new File([name], name), source: "Dashboard" });

const FOLDER = "11111111-1111-4111-8111-111111111111";

describe("a file picked in the Dashboard", () => {
  it("goes to the folder of the page", async () => {
    const { uppy, view, go } = await uploadPage(`/dashboard/upload?folder=${FOLDER}`);
    expect(uppy.getFile(add(uppy, "a.txt")).meta.folderId).toBe(FOLDER);
    // "No folder" is an answer as well; without one the account's default applies.
    await go("/dashboard/upload?folder=none");
    expect(uppy.getFile(add(uppy, "b.txt")).meta.folderId).toBe("root");
    await go("/dashboard/upload");
    expect(uppy.getFile(add(uppy, "c.txt")).meta.folderId).toBeUndefined();
    view.unmount();
  });
});

/**
 * An upload that was interrupted is picked up where it stopped, and the server knew only the
 * folder it had been begun for: the file dropped into another one went to the first.
 */
describe("the requests of an upload", () => {
  it("name the folder the file is meant for", async () => {
    const { createUppy } = await vi.importActual<typeof import("@/components/upload/uppy-client")>(
      "@/components/upload/uppy-client",
    );
    const uppy = createUppy();
    adaptEngine(uppy, "u1");
    const { headers } = uppy.getPlugin("Tus")!.opts as { headers: (file: unknown) => object };
    const file = add(uppy, "a.txt");
    expect(headers(uppy.getFile(file))).toEqual({ "X-Modlight-Folder": "" });
    uppy.setFileMeta(file, { folderId: FOLDER });
    expect(headers(uppy.getFile(file))).toEqual({ "X-Modlight-Folder": FOLDER });
    uppy.destroy();
  });
});

/**
 * The queue goes on under the login page, with the session of whoever signs in there: the
 * files that waited for their turn went into that account.
 */
describe("a queue and its account", () => {
  const signedIn = (id: string) => () => {
    const payload = page("dashboard-upload");
    (payload as { layouts: Record<string, any> }).layouts["(app)"].user.id = id;
    return payload;
  };

  it("belong together", async () => {
    setActionTransport(async () => ({ ok: null }));
    let now = signedIn("u1");
    const { view, refresh } = await openPanel("/dashboard/upload", () => now());
    for (let i = 0; i < 1000 && engines.length === 0; i++) await pause(20);
    const first = engines[0] as ModlightUppy;
    const file = add(first, "a.txt");
    expect(first.getFile(file).meta).toMatchObject({ account: "u1" });
    // Somebody else has signed in, in another tab.
    now = signedIn("u2");
    await refresh();
    for (let i = 0; i < 1000 && engines.length === 1; i++) await pause(20);
    const second = engines[1] as ModlightUppy;
    expect(second.getFiles()).toEqual([]);
    expect(second.getFile(add(second, "b.txt")).meta).toMatchObject({ account: "u2" });
    expect(first.getFile(file).meta).toMatchObject({ account: "u1" });
    view.unmount();
  });

  it("are asked about before signing out, which stops it", async () => {
    const { uppy, view } = await uploadPage("/dashboard/upload");
    add(uppy, "a.txt");
    await pause(100);
    await act(async () => {
      fireEvent.keyDown(screen.getByRole("button", { name: "Alicja" }), { key: "Enter" });
    });
    await act(async () => {
      fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out" }));
    });
    expect(await screen.findByText(/^Files are still being uploaded/)).toBeTruthy();
    expect([signOut.mock.calls.length, uppy.getFiles().length]).toEqual([0, 1]);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Sign out" }));
    });
    expect([signOut.mock.calls.length, uppy.getFiles().length]).toEqual([1, 0]);
    view.unmount();
  });
});

describe("a file that did not arrive", () => {
  /** All that could be read of it in the dock was "tus: unexpected response while creating…". */
  it("says why, not what was asked", async () => {
    const said = (status: string, answer: string) =>
      `tus: unexpected response while creating upload, originated from request (method: POST, url: /api/files, response code: ${status}, response text: ${answer}, request id: n/a)`;
    const words = (key: string) => key;
    expect(whyNot(said("413", "Maximum size exceeded\n"), words)).toBe("whyNotBig");
    expect(whyNot(said("507", "Quota exceeded."), words)).toBe("whyNotRoom");
    expect(whyNot(said("507", "Server is low on disk space; upload rejected."), words)).toBe("whyNotDisk");
    expect(whyNot(said("403", "Folder not found."), words)).toBe("whyNotFolder");
    expect(whyNot(said("403", "Another account has signed in since."), words)).toBe("whyNotAccount");
    expect(whyNot(said("401", "Sign in or send a valid API token."), words)).toBe("whyNotSignedIn");
    expect(whyNot(said("n/a", "n/a"), words)).toBe("whyNotLine");
    expect(whyNot("something else", words)).toBe("something else");
  });
});

describe("files dropped anywhere in the panel", () => {
  /**
   * The engine is loaded with the first of them. In a tab left open over an update of the
   * server its file no longer exists, and nothing happened, then or at any later drop.
   */
  it("say so when the engine cannot be loaded, and are taken once it can", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    setActionTransport(async () => ({ ok: null }));
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    const drop = async (name: string) => {
      const event = new Event("drop", { bubbles: true, cancelable: true });
      const file = new File([name], name, { type: "text/plain" });
      Object.assign(event, { dataTransfer: { types: ["Files"], files: [file], items: [] } });
      await act(async () => {
        document.body.dispatchEvent(event);
      });
      await pause();
    };
    gone.value = true;
    await drop("lost.txt");
    expect(await screen.findByText(/^Uploading could not start/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Reload" })).toBeTruthy();
    expect(engines).toHaveLength(0);

    gone.value = false;
    await drop("taken.txt");
    expect((engines[0] as ModlightUppy).getFiles().map((f) => f.name)).toEqual(["taken.txt"]);
    quiet.mockRestore();
    view.unmount();
  });
});

/**
 * A row of the queue stays when its file has arrived, and Uppy takes no file it has a row of:
 * deleted, or wanted in another folder too, it was "already in the queue", and in a drop with
 * other files it was left out without a word.
 */
describe("a file that was sent before", () => {
  it("is sent again once it has arrived or failed", async () => {
    const { uppy, view, go } = await uploadPage(`/dashboard/upload?folder=${FOLDER}`);
    // As a file on the disk: the same name, size and date.
    const pick = (name: string) => new File([name], name, { type: "text/plain", lastModified: 1 });
    const added = (name: string) => uppy.addFile({ name, type: "text/plain", data: pick(name) });
    const [arrived, failed, waits] = ["a.txt", "b.txt", "c.txt"].map(added);
    const done = { uploadStarted: 1, uploadComplete: true, percentage: 100, bytesUploaded: 5, bytesTotal: 5 };
    uppy.setFileState(arrived, { progress: done });
    uppy.setFileState(failed, { error: "Quota exceeded." });
    await go("/dashboard/upload?folder=none");
    expect([added("a.txt"), added("b.txt")]).toEqual([arrived, failed]);
    for (const id of [arrived, failed]) {
      const { error, meta, progress: now } = uppy.getFile(id);
      expect([error, now.uploadComplete, meta.folderId]).toEqual([undefined, false, "root"]);
    }
    // One that has not been sent yet is still there once.
    expect(() => added("c.txt")).toThrow();
    expect(uppy.getFiles().map((f) => f.id)).toHaveLength(3);
    expect(uppy.getFile(waits)).toBeTruthy();
    view.unmount();
  });
});

type Dropped = { name: string } & ({ file: File | null } | { inside: Dropped[] | null });
/** A thing on the disk, as a browser hands it over in a drop. `null` cannot be read. */
function entry(thing: Dropped): object {
  if ("file" in thing) {
    const file = (ok: (file: File) => void, fail: () => void) => (thing.file ? ok(thing.file) : fail());
    return { name: thing.name, isFile: true, isDirectory: false, file };
  }
  // A hundred at a time, and then none.
  const createReader = () => {
    const left = thing.inside?.map(entry);
    return { readEntries: (ok: (some: object[]) => void, fail: () => void) => (left ? ok(left.splice(0, 100)) : fail()) };
  };
  return { name: thing.name, isFile: false, isDirectory: true, createReader };
}

/**
 * A dropped folder ended without a word at its 500th file ("500 of 500", and the same 500 when
 * it was dropped once more), at the eighth folder down and at whatever could not be read; and
 * of two files that are alike in name, size and date, in two of its folders, one was left out.
 */
describe("a dropped folder", () => {
  /** What the systems leave in a folder and hide from its owner was three files more in it. */
  it("comes without what the computer keeps in it for itself", async () => {
    const hidden = [".DS_Store", "._1.jpg", "Thumbs.db", "desktop.ini"].map(photo);
    const { files, view } = await dropped([photo("1.jpg"), ...hidden, photo(".gitignore")]);
    expect(files.map((file) => file.name)).toEqual(["1.jpg", ".gitignore"]);
    view.unmount();
    engines.length = 0;

    // In Uppy's own window as well; picked by itself, it is wanted.
    const page = await uploadPage("/dashboard/upload");
    const names = ["1.txt", ".DS_Store"];
    const pick = (folder: string) =>
      page.uppy.addFiles(names.map((name) => ({ name, data: new File([folder], name), meta: { relativePath: folder ? folder + name : null } })));
    pick("Rome/");
    expect(page.uppy.getFiles().map((file) => file.name)).toEqual(["1.txt"]);
    pick("");
    expect(page.uppy.getFiles().map((file) => file.name)).toEqual(["1.txt", "1.txt", ".DS_Store"]);
    page.view.unmount();
  });

  const photo = (name: string): Dropped => ({ name, file: new File(["x"], name, { type: "image/jpeg", lastModified: 1 }) });
  const photos = (count: number) => Array.from({ length: count }, (_, i) => photo(`${i}.jpg`));

  async function dropped(inside: Dropped[]) {
    setActionTransport(async () => ({ ok: null }));
    const { view } = await openPanel(`/dashboard?folder=${FOLDER}`, () => page("dashboard"));
    const event = new Event("drop", { bubbles: true, cancelable: true });
    const item = { kind: "file", webkitGetAsEntry: () => entry({ name: "Rome", inside }) };
    Object.assign(event, { dataTransfer: { types: ["Files"], files: [], items: [item] } });
    await act(async () => {
      document.body.dispatchEvent(event);
    });
    await pause(300);
    return { files: (engines[0] as ModlightUppy | undefined)?.getFiles() ?? [], view };
  }

  /** The engine arrives with the first drop, which was on its way before anybody could ask. */
  it("is asked about when it is the first thing on the page, too", async () => {
    const { files, view } = await dropped([photo("1.jpg")]);
    expect(files).toHaveLength(1);
    const answer = async (name: string | RegExp) => {
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name }));
      });
      await pause(100);
    };
    await answer("Keep the folders");
    expect(screen.getByRole("dialog").textContent).toContain("You already have this file");
    view.unmount();
  });

  it("comes in whole", async () => {
    let deep = [photo("deep.jpg")];
    for (let i = 0; i < 12; i++) deep = [{ name: `${i}`, inside: deep }];
    const twins = ["a", "b"].map((name) => ({ name, inside: [photo("cover.jpg")] }));
    const { files, view } = await dropped([...photos(620), ...deep, ...twins]);
    expect(files).toHaveLength(620 + 1 + 2);
    expect(files.filter((file) => file.name === "cover.jpg").map((file) => file.meta.relativePath)).toEqual([
      "Rome/a/cover.jpg",
      "Rome/b/cover.jpg",
    ]);
    expect(new Set(files.map((file) => file.meta.folderId))).toEqual(new Set([FOLDER]));
    view.unmount();
  });

  it("is not begun when it is far too much, and says so", async () => {
    const { files, view } = await dropped(photos(5001));
    expect(await screen.findByText(/^Nothing was uploaded: that is more than 5,000 files/)).toBeTruthy();
    expect(files).toEqual([]);
    view.unmount();
  });

  it("names what could not be read, and brings the rest", async () => {
    const { files, view } = await dropped([photo("1.jpg"), { name: "2.jpg", file: null }, { name: "locked", inside: null }]);
    expect(await screen.findByText(/^2 items could not be read/)).toBeTruthy();
    expect(screen.getByText("Rome/2.jpg, Rome/locked")).toBeTruthy();
    expect(files.map((file) => file.name)).toEqual(["1.jpg"]);
    view.unmount();
  });
});

/** Something of the computer's arrives at an element: by Ctrl+V, or let go over it. */
async function bring(type: "paste" | "drop", at: Element, files: File[], text: Record<string, string> = {}) {
  const data = { types: ["Files"], files, items: [], getData: (kind: string) => text[kind] ?? "" };
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, { [type === "paste" ? "clipboardData" : "dataTransfer"]: data });
  await act(async () => {
    at.dispatchEvent(event);
  });
  await pause(100);
  return event.defaultPrevented;
}
const picture = () => new File(["pixels"], "image.png", { type: "image/png" });

describe("what is pasted on a page of the panel", () => {
  it("is uploaded into the open folder, under a name that says when", async () => {
    setActionTransport(async () => ({ ok: null }));
    const { view } = await openPanel(`/dashboard?folder=${FOLDER}`, () => page("dashboard"));
    // A browser's "Copy image": the picture, and HTML with nothing to read in it.
    const copied = { "text/html": '<meta charset="utf-8"><img src="https://x.test/cat.png">' };
    expect(await bring("paste", document.body, [picture()], copied)).toBe(true);
    await act(async () => {
      fireEvent.click(await screen.findByRole("button", { name: /anyway/i }));
    });
    const report = new File(["a"], "report.pdf", { type: "application/pdf" });
    await bring("paste", document.body, [report], { "text/plain": "report.pdf" });
    const files = (engines[0] as ModlightUppy).getFiles();
    expect(files.map((f) => f.name)).toEqual([
      expect.stringMatching(/^Pasted \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\.png$/),
      "report.pdf",
    ]);
    expect(files.map((f) => f.meta.folderId)).toEqual([FOLDER, FOLDER]);
    view.unmount();
  });

  it("is left alone where it is somebody else's, and where it is text", async () => {
    setActionTransport(async () => ({ ok: null }));
    const { view } = await openPanel("/dashboard?all=1", () => page("dashboard"));
    expect(await bring("paste", view.container.querySelector("input")!, [picture()])).toBe(false);
    // Cells copied in Excel, which come with a picture of themselves.
    const cells = { "text/html": "<table><tr><td>12</td></tr></table>", "text/plain": "12" };
    expect(await bring("paste", document.body, [picture()], cells)).toBe(false);
    const dialog = document.body.appendChild(document.createElement("div"));
    dialog.setAttribute("role", "dialog");
    dialog.dataset.state = "open";
    expect(await bring("paste", document.body, [picture()])).toBe(false);
    dialog.remove();
    expect(engines).toHaveLength(0);
    view.unmount();
  });
});

describe("a paste on the upload page", () => {
  // Uppy takes whatever is pasted while its window has the focus (its "browse files" was
  // clicked), though the event arrives at the page's body.
  it("is taken once while Uppy's window has the focus", async () => {
    const { view, uppy } = await uploadPage("/dashboard/upload");
    const copied = () => new File(["words"], "image.txt", { type: "text/plain" });
    const focusUppy = async () => {
      let button: HTMLElement | null = null;
      for (let i = 0; i < 1000 && !button; i++) {
        await pause(20);
        button = view.container.querySelector<HTMLElement>(".uppy-Dashboard button:not([disabled])");
      }
      button!.focus();
      expect(document.activeElement).toBe(button);
    };
    await focusUppy();
    await bring("paste", document.body, [copied()]);
    expect(uppy.getFiles().map((f) => f.name)).toEqual(["image.txt"]);

    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: /^End-to-end encrypted/ }));
    });
    await focusUppy();
    await bring("paste", document.body, [copied()]);
    expect(encryptedEngine(createEngine).getFiles().map((f) => f.name)).toEqual(["image.txt"]);
    expect(uppy.getFiles()).toHaveLength(1);
    view.unmount();
  });
});

describe("the page of the encrypted uploader", () => {
  // A file let go beside Uppy's window, on the sidebar say, was the standard uploader's: it
  // was sent as it was. Beside the window but inside the uploader it was nobody's, and the
  // browser opened it in place of the panel.
  it("encrypts whatever lands on it", async () => {
    const { view, uppy } = await uploadPage("/dashboard/upload");
    const choose = (name: RegExp) =>
      act(async () => {
        fireEvent.click(screen.getByRole("tab", { name }));
      });
    await choose(/^End-to-end encrypted/);
    // At once: the uploader's own window is still being loaded.
    const at = (name: string) => new File([name], name);
    expect(await bring("drop", document.body, [at("early.txt")])).toBe(true);
    const inside = view.container.querySelector("[data-no-global-drop]")!;
    expect(await bring("drop", inside.querySelector("ul")!, [at("beside.txt")])).toBe(true);
    expect(await bring("paste", document.body, [at("pasted.txt")])).toBe(true);
    const names = () => encryptedEngine(createEngine).getFiles().map((f) => f.name);
    expect(names()).toEqual(["early.txt", "beside.txt", "pasted.txt"]);
    expect(uppy.getFiles()).toEqual([]);

    // The other tab, and any other page, is the standard uploader's again.
    await choose(/^Standard upload/);
    await bring("drop", document.body, [at("plain.txt")]);
    expect(uppy.getFiles().map((f) => f.name)).toEqual(["plain.txt"]);
    expect(names()).toHaveLength(3);
    view.unmount();
  });
});

describe("the folder chosen on the upload page", () => {
  it("is the one of everything that still waits there", async () => {
    const { uppy, view, router, settle } = await uploadPage("/dashboard/upload");
    const early = add(uppy, "early.txt");
    const pick = async (name: string) => {
      const box = screen.getByRole("combobox", { name: "Folder" });
      await act(async () => {
        fireEvent.keyDown(box, { key: "Enter" });
      });
      await act(async () => {
        fireEvent.keyDown(await screen.findByRole("option", { name }), { key: "Enter" });
      });
      await settle();
    };
    await pick("Screenshots");
    expect(router.state.location.search).toBe(`?folder=${FOLDER}`);
    expect(uppy.getFile(early).meta.folderId).toBe(FOLDER);
    await pick("No folder");
    expect(router.state.location.search).toBe("?folder=none");
    expect(uppy.getFile(early).meta.folderId).toBe("root");
    await pick("Default folder from your profile");
    expect(router.state.location.search).toBe("");
    // Empty: the server's word for "the default".
    expect(uppy.getFile(early).meta.folderId).toBe("");
    view.unmount();
  });
});

describe("two batches with duplicates", () => {
  it("are asked about one after the other", async () => {
    const { uppy, view } = await uploadPage("/dashboard/upload");
    const done: string[] = [];
    await act(async () => {
      add(uppy, "first.txt");
      void uppy.upload().then(() => done.push("first"));
    });
    await pause();
    expect((await screen.findByRole("dialog")).textContent).toContain("first.txt");
    await act(async () => {
      add(uppy, "second.txt");
      void uppy.upload().then(() => done.push("second"));
    });
    await pause();
    expect(screen.getByRole("dialog").textContent).toContain("first.txt");
    expect(done).toEqual([]);

    const answer = async () => {
      const all = [...screen.getByRole("dialog").querySelectorAll("button")].find((b) => /anyway|all/i.test(b.textContent ?? ""))!;
      await act(async () => {
        fireEvent.click(all);
      });
      await pause();
    };
    await answer();
    expect(done).toEqual(["first"]);
    expect(screen.getByRole("dialog").textContent).toContain("second.txt");
    await answer();
    expect(done).toEqual(["first", "second"]);
    expect(screen.queryByRole("dialog")).toBeNull();
    view.unmount();
  });
});

/**
 * Every file of a dropped folder went into the folder that was open, and what was in "Rome"
 * and what was in "Paris" lay there in one heap (src/library/KeepFolders.tsx).
 */
describe("the folders of what is uploaded", () => {
  const calls: unknown[][] = [];
  async function upload(places: string[], answer: (into: string, paths: string[]) => unknown) {
    calls.length = 0;
    const { uppy, view } = await uploadPage(`/dashboard/upload?folder=${FOLDER}`);
    setActionTransport(async (module, name, args) => {
      if (name !== "makeFolders") return { ok: null };
      calls.push([module, ...args]);
      return { ok: answer(args[0] as string, args[1] as string[]) };
    });
    /** Where each file went, as the plugin that sends would have read it. */
    const went: Record<string, unknown> = {};
    uppy.addUploader(async (ids) => {
      for (const file of uppy.getFilesByIds(ids).filter((file) => !file.error)) {
        went[String(file.meta.relativePath)] = file.meta.folderId;
        const done = { uploadStarted: 1, uploadComplete: true, percentage: 100, bytesUploaded: 5, bytesTotal: 5 };
        uppy.setFileState(file.id, { progress: done });
      }
    });
    await act(async () => {
      uppy.addFiles(
        places.map((place) => {
          const name = place.split("/").pop()!;
          return { name, type: "text/plain", data: new File([place], name), meta: { relativePath: place } };
        }),
      );
      void uppy.upload();
    });
    await pause(100);
    return { uppy, view, went };
  }
  const press = async (name: string | RegExp) => {
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name }));
    });
    await pause(100);
  };
  const made = (into: string, paths: string[]) => ({ ok: true, ids: paths.map((path) => `${into.slice(0, 2)}:${path}`) });
  const PLACES = ["Rome/10.txt", "Rome/Night/1.txt", "Rome/Night/2.txt", "loose.txt"];

  it("are made for the files that are sent, once somebody has said so", async () => {
    const { view, went } = await upload(PLACES, made);
    const dialog = await screen.findByRole("dialog", { name: "Keep the folders?" });
    expect(dialog.textContent).toContain("3 files in 2 folders");
    expect([...dialog.querySelectorAll("li")].map((row) => row.textContent)).toEqual(["Romeone file", "Night2 files"]);
    await press("Keep the folders");
    // The next question. Nothing is made as long as these may stay out.
    expect(calls).toEqual([]);
    await press(/anyway/i);
    expect(calls).toEqual([["library", FOLDER, ["Rome", "Rome/Night"]]]);
    expect(went).toEqual({
      "Rome/10.txt": "11:Rome",
      "Rome/Night/1.txt": "11:Rome/Night",
      "Rome/Night/2.txt": "11:Rome/Night",
      "loose.txt": FOLDER,
    });
    view.unmount();
  });

  it("are not made when the files are wanted together, or not at all", async () => {
    const together = await upload(PLACES, made);
    await press("All files together");
    await press(/anyway/i);
    expect(together.went).toEqual(Object.fromEntries(PLACES.map((place) => [place, FOLDER])));
    together.view.unmount();
    engines.length = 0;

    const never = await upload(PLACES, made);
    await press("Cancel");
    expect([never.uppy.getFiles(), never.went, screen.queryByRole("dialog")]).toEqual([[], {}, null]);
    expect(calls).toEqual([]);
    never.view.unmount();
    engines.length = 0;

    // In the library already, and left out: a folder with nothing in it is not made either.
    const copies = await upload(PLACES, made);
    await press("Keep the folders");
    await press(/^skip/i);
    expect([copies.uppy.getFiles(), calls]).toEqual([[], []]);
    copies.view.unmount();
  });

  it("are asked for again when they could not be made, and nothing goes elsewhere meanwhile", async () => {
    let works = false;
    const { uppy, view, went } = await upload(["Rome/1.txt", "loose.txt"], (into, paths) =>
      works ? made(into, paths) : { ok: false, error: "not-found" },
    );
    await press("Keep the folders");
    await press(/anyway/i);
    expect(went).toEqual({ "loose.txt": FOLDER });
    expect(uppy.getFiles().map((f) => f.error)).toEqual(["The folders could not be created", undefined]);
    works = true;
    await act(async () => {
      void uppy.retryAll();
    });
    await pause(100);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(went).toEqual({ "Rome/1.txt": "11:Rome", "loose.txt": FOLDER });
    expect(calls).toHaveLength(2);
    view.unmount();
  });

  it("are not asked about for files that came by themselves, and not made by the thousand", async () => {
    const loose = await upload(["1.txt", "2.txt"], made);
    expect(screen.queryByText("Keep the folders?")).toBeNull();
    loose.view.unmount();
    engines.length = 0;

    const many = await upload(Array.from({ length: 501 }, (_, i) => `${i}/1.txt`), made);
    expect(screen.getByRole("dialog").textContent).toContain("more than 500 folders");
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Keep the folders" }).disabled).toBe(true);
    many.view.unmount();
  });
});
