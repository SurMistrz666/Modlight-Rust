/**
 * ShareX custom uploader files (.sxcu), as this server wants them used
 * (server/docs/SHAREX.md). Not upstream; pure functions, no browser.
 *
 * A .sxcu is the JSON of ShareX's `CustomUploaderItem`. Its string values are
 * not plain text: ShareX runs RequestURL, the header and argument values and
 * the response fields through its syntax parser (`{function:parameter}`, with
 * `|` between parameters and `\` as the escape), and the header and argument
 * values first through its name parser (`%y`, `%guid`...). Anything put into
 * them literally goes through `sxcuEscape`.
 */

/** Written as the file's `Version`. ShareX 14.0.0 introduced this syntax and reads it. */
export const SXCU_VERSION = "16.1.0";

/** What ShareX can send, in the order of its own enum (CustomUploaderDestinationType). */
export const UPLOAD_KINDS = ["images", "text", "files"] as const;
export type UploadKind = (typeof UPLOAD_KINDS)[number];

const DESTINATIONS: Record<UploadKind, string> = {
  images: "ImageUploader",
  text: "TextUploader",
  files: "FileUploader",
};

/**
 * Which address of the answer ShareX copies: the viewer page, the file itself,
 * or the one the account chose in its profile (`copy_url`, decided by the
 * server for every upload).
 */
export const COPIED_LINKS = ["account", "page", "raw"] as const;
export type CopiedLink = (typeof COPIED_LINKS)[number];

const LINK_FIELDS: Record<CopiedLink, string> = {
  account: "{json:copy_url}",
  page: "{json:url}",
  raw: "{json:raw_url}",
};

/** "The account's default folder" is the absence of the argument. */
export const DEFAULT_FOLDER = "default";
/** The server's word for "no folder" (src/upload/folder_target.rs `ROOT_FOLDER`). */
export const ROOT_FOLDER = "root";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The fields of `CustomUploaderItem` these files use, named as ShareX names them. */
export interface SxcuFile {
  Version: string;
  Name: string;
  DestinationType: string;
  RequestMethod: "POST";
  RequestURL: string;
  Headers: Record<string, string>;
  Body: "MultipartFormData" | "JSON";
  Arguments?: Record<string, string>;
  FileFormName?: string;
  Data?: string;
  URL: string;
  ThumbnailURL?: string;
  DeletionURL?: string;
  ErrorMessage: string;
}

/**
 * `value` as text that ShareX's parsers give back unchanged. Our own values
 * (tokens, uuids, origins) contain none of these characters; a value that did
 * would otherwise be read as a function call or a date.
 */
export function sxcuEscape(value: string): string {
  return value.replace(/[\\{}|%]/g, "\\$&");
}

/** A server's address without a slash at its end. */
function base(appUrl: string): string {
  return sxcuEscape(appUrl.replace(/\/+$/, ""));
}

export interface UploadConfig {
  /** The origin this account publishes on. */
  appUrl: string;
  /** The uploader's name in ShareX. */
  name: string;
  token: string;
  /** At least one. Everything, when left out. */
  kinds?: readonly UploadKind[];
  /** `DEFAULT_FOLDER`, `ROOT_FOLDER` or a folder's id. */
  folder?: string;
  /** The page, when left out (what these files have always copied). */
  link?: CopiedLink;
}

/** Images, text and files to `POST /upload`. */
export function uploadSxcu({
  appUrl,
  name,
  token,
  kinds = UPLOAD_KINDS,
  folder = DEFAULT_FOLDER,
  link = "page",
}: UploadConfig): SxcuFile {
  const destinations = UPLOAD_KINDS.filter((k) => kinds.includes(k)).map((k) => DESTINATIONS[k]);
  if (destinations.length === 0) throw new Error("an uploader needs a destination");
  if (folder !== DEFAULT_FOLDER && folder !== ROOT_FOLDER && !UUID.test(folder)) {
    throw new Error("not a folder id");
  }
  return {
    Version: SXCU_VERSION,
    Name: name,
    DestinationType: destinations.join(", "),
    RequestMethod: "POST",
    RequestURL: `${base(appUrl)}/upload`,
    Headers: { "x-api-key": sxcuEscape(token) },
    Body: "MultipartFormData",
    ...(folder === DEFAULT_FOLDER ? {} : { Arguments: { folderId: sxcuEscape(folder) } }),
    FileFormName: "upload",
    URL: LINK_FIELDS[link],
    ThumbnailURL: "{json:raw_url}",
    DeletionURL: "{json:deletionUrl}",
    ErrorMessage: "{json:message}",
  };
}

/**
 * Short links through `POST /api/shortlinks`. `Data` is not run through the
 * syntax parser: ShareX replaces `{input}` with the address, escaped for JSON.
 */
export function shortLinkSxcu({ appUrl, name, token }: { appUrl: string; name: string; token: string }): SxcuFile {
  return {
    Version: SXCU_VERSION,
    Name: name,
    DestinationType: "URLShortener",
    RequestMethod: "POST",
    RequestURL: `${base(appUrl)}/api/shortlinks`,
    Headers: { "x-api-key": sxcuEscape(token) },
    Body: "JSON",
    Data: '{"target":"{input}"}',
    URL: "{json:url}",
    ErrorMessage: "{json:message}",
  };
}

/** The file's text. */
export function sxcuText(file: SxcuFile): string {
  return JSON.stringify(file, null, 2);
}

/** One part of a file name: ASCII letters (accents taken off), digits, `-` and `_`. */
export function safePart(value: string, fallback: string): string {
  const plain = value.normalize("NFD").replace(/\p{M}/gu, "").replace(/ł/g, "l").replace(/Ł/g, "L");
  return plain.replace(/[^a-z0-9-_]+/gi, "-").replace(/^-+|-+$/g, "") || fallback;
}

/** `<user>-<app>.sxcu`, as the one-click file has always been named. */
export function sxcuFileName(username: string, appName: string): string {
  return `${safePart(username || "user", "user")}-${safePart(appName, "Modlight")}.sxcu`;
}

/**
 * `<user>-<app>[-<token name>]-<uploads|links>.sxcu`: the generator's files. The
 * suffix keeps the two kinds (and the one-click file) apart whatever the token
 * is called, and is not written twice.
 */
export function generatedFileName(
  username: string,
  appName: string,
  tokenName: string,
  kind: "uploads" | "links",
): string {
  const named = safePart(tokenName, "");
  const ends = new RegExp(`(^|-)${kind}$`, "i").test(named);
  const tail = named === "" ? kind : ends ? named : `${named}-${kind}`;
  return sxcuFileName(username, appName).replace(/\.sxcu$/, `-${tail}.sxcu`);
}
