"use client";

/** Not upstream: what opens the search over the whole panel (`Finder.tsx`): a key, and a button. */
import { useEffect, useRef, useState } from "react";
import { useTranslations } from "next-intl";
import { Search } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

const isMac = () => /\b(mac|iphone|ipad|ipod)/i.test(`${navigator.platform} ${navigator.userAgent}`);

/** Whether the key of a shortcut is held: ⌘, on other computers Ctrl. */
export const isHeld = ({ metaKey, ctrlKey }: { metaKey: boolean; ctrlKey: boolean }) =>
  isMac() ? metaKey && !ctrlKey : ctrlKey && !metaKey;

/** A shortcut as this computer writes it. */
export const written = (key: string) => (isMac() ? `⌘${key}` : `Ctrl ${key}`);

/** "k", also of a keyboard with other letters. */
const isK = ({ key, code }: KeyboardEvent) => (/^[a-z]$/i.test(key) ? key.toLowerCase() === "k" : code === "KeyK");

/**
 * Whether the search is open, and ⌘K, on other computers Ctrl+K, for it: wherever one is in the
 * panel, but not over another window. `wanted` from its first use on; its code comes before that,
 * in a quiet moment, or the first letters would be typed into nothing.
 */
export function useFinder(load: () => Promise<unknown>) {
  const [open, setOpen] = useState(false);
  const [wanted, setWanted] = useState(false);
  if (open && !wanted) setWanted(true);
  const isOpen = useRef(open);
  isOpen.current = open;
  useEffect(() => {
    const quiet = setTimeout(() => void load().catch(() => {}), 2000);
    const pressed = (event: KeyboardEvent) => {
      if (!isHeld(event) || event.altKey || event.shiftKey || !isK(event)) return;
      // The browser's own is the field of the address.
      event.preventDefault();
      if (isOpen.current) setOpen(false);
      else if (!document.querySelector('[role="dialog"], [role="alertdialog"]')) setOpen(true);
    };
    window.addEventListener("keydown", pressed);
    return () => {
      clearTimeout(quiet);
      window.removeEventListener("keydown", pressed);
    };
  }, [load]);
  return { open, setOpen, wanted };
}

/** Above the navigation: a field to look at, a button to press. */
export function FinderRow({ collapsed, onOpen }: { collapsed: boolean; onOpen: () => void }) {
  const t = useTranslations("library.finder");
  const shown = written("K");
  const spoken = isMac() ? "Meta+K" : "Control+K";
  const button = (
    <button
      type="button"
      onClick={onOpen}
      aria-label={collapsed ? t("open") : undefined}
      aria-keyshortcuts={spoken}
      className={cn(
        "bg-background/60 ring-foreground/10 text-muted-foreground hover:bg-accent hover:text-foreground flex items-center rounded-lg text-sm ring-1 transition-colors",
        collapsed ? "size-9 justify-center" : "h-9 w-full gap-3 px-3",
      )}
    >
      <Search className="size-4 shrink-0" />
      {collapsed ? null : (
        <>
          <span className="min-w-0 flex-1 truncate text-left">{t("open")}</span>
          <kbd aria-hidden className="font-sans text-[0.6875rem] font-medium">
            {shown}
          </kbd>
        </>
      )}
    </button>
  );
  if (!collapsed) return <div className="px-3 pb-3">{button}</div>;
  return (
    <div className="flex justify-center pb-3">
      <Tooltip>
        <TooltipTrigger asChild>{button}</TooltipTrigger>
        <TooltipContent side="right" className="flex items-center gap-2">
          {t("open")} <span className="opacity-70">{shown}</span>
        </TooltipContent>
      </Tooltip>
    </div>
  );
}

/** In the bar of a phone. */
export function FinderIcon({ onOpen }: { onOpen: () => void }) {
  const t = useTranslations("library.finder");
  return (
    <Button variant="ghost" size="icon" className="size-11" aria-label={t("open")} onClick={onOpen}>
      <Search className="size-5" />
    </Button>
  );
}
