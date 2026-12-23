/**
 * Not upstream: "Undo" on the message that files were moved. Let go over the wrong folder they
 * had to be looked for there, and moved back one folder at a time to where they had been.
 */
import { useCallback } from "react";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { toast, type ExternalToast } from "sonner";
import { moveFiles, type Shelf } from "./actions";

/** How many are back where they were: a folder of theirs may be gone. */
async function putBack(from: readonly Shelf[]): Promise<number> {
  let back = 0;
  for (const { ids, folderId } of from) {
    back += await moveFiles(ids, folderId).then(
      (answer) => answer.moved,
      () => 0,
    );
  }
  return back;
}

/** The options of that message; `from` is what `moveFiles` answered. */
export function useUndoMove(): (from: readonly Shelf[]) => ExternalToast | undefined {
  const t = useTranslations("library");
  const router = useRouter();
  return useCallback(
    (from) => {
      const count = from.reduce((sum, { ids }) => sum + ids.length, 0);
      if (count === 0) return undefined;
      return {
        // As for the trash: the usual 4 seconds are gone by the time the mistake is noticed.
        duration: 10_000,
        action: {
          label: t("undo"),
          onClick: () => {
            void putBack(from).then((back) => {
              if (back > 0) toast.success(t("movedBack", { count: back }));
              if (back < count) toast.error(t("couldntMoveBack", { count: count - back }));
              router.refresh();
            });
          },
        },
      };
    },
    [router, t],
  );
}
