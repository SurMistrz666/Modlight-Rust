/**
 * Server actions as RPC (docs/CONTRACT.md "Server actions", PORT.md section 7).
 *
 *   POST /_rpc/<module>/<export>
 *   Content-Type: application/json, X-Modlight-Rpc: 1     body: tagged JSON array of the arguments
 *   (a single FormData argument goes as multipart/form-data with X-Modlight-Rpc: form)
 *
 * The answer is always a JSON envelope:
 *
 *   {"ok": <tagged JSON>}                 resolve with it
 *   {"redirect": "<url>",                 navigate there (push unless redirectType says
 *    "redirectType"?: "push"|"replace"}   "replace") and reject with Next's redirect error
 *   {"notFound": true}                    reject with Next's not-found error
 *   {"error": {"message", "digest"?,      reject with Error(message) (+ .digest)
 *    "reason"?}}
 *   ...plus "revalidate": true            the current page's data is fetched again
 *                                         before the promise settles
 *
 * That is what Next 16's client does with a server action's response
 * (router-reducer/reducers/server-action-reducer.js): the revalidated page
 * arrives with the result; a redirect navigates AND rejects the call with a
 * NEXT_REDIRECT error marked `handled`; a thrown error reaches the caller with
 * the production-masked message and a digest.
 *
 * Not upstream: that message, and what Next says when nothing came back, are sentences about
 * React and `fetch` in English, and the panel shows them, also when somebody typed an address that
 * is taken. Here a refusal says its `reason` and the rest what it comes to, in the language of the
 * page, with the same class of error and the same digest.
 */
import { encodeTagged, decodeTagged } from "./tagged-json";
import { makeNotFoundError, makeRedirectError, makeServerError, MASKED_SERVER_ERROR } from "./errors";
import { ownWords } from "./messages";
import { navigate, refresh } from "./navigation";

interface Envelope {
  ok?: unknown;
  redirect?: string;
  redirectType?: "push" | "replace";
  notFound?: boolean;
  error?: { message?: string; digest?: string; reason?: string };
  revalidate?: boolean;
}

/**
 * `headers`: extra request headers for this one call (withActionHeaders); not
 * upstream, Next's server actions have no such thing.
 */
export type ActionTransport = (
  module: string,
  name: string,
  args: unknown[],
  headers?: Record<string, string>,
) => Promise<Envelope>;

export const httpTransport: ActionTransport = async (module, name, args, headers) => {
  const single = args.length === 1 ? args[0] : undefined;
  const init: RequestInit =
    single instanceof FormData
      ? { method: "POST", body: single, headers: { ...headers, "X-Modlight-Rpc": "form" } }
      : {
          method: "POST",
          body: JSON.stringify(args.map((a) => encodeTagged(a))),
          headers: { ...headers, "Content-Type": "application/json", "X-Modlight-Rpc": "1" },
        };
  init.credentials = "same-origin";

  let res: Response;
  try {
    res = await fetch(`/_rpc/${encodeURIComponent(module)}/${encodeURIComponent(name)}`, init);
  } catch {
    // Next rejects a server action whose request failed with this message.
    throw new TypeError(ownWords("noAnswer", "Failed to fetch"));
  }
  const type = res.headers.get("content-type") ?? "";
  if (!type.includes("application/json")) {
    throw new Error(ownWords("noAnswer", "An unexpected response was received from the server."));
  }
  return decodeTagged<Envelope>(await res.json());
};

let transport: ActionTransport = httpTransport;

/** Fixture mode and tests swap the network for a local answer. */
export function setActionTransport(next: ActionTransport): void {
  transport = next;
}

let scopedHeaders: Record<string, string> | undefined;

/**
 * Run `call` (which starts one server action synchronously, as every stub
 * does) with extra request headers on that action's request: how a form hands
 * the optional Cloudflare Turnstile token (`x-captcha-response`) to an action
 * without changing the action's arguments (src/turnstile/). Not upstream.
 */
export function withActionHeaders<T>(headers: Record<string, string> | undefined, call: () => Promise<T>): Promise<T> {
  const previous = scopedHeaders;
  scopedHeaders = headers && Object.keys(headers).length > 0 ? headers : undefined;
  try {
    return call();
  } finally {
    scopedHeaders = previous;
  }
}

let refreshing: Promise<boolean> | undefined;
let nextRefresh: Promise<boolean> | undefined;

/** A refresh that takes longer than this no longer holds up the actions waiting for it. */
const REFRESH_PATIENCE_MS = 10_000;

/** Has an action failed since the last refresh began? */
let failedSince = false;

/**
 * `refresh()`, at most that long: false when it was not waited for to the end. One that
 * never ends blocked every later action.
 */
function boundedRefresh(): Promise<boolean> {
  failedSince = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const patience = new Promise<boolean>((resolve) => {
    timer = setTimeout(() => resolve(false), REFRESH_PATIENCE_MS);
  });
  return Promise.race([refresh().then(() => true), patience]).finally(() => clearTimeout(timer));
}

let fresh = false;

/**
 * True for the code that goes on right after an action: the page's data was fetched after it,
 * a moment ago. The components all end with `router.refresh()` as well, which loaded and drew
 * the whole page a second time for nothing.
 */
export function pageIsFresh(): boolean {
  return fresh;
}

function markFresh(): void {
  if (failedSince) return; // what was hidden for the failed one has to come back
  fresh = true;
  // The rest of this task is the code that awaited the action; anything else asks for itself.
  setTimeout(() => {
    fresh = false;
  }, 0);
}

/**
 * The refresh after an action. Actions sent together (the bulk bar sends one
 * per file) share it: one that settles while a refresh runs waits for a single
 * further one, which starts after it, so what it changed is always in the data.
 */
function refreshAfterAction(): Promise<boolean> {
  if (!refreshing) {
    refreshing = boundedRefresh().finally(() => {
      refreshing = undefined;
    });
    return refreshing;
  }
  nextRefresh ??= refreshing
    .catch(() => false)
    .then(() => {
      nextRefresh = undefined;
      return refreshAfterAction();
    });
  return nextRefresh;
}

/** The arguments of the actions whose answer, or the refresh after it, is still to come. */
const running = new Set<unknown[]>();

/**
 * Is an action about this file under way? A list that arrives meanwhile (another action's
 * refresh) may have been read before it, and still shows what is being thrown away.
 */
export function isBeingChanged(id: string): boolean {
  for (const args of running) {
    if (args.some((arg) => arg === id || (Array.isArray(arg) && arg.includes(id)))) return true;
  }
  return false;
}

export async function callAction<T>(module: string, name: string, args: ArrayLike<unknown>): Promise<T> {
  const call = Array.from(args);
  running.add(call);
  try {
    return await runAction<T>(module, name, call);
  } catch (error) {
    failedSince = true;
    throw error;
  } finally {
    running.delete(call);
  }
}

async function runAction<T>(module: string, name: string, args: unknown[]): Promise<T> {
  // Read before the first await: withActionHeaders only holds them while the
  // stub runs synchronously.
  const headers = scopedHeaders;
  const envelope = headers
    ? await transport(module, name, args, headers)
    : await transport(module, name, args);

  if (typeof envelope.redirect === "string") {
    const type = envelope.redirectType === "replace" ? "replace" : "push";
    navigate(envelope.redirect, { replace: type === "replace" });
    const error = makeRedirectError(envelope.redirect, type);
    error.handled = true;
    throw error;
  }
  if (envelope.revalidate) {
    try {
      if (await refreshAfterAction()) markFresh();
    } catch {
      /* the action itself succeeded; a failed refresh shows up on the page */
    }
  }
  if (envelope.notFound) throw makeNotFoundError();
  if (envelope.error) {
    const { digest, reason } = envelope.error;
    const said = envelope.error.message || MASKED_SERVER_ERROR;
    const failed = said === MASKED_SERVER_ERROR ? ownWords("actionFailed", said) : said;
    const error = makeServerError(reason ? ownWords(`refused.${reason}`, failed) : failed, digest);
    if (reason) error.reason = reason;
    throw error;
  }
  return envelope.ok as T;
}
