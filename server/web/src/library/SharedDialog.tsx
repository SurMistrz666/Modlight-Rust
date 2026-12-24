"use client";

/**
 * Not upstream: what other apps of a phone share with the panel once it is on the home screen
 * ("Share", then Modlight; Android). It is shown before anything of it leaves the phone, with the
 * folder it is to go to: a finger slips, and the page of a stranger can post a form to the same
 * address.
 *
 * Files stay kept on the phone until they have arrived or are called off. The next share opens
 * the panel anew, in the middle of an upload perhaps, and that goes on where it was.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { ClipboardPaste, Copy, FileIcon, Link2, Share2, UploadCloud } from "lucide-react";
import { toast } from "sonner";
import type { UppyEventMap } from "@uppy/core";
import type { TusBody } from "@uppy/tus";
import { createPaste } from "@/app/actions/pastes";
import { createShortLink } from "@/app/actions/shortlinks";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useTransfers } from "@/components/transfers/TransfersProvider";
import { ROOT_FOLDER_META } from "@/components/upload/protocol";
import type { ModlightMeta } from "@/components/upload/uppy-client";
import { humanFileSize } from "@/lib/format";
import { colourWindow, receiveShared } from "./install";
import { canShare, share } from "./share";
import { DEFAULT, FolderChoice, NONE } from "./UploadFolder";
import { forgetShared, readShared, sending, type Shared, type Words } from "./shared";

/** What the worker says at the end of the address (server/public/share-target.js), and what the
 *  server says when there was no worker yet (server/src/routes/install.rs). */
const ANSWERS = ["#shared", "#share-again", "#not-shared"];
/** As many files are shown one by one. */
const ROWS = 5;

/** In the panel's layout. */
export function SharedDialog() {
  const t = useTranslations("library.shared");
  const { account, startFiles, uppy } = useTransfers();
  const [things, setThings] = useState<Shared | null>(null);
  const [said, setSaid] = useState("");

  useEffect(() => receiveShared(), []);
  useEffect(() => colourWindow(), []);

  useEffect(() => {
    const { hash, pathname, search } = window.location;
    if (ANSWERS.includes(hash)) {
      setSaid(hash);
      // A reload does not say it again.
      window.history.replaceState(window.history.state, "", pathname + search);
    }
    let gone = false;
    readShared(account).then(
      (found) => !gone && (found.files.length > 0 || found.words) && setThings(found),
      (error: unknown) => {
        console.error(error);
        if (!gone) setSaid("#not-shared");
      },
    );
    return () => {
      gone = true;
    };
  }, [account]);

  useEffect(() => {
    if (said === "#share-again") toast.message(t("again"), { id: "shared", duration: 30_000 });
    if (said === "#not-shared") toast.error(t("failed"), { id: "shared", duration: 30_000 });
  }, [said, t]);

  useEffect(() => {
    if (!uppy) return;
    type Taken = Parameters<UppyEventMap<ModlightMeta, TusBody>["file-removed"]>[0] | undefined;
    const forget = (file: Taken) => void (file?.data && forgetShared([file.data]));
    uppy.on("upload-success", forget);
    uppy.on("file-removed", forget);
    return () => {
      uppy.off("upload-success", forget);
      uppy.off("file-removed", forget);
    };
  }, [uppy]);

  // It keeps what it shows while it fades away.
  const last = useRef<Shared>({ files: [], words: null });
  if (things) last.current = things;
  const { files, words } = last.current;
  /** Files and a text, shared one after the other, are two questions. */
  const afterFiles = () => setThings(words && { files: [], words });
  return (
    // Closed without an answer it comes back with the next page: nothing is lost by a slip.
    <Dialog open={things !== null} onOpenChange={(open) => !open && setThings(null)}>
      <DialogContent
        onOpenAutoFocus={(event) => {
          // The list of folders is the first thing in it, and would look chosen on a phone.
          event.preventDefault();
          (event.currentTarget as HTMLElement).focus();
        }}
      >
        {files.length > 0 ? (
          <Files
            files={files}
            onDrop={() => {
              void forgetShared(files);
              afterFiles();
            }}
            onSend={(folder) => {
              sending(files);
              void startFiles(files, folder);
              afterFiles();
            }}
          />
        ) : words ? (
          <Text
            words={words}
            onDrop={() => {
              void forgetShared([words]);
              setThings(null);
            }}
          />
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

function Files({ files, onSend, onDrop }: { files: File[]; onSend: (folder: string) => void; onDrop: () => void }) {
  const t = useTranslations("library.shared");
  const { folders } = useTransfers();
  const [folder, setFolder] = useState(DEFAULT);
  const more = files.length - ROWS;
  const size = files.reduce((sum, file) => sum + file.size, 0);
  return (
    <>
      <DialogHeader className="pr-8">
        <DialogTitle>{t("files", { count: files.length })}</DialogTitle>
        <DialogDescription>{t("notYet", { size: humanFileSize(size) })}</DialogDescription>
      </DialogHeader>
      <ul className="space-y-2">
        {files.slice(0, more > 1 ? ROWS : ROWS + 1).map((file, i) => (
          <Row key={i} file={file} />
        ))}
        {more > 1 ? <li className="text-muted-foreground text-sm">{t("more", { count: more })}</li> : null}
      </ul>
      {folders.length > 0 ? <FolderChoice value={folder} onChange={setFolder} className="w-full sm:max-w-none" /> : null}
      <DialogFooter>
        <Button type="button" variant="outline" className="max-sm:h-11" onClick={onDrop}>
          {t("drop")}
        </Button>
        <Button
          type="button"
          className="max-sm:h-11"
          onClick={() => onSend(folder === DEFAULT ? "" : folder === NONE ? ROOT_FOLDER_META : folder)}
        >
          <UploadCloud /> {t("send")}
        </Button>
      </DialogFooter>
    </>
  );
}

function Row({ file }: { file: File }) {
  const picture = useMemo(() => (file.type.startsWith("image/") ? URL.createObjectURL(file) : null), [file]);
  // A photo no browser shows (HEIC) is still a file.
  const [broken, setBroken] = useState(false);
  useEffect(() => () => void (picture && URL.revokeObjectURL(picture)), [picture]);
  return (
    <li className="flex min-w-0 items-center gap-3">
      <span className="bg-muted text-muted-foreground grid size-10 shrink-0 place-items-center overflow-hidden rounded-md">
        {picture && !broken ? (
          <img src={picture} alt="" className="size-full object-cover" onError={() => setBroken(true)} />
        ) : (
          <FileIcon className="size-4" aria-hidden />
        )}
      </span>
      <span className="min-w-0 flex-1 truncate text-sm">{file.name}</span>
      <span className="text-muted-foreground shrink-0 text-xs tabular-nums">{humanFileSize(file.size)}</span>
    </li>
  );
}

/** A page is shared as its address, in the text as a rule, with its title beside it. */
function Text({ words, onDrop }: { words: Words; onDrop: () => void }) {
  const t = useTranslations("library.shared");
  const tCommon = useTranslations("common");
  const tLibrary = useTranslations("library");
  const tLinks = useTranslations("links");
  const router = useRouter();
  const [busy, setBusy] = useState(false);
  const [made, setMade] = useState<{ url: string; published?: boolean } | null>(null);
  // A sentence may end with it.
  const inText = /https?:\/\/[^\s<>"]*[^\s<>".,;:!?'”»]/i.exec(words.text)?.[0] ?? "";
  const address = words.url || inText;
  const text = [words.text, words.url].filter((part, i, all) => part && all.indexOf(part) === i).join("\n");
  const content = text || words.title;
  const isLink = address !== "" && address === text;

  async function make(what: () => Promise<typeof made>) {
    setBusy(true);
    try {
      const link = await what();
      if (!link) return;
      setMade(link);
      void forgetShared([words]);
      router.refresh();
    } catch {
      toast.error(t("notMade"));
    } finally {
      setBusy(false);
    }
  }
  const shorten = async () => {
    const link = await createShortLink({ target: address });
    if (link.ok) return link;
    toast.error(tLinks(`issue.${link.reason}`));
    return null;
  };
  const paste = async () => {
    const pasted = await createPaste({ content, title: words.title || undefined });
    // As the page of a new paste says it (server/src/actions/pastes.rs).
    const { refused } = pasted as { refused?: "quota" | "tooLong" };
    if (!refused) return pasted;
    toast.error(tLibrary(refused === "quota" ? "pasteNoSpace" : "pasteTooLong"));
    return null;
  };

  if (made) return <Made {...made} onDone={onDrop} />;
  return (
    <>
      <DialogHeader className="min-w-0 pr-8">
        <DialogTitle>{t(isLink ? "link" : "text")}</DialogTitle>
        {words.title && words.title !== content ? (
          <DialogDescription className="truncate">{words.title}</DialogDescription>
        ) : null}
      </DialogHeader>
      <p className="bg-muted max-h-48 overflow-y-auto rounded-md p-3 text-sm break-words whitespace-pre-wrap">{content}</p>
      <DialogFooter>
        <Button type="button" variant="outline" className="max-sm:h-11" onClick={onDrop} disabled={busy}>
          {tCommon("cancel")}
        </Button>
        <Button
          type="button"
          variant={isLink ? "outline" : "default"}
          className="max-sm:h-11"
          onClick={() => void make(paste)}
          disabled={busy}
        >
          <ClipboardPaste /> {t("paste")}
        </Button>
        {address ? (
          <Button
            type="button"
            variant={isLink ? "default" : "outline"}
            className="max-sm:h-11"
            onClick={() => void make(shorten)}
            disabled={busy}
          >
            <Link2 /> {t("shorten")}
          </Button>
        ) : null}
      </DialogFooter>
    </>
  );
}

/** The link that came of it. A phone hands it on itself. */
function Made({ url, published, onDone }: { url: string; published?: boolean; onDone: () => void }) {
  const t = useTranslations("library.shared");
  const tPaste = useTranslations("paste");
  const tQr = useTranslations("library.qr");
  const tCommon = useTranslations("common");
  async function copy() {
    try {
      await navigator.clipboard.writeText(url);
      toast.success(tQr("copied"));
      onDone();
    } catch {
      toast.error(tQr("notCopied"));
    }
  }
  return (
    <>
      <DialogHeader className="pr-8">
        <DialogTitle>{t("made")}</DialogTitle>
        <DialogDescription className="font-mono text-xs break-all select-all">{url}</DialogDescription>
      </DialogHeader>
      {published === false ? <p className="text-sm">{tPaste("successPrivate")}</p> : null}
      <DialogFooter>
        <Button type="button" variant="outline" className="max-sm:h-11" onClick={onDone}>
          {tCommon("close")}
        </Button>
        {canShare() ? (
          <Button type="button" variant="outline" className="max-sm:h-11" onClick={() => share([url])}>
            <Share2 /> {t("share")}
          </Button>
        ) : null}
        <Button type="button" className="max-sm:h-11" onClick={() => void copy()}>
          <Copy /> {tQr("copy")}
        </Button>
      </DialogFooter>
    </>
  );
}
