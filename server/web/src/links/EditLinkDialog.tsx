/**
 * Not upstream: a short link's destination, expiry and password can be changed. Its address
 * cannot: that is what other people have. Upstream's page makes links and deletes them, so a
 * wrong destination meant another link.
 */
"use client";

import { useState, useTransition } from "react";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { X } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { editShortLink, type ShortLinkChange } from "./actions";
import type { LinkView } from "./types";

const DAY = 24 * 60 * 60 * 1000;
const PRESETS = [
  { days: 7, label: "expiry7Days" },
  { days: 30, label: "expiry30Days" },
  { days: 365, label: "expiry1Year" },
] as const;

/** A moment as `datetime-local` takes it: this computer's time, to the minute. */
function toField(at: Date): string {
  const two = (n: number) => String(n).padStart(2, "0");
  return (
    `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}` +
    `T${two(at.getHours())}:${two(at.getMinutes())}`
  );
}

export function EditLinkDialog({
  link,
  open,
  onOpenChange,
}: {
  link: LinkView;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const t = useTranslations("library.links");
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[calc(100vw-2rem)] min-w-0 sm:max-w-md">
        <DialogHeader className="min-w-0">
          <DialogTitle>{t("edit.title")}</DialogTitle>
          <DialogDescription className="min-w-0">
            {t.rich("edit.hint", {
              url: link.url,
              address: (chunks) => <span className="text-foreground font-mono text-xs break-all">{chunks}</span>,
            })}
          </DialogDescription>
        </DialogHeader>
        <EditLinkForm link={link} onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function EditLinkForm({ link, onDone }: { link: LinkView; onDone: () => void }) {
  const t = useTranslations("library.links");
  const tLinks = useTranslations("links");
  const tSettings = useTranslations("dashboard.linkSettings");
  const tCommon = useTranslations("common");
  const router = useRouter();
  const [saving, startSaving] = useTransition();
  // What the link was when the dialog opened: only what differs from it is sent.
  const [was] = useState(() => ({
    target: link.target,
    expires: link.expiresAt ? toField(new Date(link.expiresAt)) : "",
  }));
  const [target, setTarget] = useState(was.target);
  const [expires, setExpires] = useState(was.expires);
  const [password, setPassword] = useState("");
  const [open, setOpen] = useState(false);

  const change: ShortLinkChange = {};
  if (target.trim() !== was.target) change.target = target.trim();
  if (expires !== was.expires) change.expiresAt = expires ? new Date(expires).toISOString() : null;
  if (open) change.password = null;
  else if (password) change.password = password;
  const changed = Object.keys(change).length > 0;
  const over = Boolean(expires) && new Date(expires).getTime() <= Date.now();

  function save(e: React.FormEvent) {
    e.preventDefault();
    if (!changed || saving) return;
    if (!target.trim()) {
      toast.error(tLinks("enterUrl"));
      return;
    }
    if (change.password && !change.password.trim()) {
      toast.error(tLinks("issue.invalid-password"));
      return;
    }
    startSaving(async () => {
      try {
        const result = await editShortLink(link.id, change);
        if (result.ok) {
          toast.success(t("edit.saved"));
          onDone();
        } else if (result.reason === "invalid-url" || result.reason === "invalid-password") {
          toast.error(tLinks(`issue.${result.reason}`));
          return;
        } else if (result.reason === "invalid-expiry") {
          toast.error(tSettings("invalidDateTime"));
          return;
        } else {
          toast.error(t(result.reason === "not-found" ? "edit.gone" : "edit.failed"));
        }
        router.refresh();
      } catch {
        toast.error(t("edit.failed"));
      }
    });
  }

  return (
    <form onSubmit={save} className="flex min-w-0 flex-col gap-5" noValidate>
      <div className="flex flex-col gap-2">
        <Label htmlFor="edit-link-target">{tLinks("destinationUrl")}</Label>
        <Input
          id="edit-link-target"
          type="url"
          inputMode="url"
          autoComplete="off"
          value={target}
          onChange={(e) => setTarget(e.target.value)}
          disabled={saving}
        />
      </div>

      <div className="flex flex-col gap-2">
        <Label htmlFor="edit-link-expiry">{tLinks("expiry")}</Label>
        <Input
          id="edit-link-expiry"
          type="datetime-local"
          value={expires}
          onChange={(e) => setExpires(e.target.value)}
          disabled={saving}
          aria-describedby="edit-link-expiry-note"
        />
        <div className="flex flex-wrap gap-1.5">
          {PRESETS.map((p) => (
            <Button
              key={p.days}
              type="button"
              variant="outline"
              size="xs"
              disabled={saving}
              onClick={() => setExpires(toField(new Date(Date.now() + p.days * DAY)))}
            >
              {tLinks(p.label)}
            </Button>
          ))}
          <Button type="button" variant="outline" size="xs" disabled={saving} onClick={() => setExpires("")}>
            <X className="size-3" /> {tSettings("presetNever")}
          </Button>
        </div>
        <p id="edit-link-expiry-note" className={over ? "text-destructive text-xs" : "text-muted-foreground text-xs"}>
          {over ? t("edit.over") : expires ? t("edit.untilThen") : tSettings("neverExpires")}
        </p>
      </div>

      <div className="flex flex-col gap-2">
        <Label htmlFor="edit-link-password">
          {link.hasPassword ? tSettings("newPassword") : tLinks("password")}
        </Label>
        <Input
          id="edit-link-password"
          type="password"
          autoComplete="new-password"
          maxLength={1024}
          placeholder={link.hasPassword ? t("edit.keepPassword") : tLinks("passwordPlaceholder")}
          value={open ? "" : password}
          onChange={(e) => setPassword(e.target.value)}
          disabled={saving || open}
        />
        {link.hasPassword ? (
          <div className="flex items-center gap-2.5">
            <Checkbox
              id="edit-link-open"
              checked={open}
              onCheckedChange={(v) => setOpen(v === true)}
              disabled={saving}
            />
            <Label htmlFor="edit-link-open" className="cursor-pointer font-normal">
              {tSettings("removePassword")}
            </Label>
          </div>
        ) : null}
      </div>

      <DialogFooter>
        <Button type="button" variant="ghost" onClick={onDone} disabled={saving}>
          {tCommon("cancel")}
        </Button>
        <Button type="submit" disabled={!changed || saving}>
          {saving ? t("edit.saving") : tCommon("save")}
        </Button>
      </DialogFooter>
    </form>
  );
}
