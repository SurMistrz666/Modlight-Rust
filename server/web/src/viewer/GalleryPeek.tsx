"use client";

/**
 * Not upstream: the pictures and videos of a shared folder or a profile, one after the other
 * over the page. Each opened as a page of its own, and the way to the next one led back through
 * the folder. The address says which one is open (`/a/{tag}/{slug}#{code}`): "Back" closes it,
 * and the link to one of them can be sent.
 */
import { useEffect, useRef, useState, type MouseEvent, type TouchEvent } from "react";
import { useLocation } from "react-router";
import { useTranslations } from "next-intl";
import { Dialog } from "radix-ui";
import { ChevronLeft, ChevronRight, Download, ExternalLink, Loader2, X } from "lucide-react";
import {
  buildDownloadUrl,
  buildOpenUrl,
  buildRawUrl,
  canPlayVideo,
  canShowImage,
  isGif,
} from "@/components/dashboard/media";
import type { PublicTileItem } from "@/components/public/types";
import { humanFileSize } from "@/lib/format";
import { playableVideoType } from "@/lib/media/mime";
import { cn } from "@/lib/utils";
import { getRouter, navigate } from "../runtime/navigation";

/** Up to this size the file itself is shown at once; before a larger one comes a smaller copy. */
const SMALL = 1024 * 1024;
/** A larger one is not loaded unasked: its smaller copy stays. */
const LARGE = 40 * 1024 * 1024;
/** How long something is looked at before it counts as seen. */
const A_LOOK = 1000;

const canPeek = ({ mimeType, ext }: PublicTileItem) =>
  canShowImage(mimeType, ext) || canPlayVideo(mimeType, ext);

/** What the tiles of a gallery need: a click handler for those that open here, and the viewer. */
export function useGalleryPeek(items: PublicTileItem[], userCode: string) {
  const { hash, pathname, search } = useLocation();
  const files = items.filter(canPeek);
  const shown = files.find((item) => hash === `#${item.code}`) ?? null;
  // Whether "Back" leads to the gallery: not for who came with the address of one file.
  const opened = useRef(false);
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
    peek: <GalleryPeek files={files} shown={shown} userCode={userCode} onShow={show} />,
  };
}

const ROUND =
  "grid size-11 shrink-0 place-items-center rounded-full bg-black/50 text-white outline-none " +
  "transition-colors hover:bg-white/20 focus-visible:ring-2 focus-visible:ring-white";

function GalleryPeek({
  files,
  shown,
  userCode,
  onShow,
}: {
  files: PublicTileItem[];
  shown: PublicTileItem | null;
  userCode: string;
  onShow: (item: PublicTileItem | null) => void;
}) {
  const t = useTranslations("library.gallery");
  const tCommon = useTranslations("common");
  const [last, setLast] = useState(shown);
  if (shown && shown !== last) setLast(shown);
  const touched = useRef<{ x: number; y: number } | null>(null);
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

  const item = shown ?? last;
  if (!item) return null;
  const at = files.indexOf(item);
  const go = (to: number) => files[to] && files[to] !== item && onShow(files[to]);
  const keys: Record<string, number> = {
    ArrowLeft: at - 1,
    ArrowRight: at + 1,
    Home: 0,
    End: files.length - 1,
  };
  const beside = (to: number, label: string, side: string, Icon: typeof X) => (
    <button
      type="button"
      aria-label={label}
      title={label}
      disabled={!files[to]}
      onClick={() => go(to)}
      className={cn(ROUND, side, "absolute top-1/2 -translate-y-1/2 disabled:hidden max-sm:bg-black/30")}
    >
      <Icon className="size-6" />
    </button>
  );
  return (
    <Dialog.Root open={shown !== null} onOpenChange={(open) => !open && onShow(null)}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-50 bg-black" />
        <Dialog.Content
          className="fixed inset-0 z-50 flex flex-col text-white outline-none"
          onOpenAutoFocus={(event) => {
            // Not on "Download", which Enter would press.
            event.preventDefault();
            (event.currentTarget as HTMLElement).focus();
          }}
          onKeyDown={(event) => {
            // The arrows of a video that has the focus move about in it.
            if (event.target instanceof HTMLVideoElement || !(event.key in keys)) return;
            event.preventDefault();
            go(keys[event.key]);
          }}
          onTouchStart={(event: TouchEvent) => {
            const finger = event.touches[0];
            // Two fingers make it larger, and the bar of a video is dragged too.
            const box = event.target instanceof HTMLVideoElement && event.target.getBoundingClientRect();
            const free = event.touches.length === 1 && !(box && finger.clientY > box.bottom - 72);
            touched.current = free ? { x: finger.clientX, y: finger.clientY } : null;
          }}
          onTouchEnd={(event: TouchEvent) => {
            const [from, to] = [touched.current, event.changedTouches[0]];
            touched.current = null;
            if (!from || (window.visualViewport?.scale ?? 1) > 1.01) return;
            const [across, down] = [to.clientX - from.x, to.clientY - from.y];
            if (Math.abs(across) > 48 && Math.abs(across) > Math.abs(down) * 1.5) {
              go(at + (across < 0 ? 1 : -1));
            }
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            document.querySelector<HTMLElement>(`[data-peek="${item.code}"]`)?.focus();
          }}
        >
          <header className="flex items-center gap-2 p-2 sm:p-3">
            <div className="min-w-0 flex-1 px-2">
              <Dialog.Title className="truncate text-sm font-medium" title={item.filename}>
                {item.filename}
              </Dialog.Title>
              <Dialog.Description className="text-xs text-white/70 tabular-nums" aria-live="polite">
                {t("position", { at: at + 1, count: files.length })} · {humanFileSize(item.size)}
              </Dialog.Description>
            </div>
            <a
              href={buildDownloadUrl("", userCode, item.code)}
              download={item.filename}
              aria-label={tCommon("download")}
              title={tCommon("download")}
              className={ROUND}
            >
              <Download className="size-5" />
            </a>
            <a
              href={buildOpenUrl(userCode, item.code, item.ext)}
              aria-label={t("page")}
              title={t("page")}
              className={ROUND}
            >
              <ExternalLink className="size-5" />
            </a>
            <Dialog.Close aria-label={tCommon("close")} title={tCommon("close")} className={ROUND}>
              <X className="size-5" />
            </Dialog.Close>
          </header>
          <div
            className="relative flex min-h-0 flex-1 items-center justify-center p-2 pt-0 sm:px-16 sm:pb-6"
            onClick={(event) => event.target === event.currentTarget && onShow(null)}
          >
            <Shown key={item.code} item={item} userCode={userCode} />
            {beside(at - 1, t("previous"), "left-2 sm:left-3", ChevronLeft)}
            {beside(at + 1, t("next"), "right-2 sm:right-3", ChevronRight)}
          </div>
          {[files[at + 1], files[at - 1]].map(
            (next) =>
              next &&
              canShowImage(next.mimeType, next.ext) && (
                // Here already when its turn comes.
                <img key={next.code} src={firstOf(next, userCode)} alt="" hidden />
              ),
          )}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

/** What is shown of a picture first: a small one itself, and of a photo a copy as wide as a screen. */
function firstOf(item: PublicTileItem, userCode: string) {
  const raw = buildRawUrl("", userCode, item.code, item.ext);
  return item.size <= SMALL || isGif(item.mimeType, item.ext) ? raw : `${raw}?w=1200`;
}

function Shown({ item, userCode }: { item: PublicTileItem; userCode: string }) {
  const t = useTranslations("library.gallery");
  const tCommon = useTranslations("common");
  const [state, setState] = useState<"loading" | "here" | "failed">("loading");
  const [whole, setWhole] = useState(false);
  const raw = buildRawUrl("", userCode, item.code, item.ext);
  const first = firstOf(item, userCode);
  // As large as it is, but not larger than the window. The copy of a photo stands in for more
  // than it has and takes all the room, so that nothing jumps when the photo comes.
  const fits = "max-h-full max-w-full object-contain";
  const fills = "h-full w-full object-contain";
  if (state === "failed") {
    return (
      <p role="alert" className="max-w-sm text-center text-white/80">
        {t("failed")}
      </p>
    );
  }
  if (!canShowImage(item.mimeType, item.ext)) {
    return (
      <video
        controls
        autoPlay
        playsInline
        poster={`${raw}?w=1200`}
        className={fits}
        onError={() => setState("failed")}
      >
        <source
          src={raw}
          type={playableVideoType(item.mimeType, item.ext) ?? undefined}
          onError={() => setState("failed")}
        />
      </video>
    );
  }
  return (
    <>
      {state === "loading" ? (
        <Loader2
          role="status"
          aria-label={tCommon("loading")}
          className="absolute size-7 animate-spin text-white/70"
        />
      ) : null}
      <img
        src={whole ? raw : first}
        alt={item.filename}
        onLoad={() => setState("here")}
        // The server makes no smaller copy of some files, and a few are too large for it.
        onError={() => (whole || first === raw ? setState("failed") : setWhole(true))}
        draggable={false}
        className={cn(
          whole || first === raw ? fits : fills,
          "select-none",
          state === "loading" && "opacity-0",
        )}
      />
      {state === "here" && !whole && first !== raw && item.size <= LARGE ? (
        // The file itself takes the copy's place once it is all there.
        <img src={raw} alt="" hidden onLoad={() => setWhole(true)} />
      ) : null}
    </>
  );
}
