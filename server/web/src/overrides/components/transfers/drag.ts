// Port of upstream components/transfers/drag.ts. What differs is that a drop comes in whole, or
// somebody is told. Upstream stopped without a word at the 500th file, at the eighth folder down
// and at whatever the browser could not read: of 620 photos 500 arrived, "500 of 500", and the
// same 500 when the folder was dropped once more. And the place of a file in a dropped folder is
// known (`placeOf`): Uppy tells files apart by name, size and date, so of two that are alike in
// two folders one was left out. And what a computer keeps for itself in a folder stays there.
// @upstream components/transfers/drag.ts

import { hasUploadDrag } from "@/components/dashboard/types";

/**
 * Reading a drag that came from OUTSIDE the browser.
 *
 * Two drags look almost identical to the DOM: a tile being moved between
 * folders (our own payload, see components/dashboard/types.ts) and a file
 * arriving from the desktop. They must never be confused — lighting up the
 * "drop to upload" overlay while somebody re-files a screenshot would be both
 * wrong and alarming — so every check here starts by excluding our own type.
 */

/** More than this in one drop is a stray ~/Downloads, which would hang the tab: none is taken. */
const MAX_ENTRIES = 5000;

/** What did not come in with a drop: all of it, being too much, or the files named. */
export type LeftOut = { tooMany: number } | { unread: string[] };

let tell: (left: LeftOut) => void = () => {};

/** Who is told of it: the panel (TransfersProvider), until the returned call. */
export function onLeftOut(listener: (left: LeftOut) => void): () => void {
  tell = listener;
  return () => {
    if (tell === listener) tell = () => {};
  };
}

/** What Finder and Explorer leave in a folder and do not show in it. */
export const isSystemFile = (name: string): boolean => /^(\.DS_Store|\._.+|Thumbs\.db|desktop\.ini)$/i.test(name);

const places = new WeakMap<File, string>();

/** `Holidays/Rome/1.jpg`, of a file that came in a dropped folder. */
export const placeOf = (file: File): string | undefined => places.get(file);

/**
 * True when this drag carries files from the operating system.
 *
 * `dataTransfer.types` is the only thing readable during `dragover` (the data
 * itself is withheld until `drop` for security), which is exactly why the
 * internal payload is written under a distinctive MIME type.
 */
export function isExternalFileDrag(dt: DataTransfer | null | undefined): boolean {
  if (!dt) return false;
  if (hasUploadDrag(dt)) return false;
  return Array.from(dt.types).includes("Files");
}

/**
 * Elements that handle their own file drops.
 *
 * The Uppy Dashboard is the obvious one: on /dashboard/upload it already is a
 * drop target, and it stops propagation, but a browser that delivers the event
 * elsewhere would otherwise get two handlers. `data-no-global-drop` lets any
 * future widget opt out the same way.
 */
export function isExemptTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return Boolean(target.closest(".uppy-Dashboard, [data-no-global-drop]"));
}

type EntryLike = {
  isFile: boolean;
  isDirectory: boolean;
  name: string;
  file?: (cb: (f: File) => void, err: (e: unknown) => void) => void;
  createReader?: () => {
    readEntries: (cb: (entries: EntryLike[]) => void, err: (e: unknown) => void) => void;
  };
};

function entryFile(entry: EntryLike): Promise<File | null> {
  return new Promise((resolve) => {
    if (!entry.file) return resolve(null);
    entry.file(
      (f) => resolve(f),
      () => resolve(null),
    );
  });
}

/**
 * `readEntries` returns at most ~100 entries per call and signals the end with
 * an empty batch, so a large folder has to be drained in a loop. `null` when the
 * folder cannot be read.
 */
function readBatch(
  reader: ReturnType<NonNullable<EntryLike["createReader"]>>,
): Promise<EntryLike[] | null> {
  return new Promise((resolve) => {
    reader.readEntries(
      (entries) => resolve(entries),
      () => resolve(null),
    );
  });
}

async function walkEntry(entry: EntryLike, folder: string, out: File[], unread: string[]): Promise<void> {
  if (out.length > MAX_ENTRIES) return;
  const place = folder + entry.name;

  if (entry.isFile) {
    if (folder && isSystemFile(entry.name)) return;
    const file = await entryFile(entry);
    if (!file) return void unread.push(place);
    if (folder) places.set(file, place);
    out.push(file);
    return;
  }

  if (!entry.isDirectory || !entry.createReader) return;
  const reader = entry.createReader();
  for (;;) {
    const batch = await readBatch(reader);
    if (!batch) unread.push(place);
    if (!batch?.length) break;
    for (const child of batch) await walkEntry(child, `${place}/`, out, unread);
  }
}

/**
 * Every file in a drop, expanding dropped folders.
 *
 * `dataTransfer.items` is snapshot-only: it is emptied as soon as the event
 * handler returns, so the entries are captured synchronously up front and the
 * async walk happens afterwards. Without that, awaiting anything first would
 * leave us reading an empty list.
 *
 * Falls back to `dataTransfer.files` where the entry API is unavailable, which
 * loses folder expansion but never loses a plain multi-file drop.
 */
export async function filesFromDrop(dt: DataTransfer | null): Promise<File[]> {
  if (!dt) return [];

  const entries: EntryLike[] = [];
  const plain: File[] = [];
  if (dt.items && dt.items.length > 0) {
    for (const item of Array.from(dt.items)) {
      if (item.kind !== "file") continue;
      const getEntry = (item as DataTransferItem & { webkitGetAsEntry?: () => EntryLike | null })
        .webkitGetAsEntry;
      const entry = typeof getEntry === "function" ? getEntry.call(item) : null;
      if (entry) entries.push(entry);
      else {
        const file = item.getAsFile();
        if (file) plain.push(file);
      }
    }
  }

  if (entries.length === 0) {
    return plain.length > 0 ? plain : Array.from(dt.files ?? []);
  }

  const out: File[] = [...plain];
  const unread: string[] = [];
  for (const entry of entries) await walkEntry(entry, "", out, unread);
  if (out.length > MAX_ENTRIES) {
    tell({ tooMany: MAX_ENTRIES });
    return [];
  }
  if (unread.length > 0) tell({ unread });
  return out;
}
