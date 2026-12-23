/** Not upstream: which folders and pages somebody means, and which of them first. */
import { fold } from "../runtime/fold";

export interface Place {
  name: string;
  /** What it is in: the folders above it, the page it is a part of. */
  under?: string;
  /** What else it may be called. */
  words?: string;
}

const starts = (text: string, word: string) =>
  text.startsWith(word) || new RegExp(`[^\\p{L}\\p{N}]${word.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&")}`, "u").test(text);

/** 0 is not meant at all. Every word has to be there, and one of them in the name or for it. */
function rank({ name, under = "", words = "" }: Place, asked: string[]): number {
  const [own, above, also] = [fold(name), fold(under), fold(words)];
  if (!asked.every((word) => own.includes(word) || above.includes(word) || starts(also, word))) return 0;
  const inName = asked.filter((word) => own.includes(word));
  if (!inName.length) return asked.some((word) => starts(also, word)) ? 1 : 0;
  if (own === asked.join(" ")) return 5;
  if (own.startsWith(asked[0])) return 4;
  return inName.every((word) => starts(own, word)) ? 3 : 2;
}

/** The best first, and those that are as good in the order they came in. */
export function meant<T extends Place>(places: readonly T[], query: string, most: number): T[] {
  const asked = fold(query).split(/\s+/).filter(Boolean);
  if (!asked.length) return [];
  return places
    .map((place) => ({ place, at: rank(place, asked) }))
    .filter(({ at }) => at > 0)
    .sort((a, b) => b.at - a.at)
    .slice(0, most)
    .map(({ place }) => place);
}
