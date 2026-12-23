"use client";

/**
 * Not upstream: files of the library as one ZIP (`GET /api/uploads/zip`,
 * server/src/routes/api/uploads_zip.rs). Upstream downloads a selection file by file:
 * browsers ask whether the page may, or take the first file and no more. And a folder
 * could be downloaded whole only after it was made public.
 */
import { useCallback } from "react";
import { useTranslations } from "next-intl";
import { toast } from "sonner";

/** Some files, a folder with all beneath it, or everything. */
export type ZipOf = { ids: readonly string[] } | { folder: string } | "library";

/** An id in 22 characters, not 36: a page of 120 files fits an address any proxy takes. */
export function shortId(uuid: string): string {
  const bytes = uuid.replaceAll("-", "").match(/../g) ?? [];
  const text = btoa(String.fromCharCode(...bytes.map((pair) => parseInt(pair, 16))));
  return text.replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

export function zipUrl(what: ZipOf): string {
  if (what === "library") return "/api/uploads/zip";
  if ("folder" in what) return `/api/uploads/zip?folder=${what.folder}`;
  return `/api/uploads/zip?ids=${what.ids.map(shortId).join(",")}`;
}

export function useZipDownload(): (what: ZipOf) => Promise<void> {
  const t = useTranslations("library");
  return useCallback(
    async (what) => {
      const url = zipUrl(what);
      // Asked first: a download that is refused says nothing on the page.
      const status = await fetch(url, { method: "HEAD" }).then(
        (answer) => answer.status,
        () => 0,
      );
      if (status !== 200) {
        toast.error(t(status === 404 ? "zipNothing" : status === 423 ? "zipLocked" : "zipFailed"));
        return;
      }
      const a = document.createElement("a");
      a.href = url;
      a.download = "";
      a.rel = "noopener";
      document.body.appendChild(a);
      a.click();
      a.remove();
      toast.success(t("zipStarted"));
    },
    [t],
  );
}
