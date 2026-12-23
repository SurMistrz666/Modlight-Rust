"use client";

/**
 * Not upstream: files made public or private with `publishFiles` (src/library/actions.ts).
 * Upstream's entries say "Make private" and call `togglePublish`: a file that another tab or
 * the app had hidden since the page was read became public.
 */
import { useCallback } from "react";
import { useTranslations } from "next-intl";
import { toast } from "sonner";
import { publishFiles } from "./actions";

/** One file. Throws when the server did not reach it. */
export async function publishFile(id: string, published: boolean): Promise<void> {
  const done = await publishFiles([id], published);
  if (done.length === 0) throw new Error("Not found");
}

/** A selection in one request, and what the page says of it: for its bar and its menu. */
export function usePublishFiles(): (ids: string[], published: boolean) => Promise<void> {
  const t = useTranslations("files");
  return useCallback(
    async (ids, published) => {
      const done = await publishFiles(ids, published).catch(() => []);
      const failed = ids.length - done.length;
      if (done.length > 0) {
        toast.success(t(published ? "bulk.published" : "bulk.unpublished", { count: done.length }));
      }
      if (failed > 0) toast.error(t("bulk.couldntUpdate", { count: failed }));
    },
    [t],
  );
}
