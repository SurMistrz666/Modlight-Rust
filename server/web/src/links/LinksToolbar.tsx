/**
 * Not upstream: looking for a short link, showing some of them only, and their order. All of
 * it is in the address of the page, as in the library, and the server does the work.
 */
"use client";

import { useEffect, useRef, useState, useTransition } from "react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { useTranslations } from "next-intl";
import { ArrowDownUp, ListFilter, Loader2, Search, X } from "lucide-react";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { LINK_SHOWS, LINK_SORTS, type LinkShow, type LinkSort } from "./types";

export function LinksToolbar({ search, show, sort }: { search: string; show: LinkShow; sort: LinkSort }) {
  const t = useTranslations("library.links");
  const tLibrary = useTranslations("dashboard");
  const router = useRouter();
  const pathname = usePathname();
  const params = useSearchParams();
  const [pending, startTransition] = useTransition();
  const [term, setTerm] = useState(search);
  const waiting = useRef<ReturnType<typeof setTimeout> | null>(null);

  // The field follows the address (Back, "Show all links"), but not the answer to its own
  // search: that would take away what was typed since.
  const asked = useRef(search);
  useEffect(() => {
    if (search === asked.current) return;
    asked.current = search;
    if (waiting.current) clearTimeout(waiting.current);
    setTerm(search);
  }, [search]);
  useEffect(() => () => {
    if (waiting.current) clearTimeout(waiting.current);
  }, []);

  function ask(key: string, value: string) {
    const next = new URLSearchParams(params.toString());
    if (value) next.set(key, value);
    else next.delete(key);
    next.delete("page");
    startTransition(() => {
      const query = next.toString();
      router.push(query ? `${pathname}?${query}` : pathname, { scroll: false });
    });
  }

  function onSearch(value: string) {
    setTerm(value);
    if (waiting.current) clearTimeout(waiting.current);
    waiting.current = setTimeout(() => {
      asked.current = value.trim();
      ask("search", value.trim());
    }, 300);
  }

  return (
    <div role="search" className="flex flex-col gap-2 border-b px-4 py-3 sm:flex-row sm:items-center sm:px-6">
      <div className="relative flex-1">
        {pending ? (
          <Loader2 className="text-primary pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 animate-spin" />
        ) : (
          <Search className="text-muted-foreground pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2" />
        )}
        <Input
          value={term}
          onChange={(e) => onSearch(e.target.value)}
          placeholder={t("search")}
          aria-label={t("search")}
          autoComplete="off"
          className="h-9 pr-9 pl-9 max-sm:h-11"
        />
        {term ? (
          <button
            type="button"
            onClick={() => onSearch("")}
            aria-label={tLibrary("toolbar.clearSearch")}
            className="text-muted-foreground hover:text-foreground hover:bg-muted absolute top-1/2 right-2 grid size-6 -translate-y-1/2 place-items-center rounded-md transition-colors"
          >
            <X className="size-4" />
          </button>
        ) : null}
      </div>
      <div className="flex items-center gap-2">
        <Select value={show || "all"} onValueChange={(v) => ask("show", v === "all" ? "" : v)}>
          <SelectTrigger aria-label={t("show.label")} className="h-9 min-w-0 flex-1 max-sm:h-11 sm:flex-none">
            <ListFilter className="size-3.5" />
            <SelectValue />
          </SelectTrigger>
          <SelectContent align="end" position="popper">
            {["all", ...LINK_SHOWS].map((k) => (
              <SelectItem key={k} value={k}>
                {t(`show.${k}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={sort} onValueChange={(v) => ask("sort", v === "newest" ? "" : v)}>
          <SelectTrigger aria-label={t("sort.label")} className="h-9 min-w-0 flex-1 max-sm:h-11 sm:flex-none">
            <ArrowDownUp className="size-3.5" />
            <SelectValue />
          </SelectTrigger>
          <SelectContent align="end" position="popper">
            {LINK_SORTS.map((k) => (
              <SelectItem key={k} value={k}>
                {k === "clicks" || k === "used" ? t(`sort.${k}`) : tLibrary(`sort.${k}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
    </div>
  );
}
