// Port of upstream components/links/LinkManager.tsx, verbatim except for the deviations below.
// @upstream components/links/LinkManager.tsx
// Fixes (2026-12-23):
// - on a phone the address of a link is shown without its host. The row has room for some
//   twenty characters there, all of them the host name, so every link in the list looked the
//   same. The buttons are below it there, not beside it;
// - "Święta" as an own address is `swieta` (was: `wi-ta`), as the server has it (src/ids.rs);
// - on a domain of the links' own the list and the preview show the address a new link is
//   copied with (https://s.example.com/name); they had `/s/` in it, which works as well;
// - a password of spaces only is refused. It made a link without one;
// - a destination is shown as it reads: an article about "Święta" was `%C5%9Awi%C4%99ta`;
// - the prefix of an own address is shown whole.
// Not upstream: a page of links at a time, with a search, a filter and an order
// (src/links/LinksToolbar.tsx), links that can be changed (src/links/EditLinkDialog.tsx)
// or shown as a QR code (src/library/QrDialog.tsx), and those that have expired deleted
// together, after a second press.
"use client";

import { useState, useTransition } from "react";
import { usePathname, useRouter } from "next/navigation";
import {
  Link2,
  Plus,
  Trash2,
  Copy,
  Check,
  ExternalLink,
  Clock3,
  MousePointerClick,
  CalendarClock,
  Sparkles,
  Wand2,
  Lock,
  Pencil,
  QrCode,
  SearchX,
} from "lucide-react";
import { toast } from "sonner";
import { useLocale, useTranslations } from "next-intl";
import { relativeTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { createShortLink, deleteShortLink } from "@/app/actions/shortlinks";
import { Pagination, DEFAULT_PER_PAGE } from "@/components/dashboard/Pagination";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { QrDialog } from "../../../library/QrDialog";
import { deleteExpiredShortLinks } from "../../../links/actions";
import { EditLinkDialog } from "../../../links/EditLinkDialog";
import { LinksToolbar } from "../../../links/LinksToolbar";
import type { LinkResult, LinkShow, LinkSort, LinkView } from "../../../links/types";

interface LinkManagerProps {
  /** One page of them. */
  links: LinkView[];
  result: LinkResult;
  search: string;
  show: LinkShow;
  sort: LinkSort;
  appUrl: string;
  /**
   * Base the shortener is published under (SHORTLINK_URL, e.g. https://s.example.com).
   * Falls back to appUrl — the same app answers on both hosts, so an older link
   * built on APP_URL keeps resolving either way.
   */
  shortBase?: string;
  /** Owner's tag, used as the /s/{userCode}/ prefix. */
  userCode?: string | null;
  /** May this account create links at the root of the shortener domain? */
  canUseRoot?: boolean;
}

const EXPIRY_OPTIONS = [
  { value: "0", labelKey: "neverExpires" },
  { value: "1", labelKey: "expiry1Day" },
  { value: "7", labelKey: "expiry7Days" },
  { value: "30", labelKey: "expiry30Days" },
  { value: "90", labelKey: "expiry90Days" },
  { value: "365", labelKey: "expiry1Year" },
];

/** The buttons of a link on a phone: as high as what is pressed there is elsewhere. */
const FINGER = "max-sm:size-11";

/** Strip protocol/trailing slash for a compact target preview. */
function prettyTarget(url: string): string {
  let readable = url;
  try {
    readable = decodeURI(url);
  } catch {
    // Not UTF-8 behind the percent signs: shown as it is.
  }
  return readable.replace(/^https?:\/\//i, "").replace(/\/+$/, "");
}

/** The address of a short link in two parts: its host, and what follows it. */
function parts(url: string): { host: string; path: string } {
  const { host, pathname } = new URL(url);
  return { host, path: pathname };
}

/** Letters without an accent to take off (src/naming.rs, `transliterate`). */
const PLAIN: Record<string, string> = { ł: "l", đ: "d", ð: "d", ø: "o", æ: "ae", œ: "oe", ß: "ss", þ: "th" };

/**
 * Mirrors `slugify()` in lib/ids.ts so the preview matches what the server will
 * actually store. That module pulls in node:crypto and cannot be imported here.
 */
function slugPreview(input: string): string {
  return input
    .toLowerCase()
    .replace(/[łđðøæœßþ]/g, (c) => PLAIN[c])
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function isExpired(expiresAt: string | null): boolean {
  return expiresAt != null && new Date(expiresAt).getTime() <= Date.now();
}

function CopyButton({
  value,
  size = "icon-sm",
  variant = "outline",
  label,
  className,
}: {
  value: string;
  size?: "sm" | "default" | "xs" | "icon-sm";
  variant?: "outline" | "default" | "ghost" | "secondary";
  label?: string;
  className?: string;
}) {
  const t = useTranslations("links");
  const tCommon = useTranslations("common");
  const [copied, setCopied] = useState(false);
  const isIcon = size === "icon-sm";

  async function copy() {
    try {
      await navigator.clipboard.writeText(value);
      setCopied(true);
      toast.success(t("shortLinkCopied"));
      setTimeout(() => setCopied(false), 1600);
    } catch {
      toast.error(t("clipboardError"));
    }
  }

  return (
    <Button
      type="button"
      variant={variant}
      size={size}
      className={className}
      onClick={copy}
      aria-label={t("copyShortLink")}
      title={t("copyShortLink")}
    >
      {copied ? <Check className="text-emerald-500" /> : <Copy />}
      {!isIcon && (copied ? tCommon("copied") : (label ?? tCommon("copy")))}
    </Button>
  );
}

export function LinkManager({
  links,
  result,
  search,
  show,
  sort,
  appUrl,
  shortBase,
  userCode = null,
  canUseRoot = false,
}: LinkManagerProps) {
  const t = useTranslations("links");
  const tCommon = useTranslations("common");
  const tOwn = useTranslations("library.links");
  const tLibrary = useTranslations("library");
  const router = useRouter();
  const pathname = usePathname();
  const filtering = Boolean(search || show);
  // relativeTime formats through Intl, so it has to be told whose language
  // this is; without it a Polish reader gets English ages.
  const locale = useLocale();
  const [target, setTarget] = useState("");
  const [customCode, setCustomCode] = useState("");
  const [password, setPassword] = useState("");
  const [expiry, setExpiry] = useState("0");
  // Namespacing is the default: it is what keeps one user's "test" from
  // blocking everyone else's.
  const [useUserCode, setUseUserCode] = useState(true);
  const [creating, startCreate] = useTransition();
  const [deletePending, startDelete] = useTransition();
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [confirmId, setConfirmId] = useState<string | null>(null);

  const [removePending, startRemove] = useTransition();
  const [confirmExpired, setConfirmExpired] = useState(false);
  const [editing, setEditing] = useState<{ link: LinkView; open: boolean } | null>(null);
  const [coded, setCoded] = useState<{ link: LinkView; open: boolean } | null>(null);

  const base = shortBase || appUrl;
  const root = base === appUrl ? "/s/" : "/";

  // Without a tag there is nothing to prefix with, so the choice disappears.
  const prefixAvailable = Boolean(userCode);
  const prefixed = prefixAvailable && useUserCode;
  const codePrefix = prefixed ? `${root}${userCode}/` : root;
  const previewCode = customCode.trim() ? slugPreview(customCode) : t("codePlaceholderPreview");
  const previewUrl = `${base}${codePrefix}${previewCode}`;

  function handleCreate() {
    const trimmed = target.trim();
    if (!trimmed) {
      toast.error(t("enterUrl"));
      return;
    }
    if (password && !password.trim()) {
      toast.error(t("issue.invalid-password"));
      return;
    }
    const days = Number(expiry);
    startCreate(async () => {
      try {
        const made = await createShortLink({
          target: trimmed,
          customCode: customCode.trim() || undefined,
          expiresInDays: days > 0 ? days : null,
          password: password.trim() || undefined,
          useUserCode: prefixed,
        });
        if (!made.ok) {
          toast.error(t(`issue.${made.reason}`));
          return;
        }
        try {
          await navigator.clipboard.writeText(made.url);
          toast.success(t("createdAndCopied"));
        } catch {
          toast.success(t("created"));
        }
        setTarget("");
        setCustomCode("");
        setPassword("");
        setExpiry("0");
        // The new link is at the top of the first page, unless something else was asked for.
        if (filtering || sort !== "newest" || result.page > 1) router.push(pathname, { scroll: false });
        else router.refresh();
      } catch {
        toast.error(t("createError"));
      }
    });
  }

  function handleRemoveExpired() {
    startRemove(async () => {
      try {
        const removed = await deleteExpiredShortLinks();
        toast.success(tOwn("expiredRemoved", { count: removed }));
        setConfirmExpired(false);
        router.refresh();
      } catch {
        toast.error(t("deleteError"));
      }
    });
  }

  function handleDelete(id: string) {
    setDeletingId(id);
    startDelete(async () => {
      try {
        await deleteShortLink(id);
        toast.success(t("deleted"));
        setConfirmId(null);
        router.refresh();
      } catch {
        toast.error(t("deleteError"));
      } finally {
        setDeletingId(null);
      }
    });
  }

  return (
    <div className="space-y-6">
      {/* Create */}
      <Card>
        <CardHeader className="border-b">
          <div className="space-y-1">
            <CardTitle className="flex items-center gap-2">
              <Wand2 className="text-primary size-4" />
              {t("shortenUrl")}
            </CardTitle>
            <CardDescription>
              {t("shortenDescription")}
            </CardDescription>
          </div>
        </CardHeader>

        <CardContent className="space-y-4 pt-5">
          <div className="space-y-2">
            <Label htmlFor="link-target">{t("destinationUrl")}</Label>
            <Input
              id="link-target"
              type="url"
              inputMode="url"
              value={target}
              onChange={(e) => setTarget(e.target.value)}
              placeholder={t("destinationPlaceholder")}
              autoComplete="off"
              onKeyDown={(e) => {
                if (e.key === "Enter" && !creating) handleCreate();
              }}
            />
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-2">
              <Label htmlFor="link-code">
                {t("customCode")}{" "}
                <span className="text-muted-foreground font-normal">{t("optional")}</span>
              </Label>
              <div className="flex items-stretch">
                <span className="border-input bg-muted text-muted-foreground inline-flex max-w-[45%] shrink-0 items-center truncate rounded-l-lg border border-r-0 px-2.5 font-mono text-xs">
                  {codePrefix}
                </span>
                <Input
                  id="link-code"
                  value={customCode}
                  onChange={(e) => setCustomCode(e.target.value)}
                  placeholder={t("customCodePlaceholder")}
                  autoComplete="off"
                  maxLength={64}
                  className="rounded-l-none"
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !creating) handleCreate();
                  }}
                />
              </div>
            </div>

            <div className="space-y-2">
              <Label htmlFor="link-expiry">{t("expiry")}</Label>
              <Select value={expiry} onValueChange={setExpiry}>
                <SelectTrigger id="link-expiry" className="w-full" size="default">
                  <CalendarClock className="text-muted-foreground size-4" />
                  <SelectValue placeholder={t("neverExpires")} />
                </SelectTrigger>
                <SelectContent>
                  {EXPIRY_OPTIONS.map((o) => (
                    <SelectItem key={o.value} value={o.value}>
                      {t(o.labelKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>

          <div className="space-y-2">
            <Label htmlFor="link-password">
              {t("password")}{" "}
              <span className="text-muted-foreground font-normal">{t("optional")}</span>
            </Label>
            <div className="relative">
              <Lock className="text-muted-foreground pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2" />
              <Input
                id="link-password"
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={t("passwordPlaceholder")}
                autoComplete="new-password"
                className="pl-9"
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !creating) handleCreate();
                }}
              />
            </div>
            <p className="text-muted-foreground text-xs">
              {t("passwordHelper")}
            </p>
          </div>

          {prefixAvailable && (
            <div className="space-y-2">
              <div className="flex items-start gap-2.5">
                <Checkbox
                  id="link-prefix"
                  checked={useUserCode}
                  onCheckedChange={(v) => setUseUserCode(v === true)}
                  disabled={!canUseRoot}
                  aria-describedby="link-prefix-help"
                />
                <div className="space-y-0.5">
                  <Label htmlFor="link-prefix" className="cursor-pointer">
                    {t("useUserCode")}
                  </Label>
                  <p id="link-prefix-help" className="text-muted-foreground text-xs leading-relaxed">
                    {canUseRoot ? t("useUserCodeHelp") : t("useUserCodeLocked")}
                  </p>
                </div>
              </div>
            </div>
          )}

          {/* What the finished link will look like. */}
          <div className="bg-muted/40 ring-foreground/10 space-y-1 rounded-lg px-3 py-2.5 ring-1">
            <p className="text-muted-foreground text-xs font-medium">{t("previewLabel")}</p>
            <p className="text-foreground font-mono text-xs break-all">{previewUrl}</p>
          </div>

          <div className="flex justify-end">
            <Button onClick={handleCreate} disabled={creating}>
              <Plus />
              {creating ? t("creating") : t("createShortLink")}
            </Button>
          </div>
        </CardContent>
      </Card>

      {/* List */}
      <Card>
        <CardHeader className="border-b">
          <div className="flex items-center justify-between gap-4">
            <CardTitle className="flex items-center gap-2">
              <Link2 className="text-primary size-4" />
              {t("yourLinks")}
            </CardTitle>
            {result.all > 0 && (
              <Badge variant="secondary">{result.all}</Badge>
            )}
          </div>
        </CardHeader>

        <CardContent className="px-0 pb-0">
          {/* A handful of links is seen at a glance. */}
          {result.all > 5 || filtering ? <LinksToolbar search={search} show={show} sort={sort} /> : null}
          {result.expired > 0 && (show === "expired" || !filtering) ? (
            <div className="flex flex-wrap items-center justify-end gap-x-3 gap-y-2 border-b px-4 py-2.5 sm:px-6">
              {confirmExpired ? (
                <p className="text-muted-foreground flex-1 text-xs max-sm:basis-full" role="status">
                  {tOwn("removeExpiredHint", { count: result.expired })}
                </p>
              ) : null}
              {/* The same button asks and deletes, so it keeps the focus; the second half of a
                  double click is not the answer. */}
              <Button
                type="button"
                variant={confirmExpired ? "destructive" : "outline"}
                size="sm"
                className="max-sm:h-11"
                onClick={(e) => {
                  if (!confirmExpired) setConfirmExpired(true);
                  else if (e.detail < 2) handleRemoveExpired();
                }}
                disabled={removePending}
              >
                <Trash2 /> {removePending ? t("deleting") : tOwn("removeExpired", { count: result.expired })}
              </Button>
              {confirmExpired ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="max-sm:h-11"
                  onClick={() => setConfirmExpired(false)}
                  disabled={removePending}
                >
                  {tCommon("cancel")}
                </Button>
              ) : null}
            </div>
          ) : null}
          {links.length === 0 && result.all > 0 ? (
            <div className="flex flex-col items-center justify-center gap-3 px-6 py-14 text-center">
              <div className="bg-muted text-muted-foreground grid size-12 place-items-center rounded-2xl">
                <SearchX className="size-6" />
              </div>
              <div className="space-y-1">
                <p className="text-sm font-medium">{tOwn("nothing")}</p>
                <p className="text-muted-foreground mx-auto max-w-xs text-sm">{tOwn("nothingHint")}</p>
              </div>
              <Button type="button" variant="outline" size="sm" onClick={() => router.push(pathname, { scroll: false })}>
                {tOwn("showAll")}
              </Button>
            </div>
          ) : links.length === 0 ? (
            <div className="flex flex-col items-center justify-center gap-3 px-6 py-14 text-center">
              <div className="bg-primary/10 text-primary grid size-12 place-items-center rounded-2xl">
                <Link2 className="size-6" />
              </div>
              <div className="space-y-1">
                <p className="text-sm font-medium">{t("emptyTitle")}</p>
                <p className="text-muted-foreground mx-auto max-w-xs text-sm">
                  {t("emptyDescription")}
                </p>
              </div>
              <p className="text-muted-foreground/70 mt-1 inline-flex items-center gap-1.5 text-xs">
                <Sparkles className="size-3" />
                {t("emptyTip")}
              </p>
            </div>
          ) : (
            <ul className="divide-border divide-y">
              {links.map((l) => {
                const { host, path } = parts(l.url);
                const expired = isExpired(l.expiresAt);
                const isDeleting = deletePending && deletingId === l.id;
                return (
                  <li
                    key={l.id}
                    className="flex flex-wrap items-center gap-x-4 gap-y-3 px-4 py-3.5 sm:px-6"
                  >
                    <div className="bg-muted text-muted-foreground grid size-9 shrink-0 place-items-center rounded-lg max-sm:hidden">
                      <Link2 className="size-4" />
                    </div>

                    <div className="min-w-0 flex-1 max-sm:basis-full">
                      <div className="flex flex-wrap items-center gap-2">
                        {/* The full destination, so it can be read (and trusted)
                            without hovering — short links live on their own host. */}
                        <code className="text-foreground bg-muted truncate rounded px-1.5 py-0.5 font-mono text-xs">
                          <span className="max-sm:hidden">{host}</span>
                          {path}
                        </code>
                        {l.hasPassword && (
                          <Badge
                            variant="secondary"
                            className="shrink-0 gap-1"
                            title={t("passwordProtected")}
                          >
                            <Lock className="size-3" />
                            {t("protected")}
                          </Badge>
                        )}
                        {expired && (
                          <Badge variant="destructive" className="shrink-0">
                            {t("expired")}
                          </Badge>
                        )}
                      </div>
                      <a
                        href={l.target}
                        target="_blank"
                        rel="noreferrer noopener"
                        className="text-muted-foreground hover:text-foreground mt-1 block truncate text-xs transition-colors"
                        title={l.target}
                      >
                        → {prettyTarget(l.target)}
                      </a>
                      <div className="text-muted-foreground mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs">
                        <span className="inline-flex items-center gap-1">
                          <MousePointerClick className="size-3" />
                          {l.clicks} {l.clicks === 1 ? t("clickSingular") : t("clickPlural")}
                        </span>
                        <span aria-hidden className="opacity-40">
                          •
                        </span>
                        <span>{t("createdAt", { time: relativeTime(l.createdAt, locale) })}</span>
                        <span aria-hidden className="opacity-40">
                          •
                        </span>
                        <span className="inline-flex items-center gap-1">
                          <Clock3 className="size-3" />
                          {l.lastUsedAt
                            ? t("usedAt", { time: relativeTime(l.lastUsedAt, locale) })
                            : t("neverUsed")}
                        </span>
                        {l.expiresAt && !expired && (
                          <>
                            <span aria-hidden className="opacity-40">
                              •
                            </span>
                            <span className="inline-flex items-center gap-1">
                              <CalendarClock className="size-3" />
                              {t("expiresAt", { time: relativeTime(l.expiresAt, locale) })}
                            </span>
                          </>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-1.5 max-sm:w-full max-sm:justify-end">
                      <CopyButton value={l.url} className={FINGER} />
                      <Button
                        type="button"
                        variant="outline"
                        size="icon-sm"
                        className={FINGER}
                        onClick={() => setCoded({ link: l, open: true })}
                        aria-label={tLibrary("qr.menu")}
                        title={tLibrary("qr.menu")}
                      >
                        <QrCode />
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="icon-sm"
                        className={FINGER}
                        asChild
                        aria-label={t("openShortLink")}
                        title={t("openShortLink")}
                      >
                        <a href={l.url} target="_blank" rel="noreferrer noopener">
                          <ExternalLink />
                        </a>
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="icon-sm"
                        className={FINGER}
                        onClick={() => setEditing({ link: l, open: true })}
                        aria-label={tOwn("edit.title")}
                        title={tOwn("edit.title")}
                      >
                        <Pencil />
                      </Button>
                      {confirmId === l.id ? (
                        <div className="flex items-center gap-1.5">
                          <Button
                            type="button"
                            variant="destructive"
                            size="sm"
                            onClick={() => handleDelete(l.id)}
                            disabled={isDeleting}
                          >
                            <Trash2 />
                            {isDeleting ? t("deleting") : tCommon("confirm")}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={() => setConfirmId(null)}
                            disabled={isDeleting}
                          >
                            {tCommon("cancel")}
                          </Button>
                        </div>
                      ) : (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon-sm"
                          onClick={() => setConfirmId(l.id)}
                          className={cn("text-muted-foreground hover:text-destructive", FINGER)}
                          aria-label={t("deleteShortLink")}
                          title={t("deleteShortLink")}
                        >
                          <Trash2 />
                        </Button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
          {result.total > result.perPage || result.perPage !== DEFAULT_PER_PAGE ? (
            <div className="border-t px-4 py-3 sm:px-6">
              <Pagination total={result.total} page={result.page} perPage={result.perPage} />
            </div>
          ) : null}
        </CardContent>
      </Card>
      {editing ? (
        <EditLinkDialog
          key={editing.link.id}
          link={editing.link}
          open={editing.open}
          onOpenChange={(open) => setEditing({ link: editing.link, open })}
        />
      ) : null}
      {coded ? (
        <QrDialog
          url={coded.link.url}
          name={parts(coded.link.url).host + parts(coded.link.url).path}
          open={coded.open}
          onOpenChange={(open) => setCoded({ link: coded.link, open })}
        />
      ) : null}
    </div>
  );
}
