/**
 * Not upstream: choosing, on the upload page, the folder the files go to. Upstream says there
 * where they will land, and only the page's address (`?folder=`) can change it.
 */
import { FolderOpen } from "lucide-react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useTranslations } from "next-intl";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useTransfers } from "@/components/transfers/TransfersProvider";
import { cn } from "@/lib/utils";

export const DEFAULT = "default";
/** What the address calls the files outside any folder. */
export const NONE = "none";

/** Where the files will land, in upstream's words, with the choice beside it. */
export function UploadDestination() {
  const t = useTranslations("upload");
  const { target } = useTransfers();
  const destination = target.isDefault
    ? target.folderName
      ? t("target.folder", { folder: target.folderName })
      : t("target.library")
    : target.folderId
      ? t("target.folder", { folder: target.folderName ?? t("target.thisFolder") })
      : t("target.unsorted");
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <p className="text-muted-foreground flex min-w-0 items-center gap-1.5 text-sm">
        <FolderOpen className="size-4 shrink-0" />
        <span className="min-w-0 truncate">{destination}</span>
      </p>
      <UploadFolder />
    </div>
  );
}

function UploadFolder() {
  const router = useRouter();
  const pathname = usePathname();
  const params = useSearchParams();
  const { target, folders } = useTransfers();
  if (folders.length === 0) return null;

  function choose(next: string) {
    const search = new URLSearchParams(params.toString());
    if (next === DEFAULT) search.delete("folder");
    else search.set("folder", next);
    const query = search.toString();
    router.replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
  }

  return <FolderChoice value={target.isDefault ? DEFAULT : (target.folderId ?? NONE)} onChange={choose} />;
}

/** `value` is `DEFAULT`, `NONE` or the id of a folder. */
export function FolderChoice({
  value,
  onChange,
  className,
}: {
  value: string;
  onChange: (next: string) => void;
  className?: string;
}) {
  const t = useTranslations("sharex.uploads");
  const { folders } = useTransfers();
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className={cn("h-8 max-w-full max-sm:h-11 sm:max-w-64", className)} aria-label={t("folder")}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent align="end" position="popper">
        <SelectItem value={DEFAULT}>{t("folderDefault")}</SelectItem>
        <SelectItem value={NONE}>{t("folderRoot")}</SelectItem>
        {folders.map((folder) => (
          <SelectItem key={folder.id} value={folder.id}>
            <span style={{ paddingLeft: `${(folder.depth ?? 0) * 12}px` }}>{folder.name}</span>
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
