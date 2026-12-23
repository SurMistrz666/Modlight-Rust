"use client";

/**
 * Not upstream: a picture or a text out of a ZIP, looked at on the archive's page. The server
 * takes the one file out (`unpack` in server/src/routes/media_action.rs) and sends it as an
 * attachment, which a picture's element and a request do not mind; nothing that somebody packed
 * is ever opened as a page.
 */
import { useEffect, useState } from "react";
import { useTranslations } from "next-intl";
import { ChevronLeft, ChevronRight, Download, Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { humanFileSize } from "@/lib/format";
import { isDisplayableImage, isTextPayload } from "@/lib/media/mime";

/** A file in the list. */
export interface Packed {
  name: string;
  path: string;
  size: number;
  sealed?: boolean;
}

const LARGEST_PICTURE = 40 * 1024 * 1024;
/** As much of a text as a page of its own shows (INLINE_TEXT_MAX_BYTES upstream). */
const LARGEST_TEXT = 512 * 1024;

const extension = (name: string) => /[^.]\.([a-z0-9]+)$/i.exec(name)?.[1].toLowerCase();

/** What a file is looked at as, or null for one that is only downloaded. */
export function looksAs({ name, size, sealed }: Packed): "picture" | "text" | null {
  const ext = extension(name);
  if (sealed || !ext || size === 0) return null;
  if (size <= LARGEST_PICTURE && isDisplayableImage(null, ext)) return "picture";
  return size <= LARGEST_TEXT && isTextPayload(null, ext) ? "text" : null;
}

/** Open while there is a file. `files` are those that can be looked at, in their order. */
export function ArchivePeek({
  files,
  shown,
  href,
  onShow,
}: {
  files: Packed[];
  shown: Packed | null;
  href: (file: Packed) => string;
  onShow: (file: Packed | null) => void;
}) {
  const t = useTranslations("library.archive");
  const tCommon = useTranslations("common");
  // The one that was shown stays while the dialog fades away.
  const [last, setLast] = useState(shown);
  if (shown && shown !== last) setLast(shown);
  const file = shown ?? last;
  const at = file ? files.indexOf(file) : -1;
  const go = (step: 1 | -1) => files[at + step] && onShow(files[at + step]);
  if (!file) return null;
  return (
    <Dialog open={shown !== null} onOpenChange={(open) => !open && onShow(null)}>
      <DialogContent
        className="sm:max-w-4xl"
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft") go(-1);
          if (event.key === "ArrowRight") go(1);
        }}
      >
        <DialogHeader className="min-w-0 pr-8">
          <DialogTitle className="truncate" title={file.path}>
            {file.name}
          </DialogTitle>
          <DialogDescription className="tabular-nums">{humanFileSize(file.size)}</DialogDescription>
        </DialogHeader>
        <div className="flex h-[min(65vh,40rem)] min-w-0 items-center justify-center overflow-hidden">
          {looksAs(file) === "picture" ? (
            <Picture key={file.path} file={file} src={href(file)} />
          ) : (
            <Text key={file.path} file={file} src={href(file)} />
          )}
        </div>
        <DialogFooter className="flex-row items-center sm:justify-between">
          <div className="flex items-center gap-1">
            <Button
              variant="outline"
              size="icon"
              className="max-sm:size-11"
              aria-label={t("previous")}
              title={t("previous")}
              disabled={at <= 0}
              onClick={() => go(-1)}
            >
              <ChevronLeft />
            </Button>
            <Button
              variant="outline"
              size="icon"
              className="max-sm:size-11"
              aria-label={t("next")}
              title={t("next")}
              disabled={at === files.length - 1}
              onClick={() => go(1)}
            >
              <ChevronRight />
            </Button>
          </div>
          <Button asChild className="ml-auto max-sm:h-11 sm:ml-0">
            <a href={href(file)} download={file.name}>
              <Download /> {tCommon("download")}
            </a>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function Waiting() {
  const tCommon = useTranslations("common");
  return (
    <Loader2 role="status" className="text-muted-foreground size-6 animate-spin" aria-label={tCommon("loading")} />
  );
}

function Failed() {
  const t = useTranslations("library.archive");
  return (
    <p role="alert" className="text-muted-foreground max-w-sm text-center">
      {t("failed")}
    </p>
  );
}

function Picture({ file, src }: { file: Packed; src: string }) {
  const [state, setState] = useState<"loading" | "here" | "failed">("loading");
  if (state === "failed") return <Failed />;
  return (
    <>
      {state === "loading" ? <Waiting /> : null}
      {/* eslint-disable-next-line @next/next/no-img-element */}
      <img
        src={src}
        alt={file.name}
        hidden={state === "loading"}
        onLoad={() => setState("here")}
        onError={() => setState("failed")}
        className="ring-foreground/10 max-h-full max-w-full rounded-md object-contain ring-1"
      />
    </>
  );
}

function Text({ file, src }: { file: Packed; src: string }) {
  const [text, setText] = useState<string | null | undefined>();
  useEffect(() => {
    const gone = new AbortController();
    const read = async () => {
      const answer = await fetch(src, { signal: gone.signal });
      if (!answer.ok) throw new Error(String(answer.status));
      // `text()` takes everything for UTF-8, also what an older Windows wrote.
      const charset = /charset=([\w-]+)/i.exec(answer.headers.get("content-type") ?? "")?.[1];
      setText(new TextDecoder(charset ?? "utf-8").decode(await answer.arrayBuffer()));
    };
    read().catch(() => gone.signal.aborted || setText(null));
    return () => gone.abort();
  }, [src]);
  if (text === undefined) return <Waiting />;
  if (text === null) return <Failed />;
  return (
    <pre
      tabIndex={0}
      aria-label={file.name}
      className="border-border/60 bg-card text-card-foreground focus-visible:ring-ring h-full w-full overflow-auto rounded-md border p-3 font-mono text-xs leading-relaxed outline-none focus-visible:ring-2"
    >
      {text}
    </pre>
  );
}
