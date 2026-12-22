/**
 * Not upstream: "Undo" on the message that files were moved to the trash. Taking a wrong click
 * back meant finding the files in the trash and restoring them one at a time.
 */
import { useCallback } from "react";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { toast, type ExternalToast } from "sonner";
import { restoreUpload } from "@/app/actions/uploads";

/** The options of that message, for the files that really went there. */
export function useUndoTrash(): (ids: readonly string[]) => ExternalToast {
  const t = useTranslations("library");
  const router = useRouter();
  return useCallback(
    (ids) => ({
      // The usual 4 seconds are gone by the time the mistake is noticed.
      duration: 10_000,
      action: {
        label: t("undo"),
        onClick: () => {
          void Promise.allSettled(ids.map((id) => restoreUpload(id))).then((results) => {
            const back = results.filter((r) => r.status === "fulfilled").length;
            if (back > 0) toast.success(t("restored", { count: back }));
            if (back < ids.length) toast.error(t("couldntRestore", { count: ids.length - back }));
            router.refresh();
          });
        },
      },
    }),
    [router, t],
  );
}
