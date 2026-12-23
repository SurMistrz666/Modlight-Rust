/**
 * Not upstream: Admin -> Log. Upstream writes down who did what to accounts, to the files of
 * others and to the settings (lib/audit.ts), and shows it nowhere.
 */
"use client";

import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useFormatter, useMessages, useTranslations } from "next-intl";
import {
  ChevronDown,
  FileCog,
  KeyRound,
  ListFilter,
  Loader2,
  PackageCheck,
  RefreshCw,
  ScrollText,
  Search,
  SlidersHorizontal,
  UserCog,
  type LucideIcon,
} from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";
import { AUDIT_KINDS, loadAuditLog, type AuditEntry, type AuditKind } from "./actions";
import { actionsNamed, detailsOf, factsOf, subjectOf, titleOf, whoDid, type Words } from "./audit-entry";

const ICONS: Record<AuditKind, LucideIcon> = {
  accounts: UserCog,
  files: FileCog,
  access: KeyRound,
  settings: SlidersHorizontal,
  releases: PackageCheck,
};

type Shown = AuditKind | "all";

export function AuditLog() {
  const t = useTranslations("library.audit");
  const users = useTranslations("admin.users");
  const common = useTranslations("common");
  const format = useFormatter();
  const names = (useMessages() as { library?: { audit?: { actions?: unknown } } }).library?.audit?.actions;

  const [entries, setEntries] = useState<AuditEntry[] | null>(null);
  const [more, setMore] = useState(false);
  const [kind, setKind] = useState<Shown>("all");
  const [term, setTerm] = useState("");
  const [busy, setBusy] = useState<"list" | "older" | null>("list");
  // An answer to what was asked before the last question is of no use.
  const turn = useRef(0);

  const read = useCallback(
    async (kind: Shown, term: string, before?: string) => {
      const mine = ++turn.current;
      setBusy(before ? "older" : "list");
      try {
        const words = term.split(/\s+/).filter(Boolean);
        const page = await loadAuditLog({
          before,
          kind: kind === "all" ? undefined : kind,
          search: words.map((text) => ({ text, actions: actionsNamed(text, names) })),
        });
        if (mine !== turn.current) return;
        setEntries((shown) => (before ? [...(shown ?? []), ...page.entries] : page.entries));
        setMore(page.more);
      } catch {
        if (mine === turn.current) toast.error(t("failed"));
      } finally {
        if (mine === turn.current) setBusy(null);
      }
    },
    [names, t],
  );

  // At once when the tab opens and for another kind; a word is asked for when it is typed.
  const typed = useRef("");
  useEffect(() => {
    const wait = setTimeout(() => void read(kind, term), typed.current === term ? 0 : 300);
    typed.current = term;
    return () => clearTimeout(wait);
  }, [kind, term, read]);

  const words: Words = {
    t,
    users,
    common,
    date: (iso) => format.dateTime(new Date(iso), { dateStyle: "medium", timeStyle: "short" }),
  };
  const days: { day: string; entries: AuditEntry[] }[] = [];
  for (const entry of entries ?? []) {
    const day = format.dateTime(new Date(entry.at), { dateStyle: "full" });
    if (days.at(-1)?.day !== day) days.push({ day, entries: [] });
    days.at(-1)!.entries.push(entry);
  }

  return (
    <div className="flex flex-col gap-4">
      <p className="text-muted-foreground text-sm">{t("intro")}</p>

      <div role="search" className="flex flex-col gap-2 sm:flex-row sm:items-center">
        <div className="relative w-full sm:max-w-sm sm:flex-1">
          <Search className="text-muted-foreground pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2" />
          <Input
            value={term}
            onChange={(e) => setTerm(e.target.value)}
            placeholder={t("search")}
            aria-label={t("search")}
            autoComplete="off"
            className="pl-8"
          />
        </div>
        <div className="flex items-center gap-2 sm:ml-auto">
          <Select value={kind} onValueChange={(v) => setKind(v as Shown)}>
            <SelectTrigger aria-label={t("kind")} className="min-w-0 flex-1 sm:flex-none">
              <ListFilter className="size-3.5" />
              <SelectValue />
            </SelectTrigger>
            <SelectContent align="end" position="popper">
              {(["all", ...AUDIT_KINDS] as const).map((k) => (
                <SelectItem key={k} value={k}>
                  {t(`kinds.${k}`)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button variant="outline" onClick={() => void read(kind, term)} disabled={busy !== null}>
            <RefreshCw className={cn("size-4", busy === "list" && "animate-spin")} /> {common("refresh")}
          </Button>
        </div>
      </div>

      {entries === null ? (
        busy ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 6 }).map((_, i) => (
              <Skeleton key={i} className="h-16 rounded-xl" />
            ))}
          </div>
        ) : null
      ) : entries.length === 0 ? (
        <div className="ring-foreground/10 text-muted-foreground flex flex-col items-center gap-2 rounded-xl px-6 py-14 text-center text-sm ring-1">
          <ScrollText className="size-6 opacity-60" />
          {term.trim() || kind !== "all" ? t("nothingFound") : t("empty")}
        </div>
      ) : (
        <div className={cn("flex flex-col gap-5 transition-opacity", busy === "list" && "opacity-60")}>
          {days.map(({ day, entries }) => (
            <section key={day} aria-label={day} className="flex flex-col gap-2">
              <h3 className="text-muted-foreground px-1 text-xs font-medium first-letter:uppercase">{day}</h3>
              <ol className="ring-foreground/10 bg-card divide-border divide-y overflow-hidden rounded-xl ring-1">
                {entries.map((entry) => (
                  <Entry
                    key={entry.id}
                    entry={entry}
                    words={words}
                    time={format.dateTime(new Date(entry.at), { timeStyle: "short" })}
                  />
                ))}
              </ol>
            </section>
          ))}
          {more ? (
            <Button
              variant="outline"
              className="self-center"
              onClick={() => void read(kind, term, entries.at(-1)!.id)}
              disabled={busy !== null}
            >
              {busy === "older" ? <Loader2 className="size-4 animate-spin" /> : null} {t("older")}
            </Button>
          ) : null}
        </div>
      )}
    </div>
  );
}

function Entry({ entry, words, time }: { entry: AuditEntry; words: Words; time: string }) {
  const { t } = words;
  const [open, setOpen] = useState(false);
  const details = useId();
  const Icon = entry.kind ? ICONS[entry.kind] : ScrollText;
  const subject = subjectOf(entry);
  const facts = factsOf(entry, words);
  const who = whoDid(entry, t);
  return (
    <li className="flex items-start gap-3 px-4 py-3">
      <span className="bg-muted text-muted-foreground mt-0.5 grid size-8 shrink-0 place-items-center rounded-lg">
        <Icon className="size-4" />
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <p className="text-sm wrap-anywhere">
          <span className="font-medium">{titleOf(entry, t)}</span>
          {subject ? <span>: {subject}</span> : null}
        </p>
        {facts.length > 0 ? <p className="text-xs leading-relaxed wrap-anywhere">{facts.join(" · ")}</p> : null}
        <p className="text-muted-foreground text-xs wrap-anywhere">
          {entry.ip ? t("byFrom", { who, address: entry.ip }) : t("by", { who })}
        </p>
        {open ? (
          <dl
            id={details}
            className="bg-muted/50 mt-1 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-0.5 rounded-lg p-3 font-mono text-xs"
          >
            {detailsOf(entry).map(([key, value]) => (
              <div key={key} className="contents">
                <dt className="text-muted-foreground">{key}</dt>
                <dd className="wrap-anywhere">{value}</dd>
              </div>
            ))}
          </dl>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-1">
        <time dateTime={entry.at} title={words.date(entry.at)} className="text-muted-foreground text-xs tabular-nums">
          {time}
        </time>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("details")}
          title={t("details")}
          aria-expanded={open}
          aria-controls={open ? details : undefined}
          className="max-sm:-my-2 max-sm:-mr-3 max-sm:size-11"
          onClick={() => setOpen(!open)}
        >
          <ChevronDown className={cn("transition-transform", open && "rotate-180")} />
        </Button>
      </div>
    </li>
  );
}
