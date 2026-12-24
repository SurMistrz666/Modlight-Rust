"use client";

/**
 * Not upstream: how the panel gets onto a phone (server/src/routes/install.rs). The way there is a
 * QR code, and what to press is in the menus of the phone's browser, where nobody looks for it.
 */
import { useState } from "react";
import { useTranslations } from "next-intl";
import { MonitorDown, QrCode, Smartphone } from "lucide-react";
import { config } from "@/lib/config";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { QrDialog } from "./QrDialog";
import { useInstall } from "./install";

export function PhoneCard() {
  const t = useTranslations("library.phone");
  const [coded, setCoded] = useState(false);
  const install = useInstall();
  const { appName } = config;
  return (
    <Card id="phone">
      <CardContent className="flex flex-col gap-5 sm:flex-row sm:items-center">
        <span className="bg-primary/10 text-primary ring-primary/20 grid size-10 shrink-0 place-items-center rounded-xl ring-1">
          <Smartphone className="size-5" aria-hidden />
        </span>
        <div className="min-w-0 flex-1 space-y-2">
          <h2 className="font-heading text-lg font-semibold tracking-tight">{t("title", { appName })}</h2>
          <p className="text-muted-foreground text-sm">{t("what")}</p>
          <ul className="text-muted-foreground list-disc space-y-1 pl-5 text-sm">
            <li>{t("android", { appName })}</li>
            <li>{t("iphone")}</li>
          </ul>
        </div>
        <div className="flex shrink-0 flex-col gap-2">
          <Button type="button" variant="outline" className="max-sm:h-11" onClick={() => setCoded(true)}>
            <QrCode /> {t("code")}
          </Button>
          {install ? (
            <Button type="button" className="max-sm:h-11" onClick={() => void install()}>
              <MonitorDown /> {t("install")}
            </Button>
          ) : null}
        </div>
      </CardContent>
      <QrDialog
        url={`${window.location.origin}/dashboard`}
        name={t("title", { appName })}
        open={coded}
        onOpenChange={setCoded}
      />
    </Card>
  );
}
