/**
 * End-to-end encrypted uploads outlive their page (src/encrypted-uploads/). The key of such a
 * file exists in this tab only: upstream kept it in the uploader's component, and one click on
 * the other tab of the page, or on any link of the panel, lost it for good.
 */
import { Blob as NodeBlob, File as NodeFile } from "node:buffer";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, renderHook, screen } from "@testing-library/react";
import { createEngine } from "../src/overrides/components/upload/EncryptedUploader";
import {
  addEncryptedUpload,
  encryptedEngine,
  encryptedUploadsBelongTo,
  forgetEncryptedUploads,
  hasEncryptedUploads,
  setEncryptedBusy,
  useEncryptedUploads,
} from "../src/encrypted-uploads/store";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { openPanel, page, pause } from "./panel";

afterEach(() => {
  act(() => forgetEncryptedUploads());
  setActionTransport(httpTransport);
});

const secret = { id: "f1", name: "passport.pdf", link: "https://files.example.com/alicja/x.mlenc#k=SECRET" };

function open() {
  setActionTransport(async () => ({ ok: null }));
  return openPanel("/dashboard/upload", (url) =>
    url.pathname === "/dashboard/upload" ? page("dashboard-upload") : page("dashboard"),
  );
}

describe("the links of encrypted uploads", () => {
  it("are still there after another page and the other tab", async () => {
    const { view, go } = await open();
    expect(view.container.textContent).not.toContain("passport.pdf");
    act(() => addEncryptedUpload(secret));
    await go("/dashboard?all=1");
    await go("/dashboard/upload");
    for (let i = 0; i < 1000 && !view.container.textContent?.includes("passport.pdf"); i++) await pause(20);
    expect(view.container.textContent).toContain("passport.pdf");
    const tabs = screen.getAllByRole("tab");
    const other = tabs.find((tab) => tab.getAttribute("aria-selected") === "false")!;
    await act(async () => {
      fireEvent.click(other);
    });
    expect(view.container.textContent).not.toContain("passport.pdf");
    await act(async () => {
      fireEvent.click(screen.getAllByRole("tab").find((tab) => tab !== other)!);
    });
    await pause();
    expect(view.container.textContent).toContain("passport.pdf");
    view.unmount();
  });

  it("are announced on whatever page the upload ends", async () => {
    const { view, go } = await open();
    act(() => setEncryptedBusy(true));
    await go("/dashboard?all=1");
    act(() => addEncryptedUpload(secret));
    await pause();
    expect(document.body.textContent).not.toContain("only copy of the keys");
    act(() => setEncryptedBusy(false));
    await screen.findByText(/only copy of the keys/);
    view.unmount();
  });

  // Finished while the standard uploader was on the screen, they were not announced: the
  // address of the page was all that was asked about.
  it("are announced on the other tab of their own page, and the notice opens them", async () => {
    const { view } = await open();
    act(() => setEncryptedBusy(true));
    act(() => addEncryptedUpload(secret));
    act(() => setEncryptedBusy(false));
    await screen.findByText(/only copy of the keys/);
    expect(view.container.textContent).not.toContain("passport.pdf");
    const notice = document.querySelector("[data-sonner-toast] [data-action]")!;
    await act(async () => {
      fireEvent.click(notice);
    });
    for (let i = 0; i < 1000 && !view.container.textContent?.includes("passport.pdf"); i++) await pause(20);
    expect(view.container.textContent).toContain("passport.pdf");
    view.unmount();
  });

  it("are not for whoever signs in next", () => {
    const dispose = vi.fn();
    encryptedUploadsBelongTo("alice@example.test");
    encryptedEngine(() => ({ value: {}, dispose }));
    addEncryptedUpload(secret);
    setEncryptedBusy(true);
    encryptedUploadsBelongTo("alice@example.test");
    expect(hasEncryptedUploads()).toBe(true);
    encryptedUploadsBelongTo("bob@example.test");
    expect(hasEncryptedUploads()).toBe(false);
    expect(dispose).toHaveBeenCalledOnce();
  });

  it("hold the tab open only while something is being sent", () => {
    const leaving = () => {
      const event = new Event("beforeunload", { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };
    expect(leaving()).toBe(false);
    setEncryptedBusy(true);
    expect(leaving()).toBe(true);
    setEncryptedBusy(false);
    expect(leaving()).toBe(false);
  });
});

/** A tus server in memory, behind the seam tus-js-client has for one. */
function tusServer({ address = true } = {}) {
  const created: string[] = [];
  const held: number[] = [];
  const sizes: number[] = [];
  const createRequest = (method: string, url: string) => {
    const headers: Record<string, string> = {};
    let progress: (sent: number) => void = () => {};
    const send = async (body?: Blob | Uint8Array) => {
      const reply: Record<string, string> = {};
      let status = 200;
      const at = Number(url.split("/").pop());
      if (method === "POST") {
        status = 201;
        reply.location = `/api/files/${created.length}`;
        created.push(headers["Upload-Metadata"]);
        sizes.push(Number(headers["Upload-Length"]));
        held.push(0);
      } else {
        if (method === "PATCH") {
          const bytes = body instanceof Uint8Array ? body.byteLength : (body?.size ?? 0);
          progress(bytes);
          held[at] += bytes;
          status = held[at] === sizes[at] ? 200 : 204;
        }
        reply["upload-offset"] = String(held[at]);
        reply["upload-length"] = String(sizes[at]);
        if (held[at] === sizes[at] && address) reply["x-media-url"] = `https://files.example.com/a/${at}.mlenc`;
      }
      const getHeader = (name: string) => reply[name.toLowerCase()];
      return {
        getStatus: () => status,
        getHeader,
        getBody: () => "",
        getUnderlyingObject: () => ({ getResponseHeader: (name: string) => getHeader(name) ?? null }),
      };
    };
    return {
      getMethod: () => method,
      getURL: () => url,
      setHeader: (name: string, value: string) => void (headers[name] = value),
      getHeader: (name: string) => headers[name],
      setProgressHandler: (handler: (sent: number) => void) => void (progress = handler),
      send,
      abort: async () => {},
      getUnderlyingObject: () => null,
    };
  };
  return { created, httpStack: { createRequest, getName: () => "memory" } };
}

describe("the engine of encrypted uploads", () => {
  // jsdom's files cannot be read piece by piece.
  beforeEach(() => {
    vi.stubGlobal("Blob", NodeBlob);
    vi.stubGlobal("File", NodeFile);
  });
  afterEach(() => vi.unstubAllGlobals());

  function engine(server: ReturnType<typeof tusServer>, remembered: string[] = []) {
    const uppy = encryptedEngine(createEngine);
    const urlStorage = {
      findAllUploads: async () => [],
      // What the standard uploader left of a file of this name, size and date.
      findUploadsByFingerprint: async (print: string) =>
        print.startsWith("tus-uppy-")
          ? [{ uploadUrl: "/api/files/0", urlStorageKey: print, size: 1, metadata: {}, creationTime: "" }]
          : [],
      removeUpload: async () => {},
      addUpload: async (print: string) => {
        remembered.push(print);
        return print;
      },
    };
    uppy.getPlugin("Tus")!.setOptions({ httpStack: server.httpStack, urlStorage } as never);
    return uppy;
  }
  const passport = () => new NodeFile(["the pages of a passport"], "passport.pdf", { lastModified: 5 }) as never;
  const add = (uppy: ReturnType<typeof engine>) =>
    uppy.addFile({ name: "passport.pdf", type: "application/pdf", data: passport() });
  const uploads = () => renderHook(() => useEncryptedUploads()).result.current;

  // It was skipped as a retry (its id is made of the name, size and date) and refused for
  // want of a key; and after a closed tab it went on where another key, or the standard
  // uploader's plain file, had stopped.
  it("gives a file that is picked again a key and an upload of its own", async () => {
    const server = tusServer();
    const remembered: string[] = [];
    const uppy = engine(server, remembered);
    const first = add(uppy);
    await uppy.upload();
    uppy.removeFile(first);
    expect(add(uppy)).toBe(first);
    const again = await uppy.upload();
    expect(again?.failed).toEqual([]);
    const links = uploads().links.map((upload) => upload.link);
    expect(links).toHaveLength(2);
    expect(new Set(links.map((link) => link.split("#k=")[1])).size).toBe(2);
    expect(new Set(uploads().links.map((upload) => upload.id)).size).toBe(2);
    expect(server.created).toHaveLength(2);
    expect(remembered).toEqual([]);
    // Neither time was the server told the name.
    for (const metadata of server.created) expect(metadata).not.toContain(btoa("passport.pdf"));
  });

  // Of a file in a dropped folder Uppy also knows the path. The server was told that as well,
  // and with it the name, which this page says is encrypted with the contents.
  it("does not tell the server where in a folder a file was", async () => {
    const server = tusServer();
    const uppy = engine(server);
    uppy.setMeta({ account: "u1" });
    const meta = { relativePath: "Papers/passport.pdf" };
    uppy.addFile({ name: "passport.pdf", type: "application/pdf", data: passport(), meta });
    await uppy.upload();
    const told = server.created[0].split(",").map((pair) => pair.trim().split(" "));
    const keys = ["account", "filename", "filetype", "folderId", "name", "type"];
    expect(told.map(([key]) => key).sort()).toEqual(keys);
    expect(told.map(([, value]) => atob(value ?? "")).join()).not.toMatch(/passport|Papers|pdf/);
    expect(uploads().links).toMatchObject([{ name: "passport.pdf" }]);
  });

  // The upload was dropped without a word, and the only copy of its key with it.
  it("keeps the key of a file whose address did not arrive", async () => {
    const uppy = engine(tusServer({ address: false }));
    add(uppy);
    await uppy.upload();
    const [upload] = uploads().links;
    expect(upload.name).toBe("passport.pdf");
    expect(upload.link).toMatch(/^#k=[\w-]{43}$/);
  });

  // They went to the account's default folder, whatever folder the page was opened for.
  it("sends the files to the folder of the page", async () => {
    const { view, go } = await open();
    // Not before: the panel forgets what an account before this one left.
    const server = tusServer();
    const uppy = engine(server);
    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: /^End-to-end encrypted/ }));
    });
    await pause();
    const folder = "11111111-1111-4111-8111-111111111111";
    const waiting = add(uppy);
    for (const [address, sent, says] of [
      [`/dashboard/upload?folder=${folder}`, folder, "Screenshots"],
      ["/dashboard/upload?folder=none", "root", ""],
      ["/dashboard/upload", "", ""],
    ]) {
      await go(address);
      expect(uppy.getFile(waiting).meta.folderId).toBe(sent);
      expect(view.container.textContent).toContain(says);
    }
    await go(`/dashboard/upload?folder=${folder}`);
    await act(async () => void (await uppy.upload()));
    expect(server.created).toHaveLength(1);
    expect(server.created[0]).toContain(`folderId ${btoa(folder)}`);
    view.unmount();
  });

  // Uppy ends such an upload without "complete": the tab asked whether to leave for as
  // long as it lived, and the notice about finished uploads never came.
  it("is not busy when an upload could not be encrypted", async () => {
    const uppy = engine(tusServer());
    add(uppy);
    vi.spyOn(crypto.subtle, "importKey").mockRejectedValueOnce(new Error("no key"));
    await expect(uppy.upload()).rejects.toThrow("no key");
    expect(uploads().busy).toBe(false);
    await uppy.upload();
    expect(uploads()).toMatchObject({ busy: false, links: [{ name: "passport.pdf" }] });
  });
});
