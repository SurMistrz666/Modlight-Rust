/**
 * Not upstream: the panel as an app, on the home screen of a phone or in a window of its own
 * (server/src/routes/install.rs).
 */
import { useSyncExternalStore } from "react";

/** Chrome's own event, which no library of types has. */
interface Offer extends Event {
  prompt(): Promise<{ outcome: "accepted" | "dismissed" }>;
}

/** The browser would install the panel. It says so once, long before anybody asks. */
let offer: Offer | null = null;
const told = new Set<() => void>();
function put(next: Offer | null) {
  offer = next;
  for (const tell of told) tell();
}
if (typeof window !== "undefined") {
  window.addEventListener("beforeinstallprompt", (event) => {
    // Without a banner over every page: the card on "Integrations" has a button for it.
    event.preventDefault();
    put(event as Offer);
  });
  window.addEventListener("appinstalled", () => put(null));
}

/** How to install the panel in this browser, or null where it has no question for that. */
export function useInstall(): (() => Promise<void>) | null {
  const now = useSyncExternalStore(
    (tell) => {
      told.add(tell);
      return () => told.delete(tell);
    },
    () => offer,
  );
  return (
    now &&
    (async () => {
      await now.prompt();
      put(null);
    })
  );
}

/** The panel runs as an app: no address bar, no tabs. */
export function isApp(): boolean {
  return window.matchMedia("(display-mode: standalone), (display-mode: minimal-ui)").matches;
}

/** Takes what other apps share from now on. A page in a tab needs nobody for that. */
export function receiveShared(): void {
  if (!isApp()) return;
  void navigator.serviceWorker?.register("/share-target.js", { scope: "/dashboard/share" }).catch(console.error);
}

/** The bar above an app has the colour of its page, in every skin. Answers how to stop. */
export function colourWindow(): (() => void) | undefined {
  if (!isApp()) return;
  const meta = document.head.appendChild(document.createElement("meta"));
  meta.name = "theme-color";
  const paint = () => {
    meta.content = getComputedStyle(document.body).backgroundColor;
  };
  const skin = new MutationObserver(paint);
  skin.observe(document.documentElement, { attributeFilter: ["data-theme", "data-mode", "class"] });
  const dark = window.matchMedia("(prefers-color-scheme: dark)");
  dark.addEventListener("change", paint);
  paint();
  return () => {
    skin.disconnect();
    dark.removeEventListener("change", paint);
    meta.remove();
  };
}
