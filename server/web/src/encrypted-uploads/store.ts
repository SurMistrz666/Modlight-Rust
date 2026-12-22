/**
 * The end-to-end encrypted uploads of this tab: the engine that sends them, and the
 * finished links with their keys. Not upstream, which kept both inside the uploader's
 * component: they were gone with it when somebody looked at another page, although the
 * key of such a file exists nowhere else.
 *
 * They last as long as the document, and belong to one account: signing out forgets
 * them, and so does somebody else signing in.
 *
 * Nothing here imports Uppy: the panel's layout reads this module on every page.
 */
import { useSyncExternalStore } from "react";

/** One finished upload, as this tab needs to remember it. */
export interface EncryptedUpload {
  id: string;
  /** The real filename, which only this tab ever knew. */
  name: string;
  /**
   * The page URL plus the key fragment. The only copy of the key there is. When the
   * answer came without the page's address, the fragment alone.
   */
  link: string;
}

export interface EncryptedUploads {
  links: readonly EncryptedUpload[];
  /** A transfer is under way: closing the tab would lose its key. */
  busy: boolean;
  /** The uploader is on the screen, and with it the links. */
  shown: boolean;
  /** How often somebody asked to see the links. */
  asked: number;
}

const NOTHING: EncryptedUploads = { links: [], busy: false, shown: false, asked: 0 };

let state = NOTHING;
let owner: string | null = null;
let engine: { value: unknown; dispose: () => void } | null = null;
const listeners = new Set<() => void>();

function change(next: EncryptedUploads): void {
  state = next;
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useEncryptedUploads(): EncryptedUploads {
  return useSyncExternalStore(subscribe, () => state);
}

/** Is there something the encrypted uploader would show? */
export function hasEncryptedUploads(): boolean {
  return state.busy || state.links.length > 0;
}

/** The one engine of this tab, made when the uploader is first opened. */
export function encryptedEngine<T>(make: () => { value: T; dispose: () => void }): T {
  engine ??= make();
  return engine.value as T;
}

export function addEncryptedUpload(upload: EncryptedUpload): void {
  change({ ...state, links: [...state.links, upload] });
}

function warn(event: BeforeUnloadEvent): void {
  event.preventDefault();
}

export function setEncryptedBusy(busy: boolean): void {
  if (busy === state.busy) return;
  if (busy) window.addEventListener("beforeunload", warn);
  else window.removeEventListener("beforeunload", warn);
  change({ ...state, busy });
}

/** For an effect of the uploader: it is on the screen until the returned call. */
export function encryptedUploadsShown(): () => void {
  change({ ...state, shown: true });
  return () => change({ ...state, shown: false });
}

/** Turn the upload page to the links: it may stand on its other tab. */
export function askForEncryptedUploads(): void {
  change({ ...state, asked: state.asked + 1 });
}

/** Stop what is being sent and forget every key. */
export function forgetEncryptedUploads(): void {
  const { dispose } = engine ?? {};
  engine = null;
  dispose?.();
  setEncryptedBusy(false);
  if (state.links.length > 0) change({ ...state, links: [] });
}

/** Who is signed in here. Somebody else finds nothing of the account before them. */
export function encryptedUploadsBelongTo(account: string): void {
  if (owner !== null && owner !== account) forgetEncryptedUploads();
  owner = account;
}
