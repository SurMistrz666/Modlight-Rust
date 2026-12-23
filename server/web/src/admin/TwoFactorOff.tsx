/**
 * Not upstream: an administrator switches off the two-factor authentication of somebody who
 * lost the phone and the backup codes. Without it only a person with the database could let
 * them in again. Shown in the edit dialog of an account that has it on.
 */
"use client";

import { useState } from "react";
import { useTranslations } from "next-intl";
import { Loader2, ShieldCheck } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { switchOffTwoFactor } from "./actions";

export function TwoFactorOff({
  user,
  self,
  mailReady,
  onDone,
}: {
  user: { id: string; name: string | null; email: string };
  /** One's own is switched off on the profile page, which asks for the password. */
  self: boolean;
  mailReady: boolean;
  onDone: () => void;
}) {
  const t = useTranslations("library.twoFactor");
  const tc = useTranslations("common");
  const [asked, setAsked] = useState(false);
  const [busy, setBusy] = useState(false);

  async function switchOff() {
    setBusy(true);
    try {
      const res = await switchOffTwoFactor(user.id);
      if (!res.ok) {
        toast.error(t("failed"));
        return;
      }
      toast.success(t("done", { email: user.email }));
      onDone();
    } catch {
      toast.error(t("failed"));
    } finally {
      setBusy(false);
      setAsked(false);
    }
  }

  return (
    <div className="ring-foreground/10 flex flex-col gap-3 rounded-lg p-3 ring-1">
      <div className="flex items-start gap-3">
        <ShieldCheck className="mt-0.5 size-4 shrink-0 text-emerald-500" />
        <div className="min-w-0 flex-1">
          <p className="text-sm font-medium">{t("title")}</p>
          <p className="text-muted-foreground mt-0.5 text-xs leading-relaxed">{t(self ? "self" : "hint")}</p>
        </div>
        {self || asked ? null : (
          <Button type="button" variant="outline" size="sm" onClick={() => setAsked(true)}>
            {t("off")}
          </Button>
        )}
      </div>
      {asked ? (
        <div role="alert" className="flex flex-col gap-3 border-t pt-3">
          <p className="text-xs leading-relaxed">
            {t("sure", { name: user.name || user.email })}
            {mailReady ? ` ${t("told")}` : null}
          </p>
          <div className="flex justify-end gap-2">
            <Button type="button" variant="outline" size="sm" onClick={() => setAsked(false)} disabled={busy}>
              {tc("cancel")}
            </Button>
            <Button type="button" variant="destructive" size="sm" onClick={() => void switchOff()} disabled={busy}>
              {busy ? <Loader2 className="size-4 animate-spin" /> : null} {t("confirm")}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
