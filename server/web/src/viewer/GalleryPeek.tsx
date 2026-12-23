"use client";

/**
 * Not upstream: the pictures and videos of a shared folder or a profile, one after the other
 * over the page. Each opened as a page of its own, and the way to the next one led back through
 * the folder. The address says which one is open (`/a/{tag}/{slug}#{code}`): "Back" closes it,
 * and the link to one of them can be sent.
 */
import { useEffect, useRef, type MouseEvent } from "react";
import { useLocation } from "react-router";
import { buildRawUrl } from "@/components/dashboard/media";
import type { PublicTileItem } from "@/components/public/types";
import { getRouter, navigate } from "../runtime/navigation";
import { MediaPeek, canPeek } from "./MediaPeek";

/** How long something is looked at before it counts as seen. */
const A_LOOK = 1000;

/** What the tiles of a gallery need: a click handler for those that open here, and the viewer. */
export function useGalleryPeek(items: PublicTileItem[], userCode: string) {
  const { hash, pathname, search } = useLocation();
  const files = items.filter(canPeek);
  const shown = files.find((item) => hash === `#${item.code}`) ?? null;
  // Whether "Back" leads to the gallery: not for who came with the address of one file.
  const opened = useRef(false);
  const seen = useRef(new Set<string>());

  // The page of a file counts who opens it, and this stands for the page. One byte is asked
  // for: a picture's own request is not counted, a preview makes the same.
  useEffect(() => {
    if (!shown || seen.current.has(shown.code)) return;
    const looked = setTimeout(() => {
      seen.current.add(shown.code);
      const headers = { Range: "bytes=0-0" };
      const raw = buildRawUrl("", userCode, shown.code, shown.ext);
      fetch(raw, { headers, cache: "no-store" }).catch(() => {});
    }, A_LOOK);
    return () => clearTimeout(looked);
  }, [shown, userCode]);

  const show = (item: PublicTileItem | null) => {
    const page = pathname + search;
    if (item) {
      navigate(`${page}#${item.code}`, { replace: shown !== null, scroll: false });
      if (!shown) opened.current = true;
    } else if (opened.current) {
      opened.current = false;
      void getRouter()?.navigate(-1);
    } else {
      navigate(page, { replace: true, scroll: false });
    }
  };
  return {
    openerOf: (item: PublicTileItem) =>
      canPeek(item)
        ? (event: MouseEvent) => {
            // A new tab, a new window, a download: the browser's own.
            if (event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
            event.preventDefault();
            show(item);
          }
        : undefined,
    peek: (
      <MediaPeek
        files={files}
        shown={shown}
        userCode={userCode}
        onShow={show}
        returnTo={(item) => document.querySelector<HTMLElement>(`[data-peek="${item.code}"]`)}
      />
    ),
  };
}
