/**
 * Not upstream: what other apps of a phone have shared with the panel, as its worker has kept it
 * (server/public/share-target.js): `/dashboard/share/<when>/<n>` is a file, and `…/words` a text
 * or an address. `…/owner` is written here: the account that has seen it.
 */
const KEPT = "modlight-shared";
/** What nobody has sent is gone after a day. */
const A_DAY = 24 * 60 * 60 * 1000;

export interface Words {
  title: string;
  text: string;
  url: string;
}
export interface Shared {
  files: File[];
  words: Words | null;
}

/** Where each of them is kept. */
const places = new WeakMap<object, string>();
/** What this page is sending already. The panel's layout may come and go meanwhile. */
const sent = new Set<string>();

const mine = new Map<string, Promise<boolean>>();
/** A share belongs to the window that shows it first, for as long as that is open: another one
 *  would send it a second time. */
function onlyHere(when: string): Promise<boolean> {
  const asked = mine.get(when);
  if (asked) return asked;
  const answer = new Promise<boolean>((tell) => {
    if (!navigator.locks) return tell(true);
    const hold = (lock: Lock | null) => {
      tell(lock !== null);
      return lock ? new Promise<void>(() => {}) : undefined;
    };
    navigator.locks.request(`${KEPT}/${when}`, { ifAvailable: true }, hold).catch(() => tell(true));
  });
  mine.set(when, answer);
  return answer;
}

/** What waits for `account`: whoever sees it first has shared it, and nobody else gets it. */
export async function readShared(account: string): Promise<Shared> {
  const shared: Shared = { files: [], words: null };
  if (!("caches" in window) || !(await caches.has(KEPT))) return shared;
  const kept = await caches.open(KEPT);
  const shares = new Map<string, Map<string, string>>();
  for (const { url } of await kept.keys()) {
    const [when = "", what = ""] = new URL(url).pathname.split("/").slice(-2);
    if (!shares.has(when)) shares.set(when, new Map());
    shares.get(when)?.set(what, url);
  }
  const inOrder = [...shares].sort(([a], [b]) => Number(a) - Number(b));
  for (const [when, things] of inOrder) {
    if (!(await onlyHere(when))) continue;
    if (!(Date.now() - Number(when) < A_DAY)) {
      await forget([...things.values()]);
      continue;
    }
    const owner = things.get("owner");
    if (!owner) await kept.put(`/dashboard/share/${when}/owner`, new Response(account));
    else if ((await (await kept.match(owner))?.text()) !== account) continue;
    things.delete("owner");
    for (const [what, url] of [...things].sort(([a], [b]) => Number(a) - Number(b))) {
      const answer = sent.has(url) ? undefined : await kept.match(url);
      if (!answer) continue;
      if (what === "words") {
        // One question at a time, and about what was shared last.
        if (shared.words) await forgetShared([shared.words]);
        shared.words = (await answer.json()) as Words;
        places.set(shared.words, url);
      } else {
        const { headers } = answer;
        const file = new File([await answer.blob()], decodeURIComponent(headers.get("X-Name") ?? "file"), {
          type: headers.get("Content-Type") ?? "",
          // A part of what tells an interrupted upload that this is the same file.
          lastModified: Number(headers.get("X-Modified")) || Number(when),
        });
        places.set(file, url);
        shared.files.push(file);
      }
    }
  }
  return shared;
}

/** They are on their way, and not to be asked about again by this page. */
export function sending(things: object[]): void {
  for (const thing of things) sent.add(places.get(thing) ?? "");
}

/** They have arrived, or nobody wants them. */
export async function forgetShared(things: object[]): Promise<void> {
  const urls = things.flatMap((thing) => places.get(thing) ?? []);
  for (const thing of things) places.delete(thing);
  if (urls.length > 0) await forget(urls);
}

async function forget(urls: string[]): Promise<void> {
  const kept = await caches.open(KEPT);
  for (const url of urls) await kept.delete(url);
  const left = await kept.keys();
  if (left.every(({ url }) => url.endsWith("/owner"))) await caches.delete(KEPT);
}
