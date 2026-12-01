/**
 * Integrations -> ShareX -> "More options and short links" (docs/SHAREX.md,
 * docs/SKELETON.md section 9 item 48). Not upstream.
 *
 * Two files: one for uploads (what ShareX sends, the folder it lands in, which
 * link ShareX copies) with an `upload` token, one for short links with a
 * `links` token. Each download mints its own token; neither file ever holds a
 * wider one (`mintConfigToken`).
 */
import * as React from "react";
import { useTranslations } from "next-intl";
import { toast } from "sonner";
import { Check, Download, Link2, Loader2, Settings2, TriangleAlert, UploadCloud } from "lucide-react";
import { listFolders } from "@/app/actions/folders";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { cn } from "@/lib/utils";
import { downloadText, mintConfigToken } from "./download";
import { folderChoices, type FolderChoice } from "./folders";
import {
  COPIED_LINKS,
  DEFAULT_FOLDER,
  ROOT_FOLDER,
  UPLOAD_KINDS,
  shortLinkSxcu,
  generatedFileName,
  sxcuText,
  uploadSxcu,
  type CopiedLink,
  type UploadKind,
} from "./sxcu";

/** `api_tokens.name` is a varchar(120). */
const NAME_MAX = 120;

const DEFAULT_NAME = "ShareX";
const DEFAULT_LINKS_NAME = "ShareX links";

interface ShareXGeneratorProps {
  /** The hostname this account publishes on. */
  appUrl: string;
  appName: string;
  username: string;
  /** The account's tag; without one it cannot have short links (`no-tag`). */
  userCode: string | null;
}

export function ShareXGenerator({ appUrl, appName, username, userCode }: ShareXGeneratorProps) {
  const t = useTranslations("sharex");
  const [open, setOpen] = React.useState(false);
  const [kinds, setKinds] = React.useState<readonly UploadKind[]>(UPLOAD_KINDS);
  const [folders, setFolders] = React.useState<FolderChoice[] | null>(null);
  const [folder, setFolder] = React.useState<string>(DEFAULT_FOLDER);
  const [link, setLink] = React.useState<CopiedLink>("account");
  const [name, setName] = React.useState(DEFAULT_NAME);
  const [linksName, setLinksName] = React.useState(DEFAULT_LINKS_NAME);
  const [busy, setBusy] = React.useState<"uploads" | "links" | null>(null);

  // The list is asked for on every opening: folders come and go elsewhere.
  React.useEffect(() => {
    if (!open) return;
    let current = true;
    listFolders()
      .then((rows) => {
        if (!current) return;
        const choices = folderChoices(rows ?? []);
        setFolders(choices);
        // A folder that is gone is no choice any more.
        setFolder((now) =>
          now === DEFAULT_FOLDER || now === ROOT_FOLDER || choices.some((c) => c.id === now) ? now : DEFAULT_FOLDER,
        );
      })
      .catch(() => {
        if (!current) return;
        setFolders([]);
        setFolder((now) => (now === ROOT_FOLDER ? now : DEFAULT_FOLDER));
        toast.error(t("uploads.foldersError"));
      });
    return () => {
      current = false;
    };
  }, [open, t]);

  function toggle(kind: UploadKind, on: boolean) {
    setKinds(UPLOAD_KINDS.filter((k) => (k === kind ? on : kinds.includes(k))));
  }

  async function download(what: "uploads" | "links") {
    setBusy(what);
    try {
      const tokenName =
        (what === "uploads" ? name : linksName).trim() || (what === "uploads" ? DEFAULT_NAME : DEFAULT_LINKS_NAME);
      const token = await mintConfigToken(tokenName, what === "uploads" ? "upload" : "links");
      const title = `${appName} - ${tokenName}`;
      const file =
        what === "uploads"
          ? uploadSxcu({ appUrl, name: title, token, kinds, folder, link })
          : shortLinkSxcu({ appUrl, name: title, token });
      const fileName = generatedFileName(username, appName, tokenName, what);
      downloadText(sxcuText(file), fileName);
      toast.success(t("downloaded", { fileName }));
    } catch {
      toast.error(t("error"));
    } finally {
      setBusy(null);
    }
  }

  const chosen = folders?.find((f) => f.id === folder);
  const folderName =
    folder === ROOT_FOLDER ? t("uploads.folderRoot") : (chosen?.name ?? t("uploads.folderDefault"));

  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)} data-sharex-more>
        <Settings2 />
        {t("more")}
      </Button>

      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-lg" data-sharex-generator>
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <Settings2 className="text-primary size-4" />
              {t("title")}
            </DialogTitle>
            <DialogDescription>{t("desc")}</DialogDescription>
          </DialogHeader>

          <section className="space-y-4" data-sharex-uploads>
            <h3 className="flex items-center gap-2 text-sm font-semibold">
              <UploadCloud className="text-primary size-4" />
              {t("uploads.title")}
            </h3>

            <fieldset className="space-y-2">
              <legend className="mb-2 text-sm font-medium">{t("uploads.kinds")}</legend>
              {UPLOAD_KINDS.map((kind) => (
                <div key={kind} className="flex items-start gap-2.5">
                  <Checkbox
                    id={`sharex-kind-${kind}`}
                    checked={kinds.includes(kind)}
                    onCheckedChange={(on) => toggle(kind, on === true)}
                    disabled={busy !== null}
                    className="mt-0.5"
                  />
                  <Label htmlFor={`sharex-kind-${kind}`} className="flex-1 cursor-pointer flex-col items-start gap-1">
                    {t(`uploads.${kind}`)}
                    <span className="text-muted-foreground text-xs leading-relaxed font-normal">
                      {t(`uploads.${kind}Hint`)}
                    </span>
                  </Label>
                </div>
              ))}
              {kinds.length === 0 && (
                <p className="text-destructive text-xs" role="alert">
                  {t("uploads.kindsNone")}
                </p>
              )}
            </fieldset>

            <div className="space-y-2">
              <Label htmlFor="sharex-folder">{t("uploads.folder")}</Label>
              <Select value={folder} onValueChange={setFolder} disabled={busy !== null || folders === null}>
                <SelectTrigger id="sharex-folder" className="w-full">
                  <SelectValue>{folderName}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={DEFAULT_FOLDER}>{t("uploads.folderDefault")}</SelectItem>
                  <SelectItem value={ROOT_FOLDER}>{t("uploads.folderRoot")}</SelectItem>
                  {(folders ?? []).map((f) => (
                    <SelectItem key={f.id} value={f.id}>
                      <span style={{ paddingLeft: `${f.depth * 12}px` }}>{f.name}</span>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <p className="text-muted-foreground text-xs leading-relaxed">{t("uploads.folderHint")}</p>
            </div>

            <div className="space-y-2">
              <p className="text-sm leading-none font-medium" id="sharex-link-label">
                {t("uploads.link")}
              </p>
              <div className="grid gap-1.5" role="radiogroup" aria-labelledby="sharex-link-label">
                {COPIED_LINKS.map((choice) => (
                  <button
                    key={choice}
                    type="button"
                    role="radio"
                    aria-checked={link === choice}
                    data-sharex-link={choice}
                    disabled={busy !== null}
                    onClick={() => setLink(choice)}
                    className={cn(
                      "flex w-full flex-col rounded-lg border px-3 py-2 text-left transition-colors",
                      "focus-visible:ring-ring/50 focus-visible:ring-[3px] focus-visible:outline-none",
                      link === choice ? "border-primary bg-primary/5" : "border-border hover:bg-muted/50",
                      busy !== null && "pointer-events-none opacity-60",
                    )}
                  >
                    <span className="flex items-center gap-2 text-sm font-medium">
                      {t(`uploads.${choice}`)}
                      {link === choice && <Check className="text-primary size-3.5" />}
                    </span>
                    <span className="text-muted-foreground text-xs leading-relaxed">{t(`uploads.${choice}Hint`)}</span>
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-2">
              <Label htmlFor="sharex-name">{t("tokenName")}</Label>
              <Input
                id="sharex-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={DEFAULT_NAME}
                maxLength={NAME_MAX}
                disabled={busy !== null}
              />
            </div>

            <Button
              className="w-full"
              onClick={() => download("uploads")}
              disabled={busy !== null || kinds.length === 0}
              data-sharex-download="uploads"
            >
              {busy === "uploads" ? <Loader2 className="animate-spin" /> : <Download />}
              {t("uploads.download")}
            </Button>
          </section>

          <Separator />

          <section className="space-y-4" data-sharex-links>
            <div className="space-y-1">
              <h3 className="flex items-center gap-2 text-sm font-semibold">
                <Link2 className="text-primary size-4" />
                {t("links.title")}
              </h3>
              <p className="text-muted-foreground text-xs leading-relaxed">{t("links.desc")}</p>
              {!userCode && (
                <p className="text-destructive text-xs leading-relaxed" role="alert" data-sharex-no-tag>
                  {t("links.noTag")}
                </p>
              )}
            </div>
            <div className="space-y-2">
              <Label htmlFor="sharex-links-name">{t("tokenName")}</Label>
              <Input
                id="sharex-links-name"
                value={linksName}
                onChange={(e) => setLinksName(e.target.value)}
                placeholder={DEFAULT_LINKS_NAME}
                maxLength={NAME_MAX}
                disabled={busy !== null}
              />
            </div>
            <Button
              variant="secondary"
              className="w-full"
              onClick={() => download("links")}
              disabled={busy !== null}
              data-sharex-download="links"
            >
              {busy === "links" ? <Loader2 className="animate-spin" /> : <Download />}
              {t("links.download")}
            </Button>
          </section>

          <div className="border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-400 flex items-start gap-2.5 rounded-lg border p-3 text-xs">
            <TriangleAlert className="mt-0.5 size-4 shrink-0" />
            <p className="leading-relaxed">{t("secret")}</p>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
