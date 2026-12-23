"use client";

/**
 * Not upstream: one search over the whole panel: folders, pages with their settings, and files.
 * The search of the file list finds files alone, and only for whoever is on its page. A file opens
 * as it does from the list: the list of what was found, with the details of that one.
 */
import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { useLocale, useTranslations } from "next-intl";
import { Command } from "cmdk";
import { CopyCheck, Folder, Folders, Layers, Loader2, Search, ShieldCheck, Trash2, type LucideIcon } from "lucide-react";
import { toast } from "sonner";
import {
  ACCOUNT_ITEMS,
  CREATE_ITEMS,
  KIND_VIEWS,
  SETTINGS_ITEM,
  type ShellSidebarData,
} from "@/components/app-shell";
import { buildDashboardHref, type FolderTreeNode } from "@/components/dashboard/FolderTree";
import {
  KindIcon,
  buildPublicUrl,
  buildRawUrl,
  canPlayVideo,
  canShowImage,
  kindTint,
} from "@/components/dashboard/media";
import { Thumbnail } from "@/components/dashboard/Thumbnail";
import type { FileItem } from "@/components/dashboard/types";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { config } from "@/lib/config";
import { humanFileSize, relativeTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { findFiles } from "../library/actions";
import { navigate } from "../runtime/navigation";
import { ADMIN_TABS } from "./addresses";
import { isHeld, written } from "./keys";
import { meant, type Place } from "./match";

/** How long after a letter the server is asked: the next one may be on its way. */
const A_PAUSE = 150;
/** How many folders, and how many pages, are shown. */
const MOST = 5;

interface Target extends Place {
  href: string;
  icon: LucideIcon;
}

/** The cards of the settings, by their addresses on that page, and what they are called there. */
const CARDS = {
  account: "profile.account.title",
  storage: "profile.storage.title",
  duplicates: "profile.duplicates.title",
  tag: "profile.tag.title",
  naming: "profile.naming.title",
  domain: "profile.domain.title",
  folder: "profile.uploadFolder.title",
  avatar: "profile.avatar.title",
  appearance: "profile.appearance",
  background: "profile.background.title",
  security: "profile.security.title",
  metadata: "stripMetadata.settings.title",
  encryption: "encryption.settings.title",
  sessions: "profile.sessions.title",
};

interface Shell {
  sidebar?: ShellSidebarData;
  isAdmin: boolean;
  userCode: string;
}

export default function Finder({
  open,
  onOpenChange,
  ...shell
}: Shell & { open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useTranslations("library.finder");
  // It was opened by a key: the window knows of nothing to give the focus back to.
  const before = useRef<Element | null>(null);
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="top-[10dvh] translate-y-0 gap-0 overflow-hidden p-0 max-sm:top-2 sm:max-w-xl"
        onOpenAutoFocus={() => {
          before.current = document.activeElement;
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          if (before.current instanceof HTMLElement) before.current.focus();
        }}
      >
        <DialogTitle className="sr-only">{t("title")}</DialogTitle>
        <DialogDescription className="sr-only">{t("placeholder")}</DialogDescription>
        <Finding {...shell} onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

/** Every page, and every card and tab with an address. */
function usePages({ sidebar, isAdmin }: Shell): Target[] {
  const t = useTranslations();
  const params = useSearchParams();
  const words = (of: string) => (t.has(`library.finder.words.${of}`) ? t(`library.finder.words.${of}`) : "");
  const item = ({ href, labelKey, icon }: (typeof CREATE_ITEMS)[number]): Target => ({
    name: t(`nav.${labelKey}`),
    words: words(`pages.${labelKey}`),
    href,
    icon,
  });
  const settings = item(SETTINGS_ITEM);
  const admin = item({ href: "/dashboard/admin", labelKey: "admin", icon: ShieldCheck });
  const cards = Object.entries(CARDS).filter(([id]) => id !== "domain" || config.appDomains.length > 1);
  return [
    item({ href: "/dashboard/folders", labelKey: "folders", icon: Folders }),
    item({ href: buildDashboardHref(params, { all: "1" }), labelKey: "files", icon: Layers }),
    item({ href: "/dashboard/duplicates", labelKey: "duplicates", icon: CopyCheck }),
    item({ href: "/dashboard/trash", labelKey: "trash", icon: Trash2 }),
    ...CREATE_ITEMS.map(item),
    ...ACCOUNT_ITEMS.map(item),
    settings,
    ...(isAdmin ? [admin] : []),
    // Those below are shown to whoever types their names.
    ...KIND_VIEWS.filter(({ kind }) => sidebar?.counts[kind]).map(({ kind, icon }) => ({
      name: t(`nav.kind.${kind}`),
      under: t("nav.library"),
      href: buildDashboardHref(params, { all: "1", kind }),
      icon,
    })),
    ...cards.map(([id, name]) => ({
      ...settings,
      name: t(name),
      under: settings.name,
      words: words(`cards.${id}`),
      href: `${settings.href}#${id}`,
    })),
    ...(isAdmin ? ADMIN_TABS : []).map((tab) => ({
      ...admin,
      name: t(`admin.tabs.${tab}`),
      under: admin.name,
      words: words(`tabs.${tab}`),
      href: `${admin.href}#${tab}`,
    })),
  ];
}

const ROW =
  "group/row data-[selected=true]:bg-accent data-[selected=true]:text-accent-foreground flex cursor-default " +
  "items-center gap-3 rounded-lg px-3 py-2 text-sm outline-none select-none max-sm:min-h-11";
/** Beside a name. On the chosen row in its colour: in some skins that row is a strong one. */
const QUIET = "text-muted-foreground group-data-[selected=true]/row:text-accent-foreground";
const GROUP =
  "[&_[cmdk-group-heading]]:text-muted-foreground [&_[cmdk-group-heading]]:px-3 [&_[cmdk-group-heading]]:pt-3 " +
  "[&_[cmdk-group-heading]]:pb-1 [&_[cmdk-group-heading]]:text-xs [&_[cmdk-group-heading]]:font-medium";
const NOTE = "text-muted-foreground px-3 py-6 text-center text-sm";

interface Found {
  asked: string;
  total: number;
  /** `null`: the server did not say. */
  items: FileItem[] | null;
  linkBase?: string;
  copyRaw?: boolean;
}

function Finding({ onDone, ...shell }: Shell & { onDone: () => void }) {
  const t = useTranslations("library.finder");
  const said = useTranslations("files.toast");
  const params = useSearchParams();
  const pages = usePages(shell);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<Found | null>(null);
  const asked = query.trim();

  useEffect(() => {
    if (!asked) return setFound(null);
    let late = false;
    const ask = setTimeout(() => {
      findFiles(asked).then(
        (answer) => late || setFound({ ...answer, asked }),
        () => late || setFound({ asked, total: 0, items: null }),
      );
    }, A_PAUSE);
    return () => {
      late = true;
      clearTimeout(ask);
    };
  }, [asked]);

  const tree = shell.sidebar?.folders;
  const folders = useMemo(() => {
    const below = (nodes: FolderTreeNode[], under: string): Target[] =>
      nodes.flatMap(({ id, name, children }) => [
        { name, under, icon: Folder, href: buildDashboardHref(params, { folder: id }) },
        ...below(children, under ? `${under} / ${name}` : name),
      ]);
    return below(tree ?? [], "");
  }, [tree, params]);

  const waits = asked !== "" && found?.asked !== asked;
  // What was found for the letters before stays until there is an answer, as they are typed on.
  const files = found?.items ?? [];
  const view = params.get("view");
  const list = `/dashboard?${new URLSearchParams({ all: "1", search: found?.asked ?? "", ...(view ? { view } : {}) })}`;
  const inFolders = meant(folders, asked, MOST);
  const inPages = asked ? meant(pages, asked, MOST) : pages.filter((page) => !page.under);
  const go = (href: string) => {
    onDone();
    navigate(href);
  };
  /** ⌘ or Ctrl with Enter copies the link of the chosen file, as its tile does. */
  const copy = async (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "Enter" || !isHeld(event)) return;
    event.preventDefault();
    const chosen = event.currentTarget.querySelector('[cmdk-item][data-selected="true"]')?.getAttribute("data-value");
    const file = files.find((item) => item.id === chosen);
    if (!file) return;
    const link = found?.copyRaw ? buildRawUrl : buildPublicUrl;
    try {
      await navigator.clipboard.writeText(
        link(found?.linkBase ?? window.location.origin, shell.userCode, file.code, file.ext),
      );
      toast.success(said("linkCopied"));
      onDone();
    } catch {
      toast.error(said("couldntCopy"));
    }
  };
  const place = ({ name, under, href, icon: Icon }: Target) => (
    <Command.Item key={href} value={href} onSelect={() => go(href)} className={ROW}>
      <Icon className={cn(QUIET, "size-4 shrink-0")} />
      <span className="min-w-0 flex-1 truncate">{name}</span>
      {under ? <span className={cn(QUIET, "max-w-[45%] shrink-0 truncate text-xs")}>{under}</span> : null}
    </Command.Item>
  );

  return (
    <Command shouldFilter={false} loop vimBindings={false} label={t("title")} onKeyDown={copy}>
      <div className="border-foreground/10 flex items-center gap-3 border-b pr-12 pl-5">
        {waits ? (
          <Loader2 className="text-muted-foreground size-4 shrink-0 animate-spin" />
        ) : (
          <Search className="text-muted-foreground size-4 shrink-0" />
        )}
        <Command.Input
          value={query}
          onValueChange={setQuery}
          placeholder={t("placeholder")}
          className="placeholder:text-muted-foreground h-12 w-full min-w-0 bg-transparent text-base outline-none sm:text-sm"
        />
      </div>
      <Command.List className="max-h-[min(30rem,70dvh)] overflow-y-auto overscroll-contain p-2">
        {inFolders.length ? (
          <Command.Group heading={t("folders")} className={GROUP}>
            {inFolders.map(place)}
          </Command.Group>
        ) : null}
        {inPages.length ? (
          <Command.Group heading={t("pages")} className={GROUP}>
            {inPages.map(place)}
          </Command.Group>
        ) : null}
        {files.length ? (
          <Command.Group heading={t("files")} className={GROUP}>
            {files.map((item) => (
              <FileRow
                key={item.id}
                item={item}
                userCode={shell.userCode}
                onSelect={() => go(`${list}#${item.code}`)}
              />
            ))}
            {found!.total > files.length ? (
              <Command.Item value="all" onSelect={() => go(list)} className={cn(ROW, QUIET)}>
                <Layers className="size-4 shrink-0" />
                {t("all", { count: found!.total })}
              </Command.Item>
            ) : null}
          </Command.Group>
        ) : null}
        {found && !waits && !found.items ? (
          <p role="alert" className={NOTE}>
            {t("failed")}
          </p>
        ) : null}
        {found?.items && !waits && !files.length && !inFolders.length && !inPages.length ? (
          <p role="status" className={NOTE}>
            {t("nothing")}
          </p>
        ) : null}
      </Command.List>
    </Command>
  );
}

function FileRow({ item, userCode, onSelect }: { item: FileItem; userCode: string; onSelect: () => void }) {
  const t = useTranslations("library.finder");
  const locale = useLocale();
  const mark = (
    <span className={cn("grid size-9 place-items-center", kindTint(item.kind))}>
      <KindIcon kind={item.kind} mime={item.mimeType} className="size-4" />
    </span>
  );
  const pictured = canShowImage(item.mimeType, item.ext) || canPlayVideo(item.mimeType, item.ext);
  const about = [item.folderName, humanFileSize(item.size), relativeTime(item.createdAt, locale)];
  return (
    <Command.Item value={item.id} onSelect={onSelect} className={ROW}>
      <span className="shrink-0 overflow-hidden rounded-md">
        {pictured ? (
          <Thumbnail
            src={`${buildRawUrl("", userCode, item.code, item.ext)}?w=120&h=120`}
            alt=""
            blurhash={item.blurhash}
            className="size-9"
            fallback={mark}
          />
        ) : (
          mark
        )}
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate">{item.filename}</span>
        <span className={cn(QUIET, "block truncate text-xs")}>{about.filter(Boolean).join(" · ")}</span>
      </span>
      <span
        aria-hidden
        className={cn(QUIET, "hidden shrink-0 text-xs sm:group-data-[selected=true]/row:block")}
      >
        <kbd className="font-sans font-medium">{written("↵")}</kbd> {t("copyLink")}
      </span>
    </Command.Item>
  );
}
