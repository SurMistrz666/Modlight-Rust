/**
 * Mounted once in the panel's layout. Says that encrypted uploads are finished when
 * that happens while their uploader is not on the screen (another page, or the other
 * tab of its own): their links exist only there, and they are the only way to open the
 * files.
 */
import { useEffect, useLayoutEffect, useRef } from "react";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { toast } from "sonner";
import { askForEncryptedUploads, encryptedUploadsBelongTo, useEncryptedUploads } from "./store";

const UPLOADER = "/dashboard/upload";

export function EncryptedUploadsWatch({ account }: { account: string }) {
  const t = useTranslations("upload.encrypted.results");
  const tNav = useTranslations("nav");
  const router = useRouter();
  const { links, busy, shown } = useEncryptedUploads();
  const told = useRef(links.length);

  // Before anything is painted: a page of the account that was here before.
  useLayoutEffect(() => encryptedUploadsBelongTo(account), [account]);

  useEffect(() => {
    const count = links.length - told.current;
    if (busy) return;
    told.current = links.length;
    if (count <= 0 || shown) return;
    toast.success(t("title", { count }), {
      description: t("warning"),
      duration: Infinity,
      action: {
        label: tNav("upload"),
        onClick: () => {
          askForEncryptedUploads();
          router.push(UPLOADER);
        },
      },
    });
  }, [busy, links.length, shown, router, t, tNav]);

  return null;
}
