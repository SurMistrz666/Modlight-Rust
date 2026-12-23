"use client";

/**
 * Not upstream: a link as a QR code. The way from the computer to a phone, or onto a poster,
 * was to type the address.
 */
import { useMemo } from "react";
import { useTranslations } from "next-intl";
import { Copy, Download } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { makeQr, qrToSvg, type QrMatrix } from "@/components/profile/qr";

/** The empty edge a reader needs, in squares. */
const EDGE = 4;

/** The code of a text, or null for one it does not take (over 213 bytes). */
function codeOf(text: string): QrMatrix | null {
  try {
    return makeQr(text);
  } catch {
    return null;
  }
}

/** The code as a picture, every square as many pixels: a stretched one is read badly. */
function drawn({ size, modules }: QrMatrix): HTMLCanvasElement | null {
  const square = Math.max(1, Math.round(1024 / (size + 2 * EDGE)));
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = (size + 2 * EDGE) * square;
  const ink = canvas.getContext("2d");
  if (!ink) return null;
  ink.fillStyle = "#ffffff";
  ink.fillRect(0, 0, canvas.width, canvas.height);
  ink.fillStyle = "#000000";
  modules.forEach((row, y) =>
    row.forEach((dark, x) => dark && ink.fillRect((x + EDGE) * square, (y + EDGE) * square, square, square)),
  );
  return canvas;
}

export function QrDialog({
  url,
  name,
  open,
  onOpenChange,
}: {
  url: string;
  /** What the link leads to: the title of the window and the name of the picture. */
  name: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useTranslations("library.qr");
  const code = useMemo(() => (open ? codeOf(url) : null), [open, url]);

  async function copy() {
    try {
      await navigator.clipboard.writeText(url);
      toast.success(t("copied"));
    } catch {
      toast.error(t("notCopied"));
    }
  }

  function save() {
    const picture = code && drawn(code);
    picture?.toBlob((blob) => {
      if (!blob) return;
      const link = document.createElement("a");
      link.href = URL.createObjectURL(blob);
      link.download = `${name.replace(/[\\/:*?"<>|]+/g, " ").trim() || "link"} - QR.png`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
    }, "image/png");
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader className="min-w-0 pr-8">
          <DialogTitle className="truncate" title={name}>
            {name}
          </DialogTitle>
          <DialogDescription>{t("hint")}</DialogDescription>
        </DialogHeader>
        {code ? (
          // Dark on white in every theme: many readers know nothing else.
          <div
            role="img"
            aria-label={t("label", { url })}
            className="mx-auto w-full max-w-72 overflow-hidden rounded-lg bg-white p-1"
            dangerouslySetInnerHTML={{ __html: qrToSvg(code, { fg: "#000000", bg: "#ffffff" }) }}
          />
        ) : open ? (
          <p role="alert" className="text-muted-foreground py-6 text-center">
            {t("tooLong")}
          </p>
        ) : null}
        <p className="text-muted-foreground text-center font-mono text-xs break-all">{url}</p>
        <DialogFooter>
          <Button type="button" variant="outline" className="max-sm:h-11" onClick={copy}>
            <Copy /> {t("copy")}
          </Button>
          <Button type="button" className="max-sm:h-11" onClick={save} disabled={!code}>
            <Download /> {t("save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
