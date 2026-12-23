/**
 * A text as a search compares it: small letters, without what stands on them, so that "zolw"
 * finds "Żółw" and the other way round. The server's lists do the same (src/data/search.rs).
 */
export function fold(text: string): string {
  return text
    .toLowerCase()
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[łđøħŧı]/g, (letter) => LETTERS[letter]);
}

/** To Unicode these are letters of their own, not an "l" with a stroke. */
const LETTERS: Record<string, string> = { ł: "l", đ: "d", ø: "o", ħ: "h", ŧ: "t", ı: "i" };
