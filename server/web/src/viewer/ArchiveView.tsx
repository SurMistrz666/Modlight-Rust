"use client";

/**
 * Not upstream, whose page of an archive says its name and its size: the files in a ZIP, as
 * folders to open and close. The server reads the archive's own list
 * (server/src/media/archive_list.rs); nothing is unpacked, so there is nothing to click but
 * the folders.
 */
import { useMemo } from "react";
import { useLocale, useTranslations } from "next-intl";
import {
  ChevronRight,
  File as FileIcon,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileSpreadsheet,
  FileText,
  FileVideo,
  Folder,
  Lock,
} from "lucide-react";
import { humanFileSize } from "@/lib/format";
import { mimeToIcon } from "@/lib/media/mime";

/** `ArchiveList` in server/src/media/archive_list.rs. */
export interface ArchiveList {
  files: { path: string; size: number }[];
  /** How many there are; the list may be shorter. */
  count: number;
  /** All of them unpacked; null when the archive was too large to be read to the end. */
  size: number | null;
  locked: boolean;
}

interface Tree {
  folders: Map<string, Tree>;
  files: { name: string; size: number }[];
  /** With those of the folders in it. */
  count: number;
  size: number;
}

/** Up to so many files every folder is open at once. */
const ALL_OPEN = 60;
/** Folders below this one are shown as one, or an archive made for it could nest thousands. */
const DEEPEST = 20;

const ICONS: Record<string, React.ComponentType<{ className?: string }>> = {
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileSpreadsheet,
  FileText,
  FileVideo,
};

const empty = (): Tree => ({ folders: new Map(), files: [], count: 0, size: 0 });

export function treeOf(files: ArchiveList["files"]): Tree {
  const root = empty();
  for (const { path, size } of files) {
    const names = path.split("/").filter((name) => name && name !== ".");
    const name = names.pop() ?? path;
    if (names.length > DEEPEST) names.push(names.splice(DEEPEST - 1).join("/"));
    let at = root;
    const pass = (tree: Tree) => {
      tree.count += 1;
      tree.size += size;
    };
    pass(at);
    for (const folder of names) {
      let next = at.folders.get(folder);
      if (!next) at.folders.set(folder, (next = empty()));
      pass((at = next));
    }
    at.files.push({ name, size });
  }
  return root;
}

export function ArchiveView({ archive, filename }: { archive: ArchiveList; filename: string }) {
  const t = useTranslations("library.archive");
  const locale = useLocale();
  const tree = useMemo(() => treeOf(archive.files), [archive]);
  const sorted = useMemo(() => {
    const { compare } = new Intl.Collator(locale, { numeric: true });
    return <T,>(items: T[], name: (item: T) => string) =>
      [...items].sort((a, b) => compare(name(a), name(b)));
  }, [locale]);

  const level = (at: Tree, open: boolean) => (
    <ul className="min-w-0">
      {sorted([...at.folders], ([name]) => name).map(([name, folder]) => (
        <li key={name}>
          <details className="group/folder" open={open || (at.folders.size === 1 && !at.files.length)}>
            <summary className="hover:bg-accent/60 focus-visible:ring-ring flex cursor-pointer list-none items-center gap-2 rounded-md px-2 py-1.5 outline-none focus-visible:ring-2 [&::-webkit-details-marker]:hidden">
              <ChevronRight
                className="text-muted-foreground size-3.5 shrink-0 transition-transform group-open/folder:rotate-90"
                aria-hidden
              />
              <Folder className="text-primary size-4 shrink-0" aria-hidden />
              <span className="truncate" title={name}>
                {name}
              </span>
              <span className="text-muted-foreground ml-auto shrink-0 pl-3 text-xs tabular-nums">
                {t("files", { count: folder.count })} · {humanFileSize(folder.size)}
              </span>
            </summary>
            <div className="border-border/60 ml-[0.9rem] border-l pl-2">{level(folder, open)}</div>
          </details>
        </li>
      ))}
      {sorted(at.files, (file) => file.name).map((file, i) => {
        const Icon = ICONS[mimeToIcon(null, file.name.split(".").slice(1).pop())] ?? FileIcon;
        return (
          // An archive can hold two files of one name.
          <li key={`${file.name}/${i}`} className="flex items-center gap-2 px-2 py-1.5 pl-[1.85rem]">
            <Icon className="text-muted-foreground size-4 shrink-0" aria-hidden />
            <span className="truncate" title={file.name}>
              {file.name}
            </span>
            <span className="text-muted-foreground ml-auto shrink-0 pl-3 text-xs tabular-nums">
              {humanFileSize(file.size)}
            </span>
          </li>
        );
      })}
    </ul>
  );

  return (
    <div className="mx-auto flex h-full w-full max-w-3xl min-h-0 flex-col gap-2">
      <div className="flex min-h-9 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
        <h2 className="flex min-w-0 items-center gap-2 font-medium">
          <FileArchive className="text-primary size-4 shrink-0" aria-hidden />
          {t("title")}
        </h2>
        <p className="text-muted-foreground text-xs tabular-nums">
          {archive.size === null
            ? t("items", { count: archive.count })
            : `${t("files", { count: archive.count })} · ${t("unpacked", { size: humanFileSize(archive.size) })}`}
        </p>
        {archive.locked ? (
          <p className="text-muted-foreground inline-flex items-center gap-1 text-xs">
            <Lock className="size-3.5 shrink-0" aria-hidden />
            {t("locked")}
          </p>
        ) : null}
      </div>
      <div
        role="region"
        aria-label={`${t("title")}: ${filename}`}
        tabIndex={0}
        className="border-border/60 bg-card focus-visible:ring-ring min-h-0 flex-1 overflow-auto rounded-xl border p-2 text-sm outline-none focus-visible:ring-2"
      >
        {archive.count === 0 ? (
          <p className="text-muted-foreground px-2 py-1.5">{t("empty")}</p>
        ) : (
          level(tree, archive.files.length <= ALL_OPEN)
        )}
        {archive.count > archive.files.length ? (
          <p className="text-muted-foreground border-border/60 mt-2 border-t px-2 pt-2 text-xs">
            {t("first", { count: archive.files.length })}
          </p>
        ) : null}
      </div>
    </div>
  );
}
