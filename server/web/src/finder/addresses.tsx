"use client";

/**
 * Not upstream: addresses for a card of the settings (`/dashboard/profile#security`) and for a tab
 * of the administration (`/dashboard/admin#mail`). The search over the panel leads there, they can
 * be sent to somebody, and a reload stays on the tab.
 */
import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { useLocation } from "react-router";
import { navigate } from "../runtime/navigation";

export const ADMIN_TABS = ["overview", "users", "orphans", "settings", "mail", "maintenance", "log"] as const;

/** The tab the address names, the first one without; and how another one is chosen. */
export function useAdminTab(strip: RefObject<HTMLElement | null>): [string, (tab: string) => void] {
  const { hash, pathname } = useLocation();
  const tab = ADMIN_TABS.find((name) => hash === `#${name}`) ?? ADMIN_TABS[0];
  useEffect(() => {
    // On a phone the strip is wider than the screen.
    const chosen = strip.current?.querySelector('[role="tab"][data-state="active"]');
    chosen?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [strip, tab]);
  return [tab, (next) => navigate(`${pathname}#${next}`, { replace: true, scroll: false })];
}

/** How long a card stays marked that somebody was led to. */
const A_GLANCE = 2500;

/** A card with an address of its own. The box has no place on the page: the card is in the grid. */
export function Addressed({ id, children }: { id: string; children: ReactNode }) {
  const { hash, key } = useLocation();
  const box = useRef<HTMLDivElement>(null);
  const [marked, setMarked] = useState(false);
  const meant = hash === `#${id}`;
  useEffect(() => {
    if (!meant) return setMarked(false);
    box.current?.firstElementChild?.scrollIntoView();
    setMarked(true);
    const seen = setTimeout(() => setMarked(false), A_GLANCE);
    return () => clearTimeout(seen);
  }, [meant, key]);
  return (
    <div
      ref={box}
      data-marked={marked || undefined}
      // Below the bar of a phone, and not at the very edge of a window.
      className="contents [&>*]:scroll-mt-20 [&>*]:outline-2 [&>*]:outline-offset-4 [&>*]:outline-transparent [&>*]:transition-[outline-color] [&>*]:duration-500 data-marked:[&>*]:outline-primary"
    >
      {children}
    </div>
  );
}
