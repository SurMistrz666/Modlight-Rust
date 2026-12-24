/**
 * Not upstream: the "Share" of a phone or a tablet, for links. On a computer the clipboard is
 * nearer.
 */
export function canShare(): boolean {
  return typeof navigator.share === "function" && window.matchMedia("(pointer: coarse)").matches;
}

export function share(links: string[], title?: string): void {
  const what = links.length === 1 ? { title, url: links[0] } : { title, text: links.join("\n") };
  // It is called off as an error.
  void navigator.share(what).catch(() => {});
}
