"use client";

// Port of upstream components/upload/EncryptedUploader.tsx. The transfer, the
// encryption and the markup are upstream's; what differs is where the engine, its
// keys and the finished links live: in the document (src/encrypted-uploads/store.ts),
// not in this component. Upstream lost the only copy of a key when the other tab of
// this page was chosen, or any link in the panel was followed, during an upload or
// after it, and the file that arrived could never be opened. A file that is picked
// again starts over, with a key of its own (see createEngine), and a key whose file
// came without an address is shown all the same. The files go to the folder the page was
// opened for, which the page says and lets be chosen, as with the standard uploader:
// upstream put them in the account's default folder. The server is told that and whose they
// are, and nothing else that Uppy knows of a file. A file dropped or pasted anywhere on
// the page is encrypted as well (src/library/bring-files.ts): beside Uppy's window it was
// sent as it was. And Uppy speaks the panel's language (src/library/uppy-words.ts), and its
// window stays below the panel's dialogs.
// @upstream components/upload/EncryptedUploader.tsx

import * as React from "react";
import Link from "next/link";
import nextDynamic from "next/dynamic";
import { useTheme } from "next-themes";
import { useTranslations } from "next-intl";
import Uppy, { type Meta, type UppyEventMap } from "@uppy/core";
import Tus, { type TusBody } from "@uppy/tus";
import Dashboard from "@uppy/react/dashboard";
import { AlertTriangle, ArrowRight, Check, Copy, KeyRound, Lock, UploadCloud } from "lucide-react";
import { toast } from "sonner";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { copyText } from "@/components/transfers/clipboard";
import { placeOf } from "@/components/transfers/drag";
import { useTransfers } from "@/components/transfers/TransfersProvider";
import { FOLDER_META_KEY, MEDIA_URL_HEADER, ROOT_FOLDER_META } from "@/components/upload/protocol";
import {
  encryptingFileReader,
  planEncryption,
  serverVisibleMeta,
  ENCRYPTED_TUS_CHUNK_BYTES,
  type EncryptionPlan,
} from "@/components/upload/encrypted-source";
import { encryptedLink } from "@/lib/crypto/link";
import { RETRY_DELAYS } from "@/components/upload/uppy-client";

import {
  addEncryptedUpload,
  encryptedEngine,
  encryptedUploadsShown,
  setEncryptedBusy,
  useEncryptedUploads,
} from "../../../encrypted-uploads/store";
import { useEveryFile } from "../../../library/bring-files";
import { ACCOUNT_META_KEY } from "../../../library/upload-engine";
import { UploadDestination } from "../../../library/UploadFolder";
import { useUppyWords } from "../../../library/uppy-words";

import "@uppy/core/css/style.min.css";
import "@uppy/dashboard/css/style.min.css";

/**
 * End-to-end encrypted uploads.
 *
 * ## Why this is a separate engine from the panel's ordinary uploader
 *
 * The app-wide uploader lives in the shell (components/transfers) so a transfer
 * survives navigation, and a file dropped on any page joins one queue. An
 * encrypted transfer cannot have that property and must not pretend to: the key
 * exists only in this tab's memory, deliberately never written to disk, so a
 * reload has nothing to resume WITH. Sharing the shell's queue would mean the
 * dock offering a "retry" that could only ever produce a file nobody can open.
 *
 * So this component owns its own Uppy instance, its own tus plugin and its own
 * lifetime, and the copy says plainly that the page has to stay open. Everything
 * else about the transfer is identical: same endpoint, same chunked PATCHes,
 * same resume-from-the-server's-offset behaviour, same retry schedule.
 *
 * ## Where the encryption is spliced in
 *
 * Nowhere near the bytes, as far as Uppy is concerned. tus-js-client asks a
 * `fileReader` for the bytes of the upload at `[start, end)`, so we hand it a
 * reader that answers with CONTAINER bytes instead of file bytes
 * (components/upload/encrypted-source.ts). Progress, pause, resume, retries and
 * the concurrency limit all keep working because none of them ever look at what
 * the bytes mean.
 *
 * The plan (key + header) is built in a pre-processor, which Uppy awaits before
 * the uploader plugin runs. That is also where the metadata the SERVER sees is
 * swapped for an opaque name and an opaque type, which is why the file list
 * changes the name it shows the moment an upload starts: that is exactly what
 * the server is about to be told, and seeing it is the point.
 */

/** Uppy metadata for this uploader: the two fields tus forwards, and the folder. */
type EncryptedMeta = Meta;

type Events = UppyEventMap<EncryptedMeta, TusBody>;

/**
 * The engine and its two plan indexes, built once and together.
 *
 * Together because the tus file reader closes over one of them: the reader is
 * handed the raw `File` and looks a plan up by object identity, while the
 * success handler only has an Uppy file id. Both must find the SAME plan,
 * because a retry that re-planned would mint a new key and a new header for a
 * container the server is already holding half of, producing a file that
 * decrypts to nothing with either key.
 *
 * Not upstream: nothing about these uploads is left in the browser's storage, and the
 * engine has an id of its own. tus remembers an upload that did not end by the file's
 * name, size and date, for both uploaders alike. The same file picked here after a
 * closed tab went on where the old one had stopped, under a new key: the half that was
 * there belonged to a key that is gone, or to the plain file of the standard uploader.
 * (A retry in this tab still goes on from where it stopped.)
 */
export function createEngine() {
  const byBlob = new WeakMap<Blob, EncryptionPlan>();
  const byId = new Map<string, EncryptionPlan>();
  const uppy = new Uppy<EncryptedMeta, TusBody>({
    id: "encrypted",
    autoProceed: false,
    restrictions: { maxFileSize: null },
  }).use(Tus, {
    endpoint: "/api/files",
    chunkSize: ENCRYPTED_TUS_CHUNK_BYTES,
    // Two at a time rather than three: every chunk costs an AES-GCM pass over
    // 8 MiB before it can be sent, and three of those on a phone starves the
    // main thread of the very frames that draw the progress bar.
    limit: 2,
    retryDelays: RETRY_DELAYS,
    withCredentials: true,
    removeFingerprintOnSuccess: true,
    storeFingerprintForResuming: false,
    // Not upstream, where the server was told all that Uppy knows: of a file that came in a
    // folder that is its path, and with it the very name that is encrypted here.
    allowedMetaFields: ["name", "type", FOLDER_META_KEY, ACCOUNT_META_KEY],
    // The seam. See components/upload/encrypted-source.ts.
    fileReader: encryptingFileReader(byBlob),
  });

  /* Plan every file before the uploader plugin sees it. */
  uppy.addPreProcessor(async (fileIDs: string[]) => {
    for (const id of fileIDs) {
      const file = uppy.getFile(id);
      // Uppy also models remote files, whose `data` is a size and nothing
      // else. There is no local plaintext to encrypt for one of those, and
      // sending it unencrypted under an `.mlenc` name would be a lie, so it
      // is skipped and the file reader refuses it by name below.
      if (!file || !(file.data instanceof Blob)) continue;
      const data = file.data;

      // A retry keeps the original key. Asked by the file and not by its id: the same
      // file picked once more has the id it had before, and no plan for its bytes.
      const plan =
        byBlob.get(data) ??
        (await planEncryption({
          name: (file.meta.name as string) || file.name || "file",
          type: file.type || "application/octet-stream",
          size: file.size ?? 0,
        }));
      byBlob.set(data, plan);
      byId.set(id, plan);

      // What the server is about to be told. Swapped here rather than at
      // selection time so the visitor sees the real name while choosing and
      // the opaque one the instant it becomes the truth.
      const visible = serverVisibleMeta(plan);
      const folder = file.meta[FOLDER_META_KEY] ?? "";
      uppy.setFileMeta(id, { name: visible.name, type: visible.type, [FOLDER_META_KEY]: folder });
    }
  });

  /* Collect links, with the key fragment attached in the browser. */
  const onSuccess: Events["upload-success"] = (file, response) => {
    if (!file) return;
    const plan = byId.get(file.id);
    if (!plan) return;
    let url: string | null = null;
    try {
      // tus answers with no body, so finalize hands the page URL back as a
      // response header on the last PATCH.
      url = response?.body?.xhr?.getResponseHeader(MEDIA_URL_HEADER) ?? null;
    } catch {
      url = null;
    }
    addEncryptedUpload({
      // The same file may be sent twice, and each time it has a key of its own.
      id: plan.storedName,
      name: plan.plainName,
      // Without an address (a proxy that drops the header) the key alone: it exists
      // nowhere else, and the file is in the library.
      link: encryptedLink(url ?? "", plan.encodedKey),
    });
  };
  uppy.on("upload-success", onSuccess);
  // Closing the tab mid-transfer destroys the key: the store says so. Asked of Uppy's
  // own list: an upload that could not be encrypted ends without "complete".
  uppy.on("state-update", (_before, now) =>
    setEncryptedBusy(Object.keys(now.currentUploads).length > 0),
  );

  return { value: uppy, dispose: () => uppy.destroy() };
}

function EncryptedPanel() {
  const t = useTranslations("upload.encrypted");
  const tLibrary = useTranslations("library");
  const { resolvedTheme } = useTheme();

  const { links } = useEncryptedUploads();
  const [copiedId, setCopiedId] = React.useState<string | null>(null);
  const [uppy] = React.useState(() => encryptedEngine(createEngine));
  useUppyWords(uppy);
  React.useEffect(encryptedUploadsShown, []);

  // Of the files that wait here and those to come. One that is being sent has told the
  // server its folder as it began.
  const { target, account } = useTransfers();
  React.useEffect(() => {
    // Empty is the account's default to the server, like nothing at all.
    const folder = target.isDefault ? "" : (target.folderId ?? ROOT_FOLDER_META);
    uppy.setMeta({ [FOLDER_META_KEY]: folder, [ACCOUNT_META_KEY]: account });
  }, [uppy, target, account]);

  const copyOne = React.useCallback(
    async (id: string, link: string, name: string) => {
      if (await copyText(link)) {
        setCopiedId(id);
        window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
      } else {
        toast.error(t("copyFailed"), { description: name });
      }
    },
    [t],
  );

  const copyAll = React.useCallback(async () => {
    const text = links.map((l) => l.link).join("\n");
    if (await copyText(text)) toast.success(t("copiedAll", { count: links.length }));
    else toast.error(t("copyFailed"));
  }, [links, t]);

  const dashboardTheme =
    resolvedTheme === "light" ? "light" : resolvedTheme === "dark" ? "dark" : "auto";

  return (
    <div className="space-y-5" data-no-global-drop>
      <UploadDestination />

      <div className="ring-primary/25 bg-primary/5 rounded-xl p-4 ring-1">
        <div className="flex items-start gap-3">
          <span className="bg-primary/10 text-primary ring-primary/20 grid size-9 shrink-0 place-items-center rounded-lg ring-1">
            <KeyRound className="size-4" />
          </span>
          <div className="min-w-0 space-y-1.5 text-sm">
            <p className="font-medium">{t("deal.title")}</p>
            <ul className="text-muted-foreground list-disc space-y-1 pl-4 text-xs leading-relaxed">
              <li>{t("deal.link")}</li>
              <li>{t("deal.lost")}</li>
              <li>{t("deal.leaks")}</li>
              <li>{t("deal.noPreview")}</li>
              <li>{t("deal.tab")}</li>
            </ul>
          </div>
        </div>
      </div>

      <div className="uppy-dashboard-shell ring-foreground/10 bg-card isolate overflow-hidden rounded-xl shadow-sm ring-1">
        <Dashboard
          uppy={uppy}
          theme={dashboardTheme}
          width="100%"
          height={420}
          proudlyDisplayPoweredByUppy={false}
          note={t("dashboardNote")}
        />
      </div>

      {links.length > 0 ? (
        <div className="ring-primary/20 bg-primary/5 rounded-xl ring-1">
          <div className="border-primary/15 flex flex-wrap items-center justify-between gap-3 border-b px-4 py-3">
            <p className="text-sm font-medium">{t("results.title", { count: links.length })}</p>
            <div className="flex items-center gap-2">
              {links.length > 1 ? (
                <Button variant="outline" size="sm" onClick={() => void copyAll()}>
                  <Copy className="size-4" />
                  {t("results.copyAll")}
                </Button>
              ) : null}
              <Button asChild size="sm">
                <Link href="/dashboard">
                  {t("results.viewFiles")}
                  <ArrowRight className="size-4" />
                </Link>
              </Button>
            </div>
          </div>

          <div className="border-primary/15 flex items-start gap-2 border-b px-4 py-2.5">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-amber-500" aria-hidden />
            <p className="text-muted-foreground text-xs leading-relaxed">{t("results.warning")}</p>
          </div>

          <ul className="divide-primary/10 divide-y">
            {links.map((item) => (
              <li key={item.id} className="flex items-center gap-3 px-4 py-2.5">
                <Lock className="text-primary size-4 shrink-0" aria-hidden />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm">{item.name}</p>
                  <p className="text-muted-foreground truncate font-mono text-xs">{item.link}</p>
                  {item.link.startsWith("#") ? (
                    <p className="text-muted-foreground text-xs">{tLibrary("keyOnly")}</p>
                  ) : null}
                </div>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => void copyOne(item.id, item.link, item.name)}
                  aria-label={t("results.copyOne", { name: item.name })}
                >
                  {copiedId === item.id ? (
                    <Check className="text-primary size-4" />
                  ) : (
                    <Copy className="size-4" />
                  )}
                </Button>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

function PanelSkeleton() {
  const t = useTranslations("upload");
  return (
    <div className="bg-card/40 ring-foreground/5 grid h-[420px] place-items-center rounded-xl border border-dashed ring-1">
      <div className="text-muted-foreground flex flex-col items-center gap-3">
        <UploadCloud className={cn("size-8 animate-pulse")} />
        <p className="text-sm">{t("preparing")}</p>
      </div>
    </div>
  );
}

// ssr:false keeps Uppy and the WebCrypto plumbing out of the prerender. Legal
// here because the surrounding module is already a Client Component.
const LazyEncryptedPanel = nextDynamic(() => Promise.resolve(EncryptedPanel), {
  ssr: false,
  loading: () => <PanelSkeleton />,
});

export function EncryptedUploader() {
  // Not in the panel below: that is still loading while the first file may be on its way.
  // And the engine of the moment: somebody else may have signed in since this was drawn.
  useEveryFile((files) => {
    const uppy = encryptedEngine(createEngine);
    try {
      uppy.addFiles(
        files.map((file) => ({
          name: file.name,
          type: file.type,
          data: file,
          source: "Dashboard",
          meta: { relativePath: placeOf(file) ?? null },
        })),
      );
    } catch {
      // Uppy has said why (the same file twice).
    }
  });
  return <LazyEncryptedPanel />;
}

export default EncryptedUploader;
