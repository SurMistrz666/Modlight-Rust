/**
 * Not upstream: ShareX as a client (src/sharex/, docs/SHAREX.md, docs/SKELETON.md
 * section 9 item 48). The files the panel writes, read back by a port of the
 * parts of ShareX that read them (CustomUploaderItem, ShareXSyntaxParser,
 * ShareXCustomUploaderSyntaxParser, EscapeHelper), and the Integrations page
 * that writes them. The server is replaced by an action transport.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { routes } from "../src/routes/tree";
import { setLoaderRoutes, setPageSource } from "../src/routes/loader";
import { installRouter } from "../src/runtime/navigation";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { expandFixture, fixtureMessages, FIXTURES } from "../src/fixtures/source";
import type { PagePayload } from "../src/runtime/payload";
import { TOKEN_SCOPES, capabilitiesOf, isNarrowing, narrowerScopes, scopeGrants } from "@/lib/api-scopes";
import { folderChoices } from "../src/sharex/folders";
import {
  COPIED_LINKS,
  DEFAULT_FOLDER,
  ROOT_FOLDER,
  UPLOAD_KINDS,
  safePart,
  shortLinkSxcu,
  sxcuEscape,
  generatedFileName,
  sxcuFileName,
  sxcuText,
  uploadSxcu,
  type SxcuFile,
} from "../src/sharex/sxcu";
import { settled } from "./settled";

const TOKEN = "Zx-9_abcDEF0123456789abcdefGHIJK";
const FOLDER = "8f1b3a52-1c3e-4b8a-9a55-0d3c2a7b6e11";
const APP = "https://files.example.com";

// ── The part of ShareX that reads a .sxcu ──────────────────────────────────

/** `ShareXSyntaxParser.Parse`, with the one function these files use. */
function syntaxParse(text: string, json: string): string {
  const call = (name: string, parameters: string[] | null): string => {
    if (name.toLowerCase() !== "json") throw new Error(`Invalid function name: ${name}`);
    if (!parameters || parameters.length < 1) throw new Error("json: minimum parameter count 1");
    const [input, path] = parameters.length > 1 ? parameters : [json, parameters[0]];
    if (!input || !path) return "";
    let node: unknown = JSON.parse(input);
    for (const key of path.replace(/^\$\./, "").split(".")) {
      node = node !== null && typeof node === "object" ? (node as Record<string, unknown>)[key] : undefined;
    }
    return node === undefined || node === null ? "" : String(node);
  };
  const parse = (isFunction: boolean, start: number): [string, number] => {
    let out = "";
    let escape = false;
    let i = start;
    for (; i < text.length; i++) {
      const c = text[i];
      if (!escape) {
        if (c === "{") {
          const [inner, end] = parse(true, i + 1);
          out += inner;
          i = end;
          continue;
        } else if (c === "}" || c === "|") {
          break;
        } else if (c === "\\") {
          escape = true;
          continue;
        } else if (isFunction && c === ":") {
          const parameters: string[] = [];
          do {
            const [inner, end] = parse(false, i + 1);
            parameters.push(inner);
            i = end;
          } while (i < text.length && text[i] === "|");
          return [call(out, parameters), i];
        }
      }
      escape = false;
      out += c;
    }
    return [isFunction ? call(out, null) : out, i];
  };
  return text === "" ? "" : parse(false, 0)[0];
}

/** `EscapeHelper` around a name parser that replaces a few of its `%` codes. */
function nameParse(text: string): string {
  const slash = "\u0001", percent = "\u0002";
  return text
    .replaceAll("\\\\", slash)
    .replaceAll("\\%", percent)
    .replace(/%guid/g, "GUID").replace(/%un/g, "USER").replace(/%y/g, "2026").replace(/%d/g, "30").replace(/%n/g, "\r\n")
    .replaceAll(percent, "\\%")
    .replaceAll(slash, "\\\\");
}

/** What ShareX makes of a header or argument value (`UseNameParser`). */
const value = (text: string) => syntaxParse(nameParse(text), "");

/** The members of `CustomUploaderItem` (Newtonsoft ignores anything else). */
const MEMBERS = [
  "Version", "Name", "DestinationType", "RequestMethod", "RequestURL", "Parameters", "Headers", "Body",
  "Arguments", "FileFormName", "Data", "URL", "ThumbnailURL", "DeletionURL", "ErrorMessage",
];
/** `CustomUploaderDestinationType`, `CustomUploaderBody`, `HttpMethod`. */
const DESTINATION_TYPES = ["ImageUploader", "TextUploader", "FileUploader", "URLShortener", "URLSharingService"];
const BODIES = ["None", "MultipartFormData", "FormURLEncoded", "JSON", "XML", "Binary"];

/** Import a .sxcu as ShareX does, checking what it would choke on or drop silently. */
function importSxcu(text: string) {
  const item = JSON.parse(text) as SxcuFile & { Parameters?: Record<string, string> };
  expect(Object.keys(item).filter((k) => !MEMBERS.includes(k))).toEqual([]);
  // `CheckBackwardCompatibility`: 12.3.1 and older are refused, 13.7.1 and older
  // are read as the `$json:url$` syntax.
  const [major] = item.Version.split(".").map(Number);
  expect(major).toBeGreaterThanOrEqual(14);
  for (const flag of item.DestinationType.split(", ")) expect(DESTINATION_TYPES).toContain(flag);
  expect(BODIES).toContain(item.Body);
  expect(["GET", "POST", "PUT", "PATCH", "DELETE"]).toContain(item.RequestMethod);
  for (const map of [item.Headers, item.Arguments ?? {}]) {
    for (const v of Object.values(map)) expect(typeof v).toBe("string");
  }
  return item;
}

/** The answer of `POST /upload` (src/upload/sharex.rs). */
const UPLOADED = JSON.stringify({
  version: "0.1.0",
  message: "OK",
  url: "https://files.example.com/alicja/k3x.png",
  raw_url: "https://files.example.com/alicja/k3x/raw.png",
  copy_url: "https://files.example.com/alicja/k3x/raw.png",
  deletionUrl: "https://files.example.com/alicja/k3x/delete/dtok",
  folder: null,
});

describe("the upload file", () => {
  it("is what the one-click button has always written, plus ErrorMessage", () => {
    const item = importSxcu(sxcuText(uploadSxcu({ appUrl: APP, name: "Modlight", token: TOKEN })));
    expect(item).toEqual({
      Version: "16.1.0",
      Name: "Modlight",
      DestinationType: "ImageUploader, TextUploader, FileUploader",
      RequestMethod: "POST",
      RequestURL: "https://files.example.com/upload",
      Headers: { "x-api-key": TOKEN },
      Body: "MultipartFormData",
      FileFormName: "upload",
      URL: "{json:url}",
      ThumbnailURL: "{json:raw_url}",
      DeletionURL: "{json:deletionUrl}",
      ErrorMessage: "{json:message}",
    });
  });

  it("reads the server's answers through ShareX's parser", () => {
    for (const [link, want] of [
      ["page", "https://files.example.com/alicja/k3x.png"],
      ["raw", "https://files.example.com/alicja/k3x/raw.png"],
      ["account", "https://files.example.com/alicja/k3x/raw.png"],
    ] as const) {
      const item = importSxcu(sxcuText(uploadSxcu({ appUrl: APP, name: "M", token: TOKEN, link })));
      expect(syntaxParse(item.URL, UPLOADED)).toBe(want);
      expect(syntaxParse(item.ThumbnailURL!, UPLOADED)).toBe("https://files.example.com/alicja/k3x/raw.png");
      expect(syntaxParse(item.DeletionURL!, UPLOADED)).toBe("https://files.example.com/alicja/k3x/delete/dtok");
    }
    expect(COPIED_LINKS).toEqual(["account", "page", "raw"]);
    const { ErrorMessage } = uploadSxcu({ appUrl: APP, name: "M", token: TOKEN });
    expect(syntaxParse(ErrorMessage, '{"version":"0.1.0","message":"User disk quota exceeded."}')).toBe(
      "User disk quota exceeded.",
    );
    // An error without a message shows nothing rather than failing.
    expect(syntaxParse(ErrorMessage, "{}")).toBe("");
  });

  it("names the destinations in ShareX's order whatever order they were picked in", () => {
    const types = (kinds: readonly ("images" | "text" | "files")[]) =>
      importSxcu(sxcuText(uploadSxcu({ appUrl: APP, name: "M", token: TOKEN, kinds }))).DestinationType;
    expect(types(["images"])).toBe("ImageUploader");
    expect(types(["files", "images"])).toBe("ImageUploader, FileUploader");
    expect(types(["text", "text"])).toBe("TextUploader");
    expect(types([...UPLOAD_KINDS].reverse())).toBe("ImageUploader, TextUploader, FileUploader");
    expect(() => types([])).toThrow();
  });

  it("sends the folder as an argument, and only a folder", () => {
    const args = (folder?: string) =>
      importSxcu(sxcuText(uploadSxcu({ appUrl: APP, name: "M", token: TOKEN, folder }))).Arguments;
    expect(args()).toBeUndefined();
    expect(args(DEFAULT_FOLDER)).toBeUndefined();
    expect(args(ROOT_FOLDER)).toEqual({ folderId: "root" });
    expect(args(FOLDER)).toEqual({ folderId: FOLDER });
    expect(value(args(FOLDER)!.folderId)).toBe(FOLDER);
    for (const bad of ["", "Screens", "../x", `${FOLDER}"`, `{json:url}`, `${FOLDER}\n`, "%guid"]) {
      expect(() => args(bad), bad).toThrow();
    }
  });

  it("carries an address and a name whatever they contain", () => {
    const item = importSxcu(
      sxcuText(uploadSxcu({ appUrl: "http://127.0.0.1:8430/", name: 'My "host" \\ {x} | %y\n', token: TOKEN })),
    );
    expect(syntaxParse(item.RequestURL, "")).toBe("http://127.0.0.1:8430/upload");
    // ShareX shows the name as it is.
    expect(item.Name).toBe('My "host" \\ {x} | %y\n');
  });
});

describe("a value put into a file literally", () => {
  it("comes back unchanged from ShareX's parsers", () => {
    for (const text of [
      TOKEN,
      "a{b}c|d\\e%f",
      "{json:url}",
      "{}",
      "}|{",
      "\\",
      "\\\\{",
      "%y-%guid-%un%n",
      "\\%y",
      'quote " and \' and <b>',
      "zażółć 🦀",
      "",
    ]) {
      expect(value(sxcuEscape(text)), text).toBe(text);
      const item = importSxcu(sxcuText(uploadSxcu({ appUrl: APP, name: "M", token: text })));
      expect(value(item.Headers["x-api-key"]), text).toBe(text);
    }
    // Without the escaping it would be read as a call, or as a date.
    expect(() => value("a{b}c")).toThrow();
    expect(value("%y")).toBe("2026");
  });

  it("is untouched when it needs nothing: tokens, uuids and origins", () => {
    for (const text of [TOKEN, FOLDER, APP, "http://[::1]:8430"]) expect(sxcuEscape(text)).toBe(text);
  });
});

describe("the short links file", () => {
  const item = importSxcu(sxcuText(shortLinkSxcu({ appUrl: APP, name: "Modlight - ShareX links", token: TOKEN })));

  it("is a JSON shortener for POST /api/shortlinks", () => {
    expect(item).toEqual({
      Version: "16.1.0",
      Name: "Modlight - ShareX links",
      DestinationType: "URLShortener",
      RequestMethod: "POST",
      RequestURL: "https://files.example.com/api/shortlinks",
      Headers: { "x-api-key": TOKEN },
      Body: "JSON",
      Data: '{"target":"{input}"}',
      URL: "{json:url}",
      ErrorMessage: "{json:message}",
    });
  });

  it("makes a JSON body of any address (GetData: name parser, then {input} JSON-escaped)", () => {
    for (const url of [
      "https://example.com/a?b=c&d=%20#e",
      'https://example.com/"quoted"\\{x}|\u0007',
      "https://example.com/zażółć",
    ]) {
      const body = nameParse(item.Data!).replace(/\{input\}/gi, () => JSON.stringify(url).slice(1, -1));
      expect(JSON.parse(body)).toEqual({ target: url });
    }
  });

  it("reads the answer and the refusals", () => {
    expect(syntaxParse(item.URL, '{"ok":true,"code":"alicja/x1","url":"https://files.example.com/s/alicja/x1"}')).toBe(
      "https://files.example.com/s/alicja/x1",
    );
    expect(
      syntaxParse(item.ErrorMessage, '{"ok":false,"reason":"invalid-url","message":"Enter a valid http(s) URL"}'),
    ).toBe("Enter a valid http(s) URL");
  });
});

describe("file names", () => {
  it("are plain ASCII", () => {
    expect(sxcuFileName("Alicja", "Modlight")).toBe("Alicja-Modlight.sxcu");
    expect(sxcuFileName("Łukasz Żółć", "My/Host: \"x\"")).toBe("Lukasz-Zolc-My-Host-x.sxcu");
    expect(sxcuFileName("", "")).toBe("user-Modlight.sxcu");
    expect(safePart("---", "x")).toBe("x");
    expect(safePart("zażółć GĘŚLĄ jaźń", "x")).toBe("zazolc-GESLA-jazn");
  });

  it("of the generator say what they are, once, whatever the token is called", () => {
    const name = (token: string, kind: "uploads" | "links") => generatedFileName("Alicja", "Modlight", token, kind);
    expect(name("ShareX", "uploads")).toBe("Alicja-Modlight-ShareX-uploads.sxcu");
    expect(name("ShareX links", "links")).toBe("Alicja-Modlight-ShareX-links.sxcu");
    expect(name("スクショ", "uploads")).toBe("Alicja-Modlight-uploads.sxcu");
    expect(name("żółć", "links")).toBe("Alicja-Modlight-zolc-links.sxcu");
    expect(name("links", "links")).toBe("Alicja-Modlight-links.sxcu");
    expect(name("mylinks", "links")).toBe("Alicja-Modlight-mylinks-links.sxcu");
    expect(generatedFileName("..\\..", "../..", "../../etc", "uploads")).toBe("user-Modlight-etc-uploads.sxcu");
  });
});

describe("the folder list", () => {
  it("is in tree order, orphans and cycles included", () => {
    const row = (id: string, name: string, parentId: string | null = null) => ({ id, name, parentId });
    expect(
      folderChoices([
        row("b", "B"),
        row("a2", "a-two", "a"),
        row("a", "A"),
        row("a1", "a-one", "a"),
        row("deep", "deep", "a1"),
        row("orphan", "orphan", "gone"),
        row("x", "X", "y"),
        row("y", "Y", "x"),
      ]).map((f) => `${"-".repeat(f.depth)}${f.name}`),
    ).toEqual(["A", "-a-one", "--deep", "-a-two", "B", "orphan", "X", "Y"]);
    expect(folderChoices([])).toEqual([]);
    // The tenth day stood before the second.
    const days = ["Day 10", "Day 2", "day 1"].map((name) => ({ id: name, parentId: null, name }));
    expect(folderChoices(days).map((f) => f.name)).toEqual(["day 1", "Day 2", "Day 10"]);
  });
});

describe("the links scope", () => {
  it("creates short links and nothing else, and mirrors the server's lattice", () => {
    expect(TOKEN_SCOPES).toEqual(["upload", "links", "read", "write", "full"]);
    expect(capabilitiesOf("links")).toEqual(["shorten"]);
    for (const scope of TOKEN_SCOPES) {
      expect(scopeGrants(scope, "shorten"), scope).toBe(["links", "write", "full"].includes(scope));
      expect(scopeGrants(scope, "identify"), scope).toBe(scope !== "links");
    }
    expect(isNarrowing("write", "links")).toBe(true);
    expect(narrowerScopes("links")).toEqual([]);
    expect(narrowerScopes("upload")).toEqual([]);
    // The first choice offered when narrowing stays what it was.
    expect(narrowerScopes("full")[0]).toBe("upload");
  });
});

// ── The Integrations page ──────────────────────────────────────────────────

type Call = { module: string; name: string; args: unknown[] };
type Saved = { fileName: string; item: ReturnType<typeof importSxcu> };

const saved: Saved[] = [];
let blobs: Promise<string>[] = [];

beforeEach(() => {
  saved.length = 0;
  blobs = [];
  Object.assign(URL, {
    createObjectURL: (blob: Blob) => {
      blobs.push(
        new Promise((resolve) => {
          const reader = new FileReader();
          reader.onload = () => resolve(String(reader.result));
          reader.readAsText(blob);
        }),
      );
      return `blob:test/${blobs.length - 1}`;
    },
    revokeObjectURL: () => {},
  });
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    const index = Number(this.href.split("/").pop());
    const fileName = this.download;
    void blobs[index].then((text) => saved.push({ fileName, item: importSxcu(text) }));
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  setActionTransport(httpTransport);
});

/** The server's actions: tokens are minted as asked unless `settle` says otherwise. */
function serve(options: { settle?: (scope: string) => string; folders?: unknown; mintError?: boolean } = {}): Call[] {
  const calls: Call[] = [];
  setActionTransport(async (module, name, args) => {
    calls.push({ module, name, args });
    if (module === "tokens" && name === "createUploadToken") {
      if (options.mintError) return { error: { message: "boom" } };
      const scope = String(args[1]);
      return { ok: { token: `${TOKEN}-${scope}`, scope: options.settle ? options.settle(scope) : scope } };
    }
    if (module === "folders" && name === "listFolders") {
      if (options.folders instanceof Error) return { error: { message: options.folders.message } };
      return { ok: options.folders ?? [] };
    }
    return { ok: null };
  });
  return calls;
}

type Props = { user: { userCode: string | null } };

async function mount(locale: "en" | "pl" = "en", edit?: (props: Props) => void) {
  const payload = expandFixture(FIXTURES["dashboard-tokens"]);
  edit?.((payload as unknown as { props: Props }).props);
  const root = (payload as unknown as { layouts: { root: Record<string, unknown> } }).layouts.root;
  root.locale = locale;
  root.messages = fixtureMessages(locale);
  setLoaderRoutes(routes);
  setPageSource(async () => structuredClone(payload) as PagePayload);
  const router = createMemoryRouter(routes, { initialEntries: [FIXTURES["dashboard-tokens"].url] });
  installRouter(router, routes);
  const view = render(<RouterProvider router={router} />);
  await settled(router);
  await act(() => new Promise((r) => setTimeout(r, 30)));
  return view;
}

async function settle() {
  await act(() => new Promise((r) => setTimeout(r, 60)));
}

async function click(el: Element) {
  await act(async () => {
    fireEvent.click(el);
  });
  await settle();
}

const generator = () => document.querySelector("[data-sharex-generator]") as HTMLElement;

async function openGenerator() {
  await click(document.querySelector("[data-sharex-more]")!);
  expect(generator()).not.toBeNull();
}

/** Pick an option of a Radix select by its text. */
async function pick(trigger: Element, text: string) {
  await act(async () => {
    fireEvent.keyDown(trigger, { key: "Enter" });
  });
  await settle();
  const option = screen.getAllByRole("option").find((o) => o.textContent === text)!;
  await act(async () => {
    fireEvent.keyDown(option, { key: "Enter" });
  });
  await settle();
}

const FOLDERS = [
  { id: FOLDER, parentId: null, name: "Screens", slug: "screens", isPublic: false, count: 0 },
  { id: "1a2b3c4d-1c3e-4b8a-9a55-0d3c2a7b6e11", parentId: FOLDER, name: "2026", slug: "2026", isPublic: false, count: 0 },
];

describe("the one-click button", () => {
  it("names the file it saves and writes an upload token into it", async () => {
    const calls = serve();
    const view = await mount();
    expect(view.container.textContent).toContain(
      "Downloads Alicja-Modlight.sxcu - double-click it and answer Yes when ShareX asks whether to use it.",
    );
    await click(screen.getByRole("button", { name: /Download ShareX config/ }));
    expect(calls.filter((c) => c.name === "createUploadToken").map((c) => c.args)).toEqual([["ShareX", "upload"]]);
    expect(saved).toHaveLength(1);
    expect(saved[0].fileName).toBe("Alicja-Modlight.sxcu");
    expect(saved[0].item.Headers).toEqual({ "x-api-key": `${TOKEN}-upload` });
    expect(saved[0].item.URL).toBe("{json:url}");
    expect(saved[0].item.ErrorMessage).toBe("{json:message}");
  });

  it("speaks Polish", async () => {
    serve();
    const view = await mount("pl");
    expect(view.container.textContent).toContain("Pobiera Alicja-Modlight.sxcu - kliknij plik dwukrotnie");
    expect(view.container.textContent).toContain("Więcej opcji i krótkie linki");
  });
});

describe("the generator", () => {
  it("writes the chosen destinations, folder and link, under the chosen name", async () => {
    const calls = serve({ folders: FOLDERS });
    await mount();
    await openGenerator();
    const dialog = within(generator());
    await click(dialog.getByRole("checkbox", { name: /^Text/ }));
    await click(document.querySelector("[data-sharex-link=raw]")!);
    await pick(dialog.getByRole("combobox"), "2026");
    fireEvent.change(document.querySelector("#sharex-name")!, { target: { value: "  Work PC  " } });
    await click(document.querySelector("[data-sharex-download=uploads]")!);
    expect(calls.filter((c) => c.name === "createUploadToken").map((c) => c.args)).toEqual([["Work PC", "upload"]]);
    expect(saved).toHaveLength(1);
    expect(saved[0].fileName).toBe("Alicja-Modlight-Work-PC-uploads.sxcu");
    expect(saved[0].item).toEqual({
      Version: "16.1.0",
      Name: "Modlight - Work PC",
      DestinationType: "ImageUploader, FileUploader",
      RequestMethod: "POST",
      RequestURL: "https://files.example.com/upload",
      Headers: { "x-api-key": `${TOKEN}-upload` },
      Body: "MultipartFormData",
      Arguments: { folderId: FOLDERS[1].id },
      FileFormName: "upload",
      URL: "{json:raw_url}",
      ThumbnailURL: "{json:raw_url}",
      DeletionURL: "{json:deletionUrl}",
      ErrorMessage: "{json:message}",
    });
  });

  it("leaves folder and link to the account unless asked", async () => {
    serve({ folders: FOLDERS });
    await mount();
    await openGenerator();
    await click(document.querySelector("[data-sharex-download=uploads]")!);
    expect(saved[0].item.Arguments).toBeUndefined();
    expect(saved[0].item.URL).toBe("{json:copy_url}");
    expect(saved[0].item.DestinationType).toBe("ImageUploader, TextUploader, FileUploader");
    expect(saved[0].fileName).toBe("Alicja-Modlight-ShareX-uploads.sxcu");
    await pick(within(generator()).getByRole("combobox"), "No folder");
    await click(document.querySelector("[data-sharex-download=uploads]")!);
    expect(saved[1].item.Arguments).toEqual({ folderId: "root" });
  });

  it("writes the short links file with a links token of its own", async () => {
    const calls = serve();
    await mount();
    await openGenerator();
    await click(document.querySelector("[data-sharex-download=links]")!);
    expect(calls.filter((c) => c.name === "createUploadToken").map((c) => c.args)).toEqual([["ShareX links", "links"]]);
    expect(saved).toHaveLength(1);
    expect(saved[0].fileName).toBe("Alicja-Modlight-ShareX-links.sxcu");
    expect(saved[0].item.DestinationType).toBe("URLShortener");
    expect(saved[0].item.RequestURL).toBe("https://files.example.com/api/shortlinks");
    expect(saved[0].item.Headers).toEqual({ "x-api-key": `${TOKEN}-links` });
  });

  it("warns an account without a tag that short links need one", async () => {
    serve();
    const view = await mount();
    await openGenerator();
    expect(document.querySelector("[data-sharex-no-tag]")).toBeNull();
    view.unmount();
    await mount("en", (props) => {
      props.user.userCode = null;
    });
    await openGenerator();
    expect(document.querySelector("[data-sharex-no-tag]")!.textContent).toContain("no tag yet");
  });

  it("wants at least one destination", async () => {
    serve();
    await mount();
    await openGenerator();
    for (const name of [/^Images/, /^Text/, /^Files/]) {
      await click(within(generator()).getByRole("checkbox", { name }));
    }
    expect(generator().textContent).toContain("Choose at least one.");
    expect((document.querySelector("[data-sharex-download=uploads]") as HTMLButtonElement).disabled).toBe(true);
    expect((document.querySelector("[data-sharex-download=links]") as HTMLButtonElement).disabled).toBe(false);
  });

  it("never writes a token wider than it asked for", async () => {
    for (const wide of ["write", "full", "read"]) {
      serve({ settle: () => wide });
      const view = await mount();
      await openGenerator();
      for (const which of ["uploads", "links"]) {
        await click(document.querySelector(`[data-sharex-download=${which}]`)!);
      }
      expect(saved, wide).toEqual([]);
      expect(document.body.textContent).toContain("Couldn't create the ShareX config. Try again.");
      view.unmount();
    }
    // The one-click button too.
    serve({ settle: () => "full" });
    await mount();
    await click(screen.getByRole("button", { name: /Download ShareX config/ }));
    expect(saved).toEqual([]);
  });

  it("says so when the token or the folders cannot be had, and still offers the rest", async () => {
    serve({ folders: new Error("down"), mintError: true });
    await mount();
    await openGenerator();
    expect(document.body.textContent).toContain("Couldn't load your folders.");
    await click(document.querySelector("[data-sharex-download=uploads]")!);
    expect(saved).toEqual([]);
    expect(document.body.textContent).toContain("Couldn't create the ShareX config. Try again.");
    expect((document.querySelector("[data-sharex-download=uploads]") as HTMLButtonElement).disabled).toBe(false);
  });

  it("speaks Polish", async () => {
    serve();
    await mount("pl");
    await openGenerator();
    const text = generator().textContent ?? "";
    expect(text).toContain("Konfiguracja ShareX");
    expect(text).toContain("Co ShareX ma tu wysyłać");
    expect(text).toContain("Pobierz konfigurację krótkich linków");
  });
});

describe("the token dialog", () => {
  /** Create a token of `label` and return the dialog. */
  async function create(label: string): Promise<HTMLElement> {
    await click(screen.getByRole("button", { name: "Create token" }));
    const dialog = screen.getByRole("dialog");
    const rows = within(dialog).getAllByRole("radio");
    expect(rows.map((r) => r.querySelector("span")!.querySelector("span")!.textContent)).toEqual([
      "Upload only",
      "Short links only",
      "Read only",
      "Read and write",
      "Full access",
    ]);
    await click(rows.find((r) => r.textContent!.startsWith(label))!);
    await click(within(dialog).getByRole("button", { name: "Generate token" }));
    return screen.getByRole("dialog");
  }

  it("offers an upload file for an upload token", async () => {
    serve();
    await mount();
    const dialog = await create("Upload only");
    expect(dialog.querySelector("code")!.textContent).toBe(`${TOKEN}-upload`);
    expect(dialog.textContent).toContain("Copy bash uploader");
    await click(dialog.querySelector("button[data-sxcu=upload]")!);
    expect(saved[0].item.Headers).toEqual({ "x-api-key": `${TOKEN}-upload` });
    expect(saved[0].item.ErrorMessage).toBe("{json:message}");
    expect(saved[0].fileName).toBe("Alicja-alicja.sxcu");
  });

  it("offers a short links file for a links token, and no uploader", async () => {
    serve();
    await mount();
    const dialog = await create("Short links only");
    expect(dialog.textContent).not.toContain("Copy bash uploader");
    expect(dialog.textContent).not.toContain("./upload.sh");
    await click(dialog.querySelector("button[data-sxcu=links]")!);
    expect(saved[0].item.DestinationType).toBe("URLShortener");
    expect(saved[0].item.Headers).toEqual({ "x-api-key": `${TOKEN}-links` });
  });

  for (const [label, scope, bash] of [
    ["Read only", "read", false],
    ["Read and write", "write", true],
    ["Full access", "full", true],
  ] as const) {
    it(`writes no ShareX file for a ${scope} token`, async () => {
      serve();
      await mount();
      const dialog = await create(label);
      expect(dialog.querySelector("code")!.textContent).toBe(`${TOKEN}-${scope}`);
      expect(dialog.querySelector("button[data-sxcu]")).toBeNull();
      expect(dialog.textContent).not.toContain("Set up ShareX");
      expect(dialog.textContent).toContain("Put the token where it is needed");
      expect(dialog.querySelector("[data-sxcu=none]")!.textContent).toContain("A ShareX config holds its token");
      expect(dialog.textContent!.includes("Copy bash uploader")).toBe(bash);
      expect(saved).toEqual([]);
    });
  }
});
