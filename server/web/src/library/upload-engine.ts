/**
 * What the panel's upload engine does and upstream's (components/upload/uppy-client.ts)
 * does not.
 *
 * Every request names the folder the file was dropped into. tus picks an interrupted upload
 * of the same file up where it stopped, and the server knew only the folder it had been begun
 * for: dropped into another one the second time, the file went to the first, which may be a
 * public one.
 *
 * And every file names the account whose page sends it. The queue outlives a sign-out: what
 * still waited there went to the account that signed in next, in this tab or in another.
 *
 * And what a computer keeps for itself in a folder (`.DS_Store`, `Thumbs.db`) stays out of an
 * upload of the folder: its owner has never seen it there.
 *
 * And a file that has arrived, or failed, can be sent again. Its row stays in the queue, and
 * Uppy takes no file it has a row of: whoever had deleted it, or wanted it in another folder
 * as well, was told that it was "already in the queue", and in a drop with other files it was
 * left out without a word.
 */
import type { ModlightUppy } from "@/components/upload/uppy-client";
import { FOLDER_META_KEY } from "@/components/upload/protocol";
import { isSystemFile } from "@/components/transfers/drag";

/** Read by the server with the last bytes (`FOLDER_HEADER` in server/src/upload/tus.rs). */
export const FOLDER_HEADER = "X-Modlight-Folder";
/** The id of the account, read by the server before the first bytes (there as well). */
export const ACCOUNT_META_KEY = "account";

export function adaptEngine(uppy: ModlightUppy, account: string): void {
  uppy.setMeta({ [ACCOUNT_META_KEY]: account });
  uppy.getPlugin("Tus")?.setOptions({
    // Empty is the account's default to the server, like nothing at all.
    headers: (file: ReturnType<ModlightUppy["getFile"]>) => ({
      [FOLDER_HEADER]: String(file.meta[FOLDER_META_KEY] ?? ""),
    }),
  });
  uppy.setOptions({
    onBeforeFileAdded: (file, files) => {
      if (file.meta.relativePath && isSystemFile(file.name ?? "")) return false;
      const before = files[file.id];
      if (!before) return true;
      if (!before.progress.uploadComplete && !before.error) return false;
      uppy.removeFile(file.id);
      return true;
    },
  });
}

/** What tus says when a file does not arrive, and the words for it (`library`). */
const REASONS: [says: RegExp, words: string][] = [
  [/Quota exceeded/, "whyNotRoom"],
  // The lesser of the two, and the answer does not say which.
  [/response code: 413/, "whyNotBig"],
  [/low on disk space/, "whyNotDisk"],
  [/Folder not found/, "whyNotFolder"],
  [/Another account has signed in/, "whyNotAccount"],
  [/response code: 401/, "whyNotSignedIn"],
  [/response code: n\/a|network error/, "whyNotLine"],
];

/**
 * Why a file did not arrive, for the one line the dock has for it. tus begins with the request
 * and ends with the reason, so "tus: unexpected response while creating upload, ori…" was all
 * that could be read of a full account.
 */
export function whyNot(error: string, words: (key: string) => string): string {
  const reason = REASONS.find(([says]) => says.test(error));
  return reason ? words(reason[1]) : error;
}
