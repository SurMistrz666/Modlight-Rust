"use client";

/**
 * Not upstream, where every file of a dropped folder went into the one that was open, all of
 * them side by side: the folders it is made of can be kept. The panel asks. Forty new folders
 * in the library are as unwelcome to some as 600 loose photos are to others.
 *
 * It asks as an upload begins, in an Uppy pre-processor: files from both ways in pass there,
 * a drop anywhere in the panel and Uppy's own window on the upload page. The folders are made
 * after the question about files that are in the library already, so that none is made for
 * files that stay out. The encrypted uploader does not ask: its files hide their names from
 * the server, which could read those of their folders.
 */
import { type RefObject, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useLocale, useTranslations } from "next-intl";
import { Folder, FolderTree } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { FOLDER_META_KEY, ROOT_FOLDER_META } from "@/components/upload/protocol";
import type { ModlightUppy } from "@/components/upload/uppy-client";
import { makeFolders } from "./actions";

/** `FOLDERS_AT_ONCE` and `MAX_FOLDER_DEPTH` in server/src/folders.rs. */
const AT_ONCE = 500;
const DEEPEST = 8;

type Choice = "keep" | "flat" | "cancel";
/** What came: every folder by its path, with the number of files right in it. */
type Came = Map<string, number>;
type Question = { came: Came; answer: (choice: Choice) => void };
type Step = (ids: string[]) => Promise<void>;

/** `Holidays/Rome` of `Holidays/Rome/1.jpg`; empty for a file that came by itself. */
function folderOf(file: { meta: Record<string, unknown> }): string {
  const place = file.meta.relativePath;
  return typeof place === "string" ? place.split("/").filter(Boolean).slice(0, -1).join("/") : "";
}

function countFolders(paths: string[]): Came {
  const came: Came = new Map();
  for (const path of paths) {
    const names = path.split("/");
    names.forEach((_, i) => {
      const folder = names.slice(0, i + 1).join("/");
      came.set(folder, (came.get(folder) ?? 0) + (folder === path ? 1 : 0));
    });
  }
  return came;
}

/** `step`, before every upload of `uppy`. Steps run in the order of these hooks. */
export function usePreProcessor(uppy: ModlightUppy | null, step: Step): void {
  const latest = useRef(step);
  useLayoutEffect(() => {
    latest.current = step;
  });
  useEffect(() => {
    if (!uppy) return;
    const run: Step = (ids) => latest.current(ids);
    uppy.addPreProcessor(run);
    return () => {
      uppy.removePreProcessor(run);
    };
  }, [uppy]);
}

/** The two steps, and the question of the first. It waits for the answer to `last`, the
 *  question the panel has asked last, and becomes that. */
export function useKeptFolders(
  uppy: ModlightUppy | null,
  last: RefObject<Promise<unknown>>,
): { ask: Step; make: Step; question: Question | null } {
  const t = useTranslations("library.keep");
  const [question, setQuestion] = useState<Question | null>(null);
  /** Files somebody has been asked about: a second try does not ask again. */
  const asked = useRef(new Set<string>());
  /** The files whose folder is to be made, by its path. */
  const plan = useRef(new Map<string, string>());
  const open = useRef<((choice: Choice) => void) | null>(null);
  const gone = useRef(false);

  useEffect(() => {
    // Nobody is left to answer. The files were to be sent, so they are, as upstream does.
    gone.current = false;
    return () => {
      gone.current = true;
      open.current?.("flat");
    };
  }, []);

  useEffect(() => {
    if (!uppy) return;
    const forget = (file?: { id: string }) => {
      if (!file) return;
      asked.current.delete(file.id);
      plan.current.delete(file.id);
    };
    uppy.on("file-removed", forget);
    return () => {
      uppy.off("file-removed", forget);
    };
  }, [uppy]);

  const ask = useCallback<Step>(
    async (ids) => {
      if (!uppy) return;
      const files = uppy.getFilesByIds(ids).filter((file) => file && !asked.current.has(file.id) && folderOf(file));
      if (files.length === 0) return;
      for (const file of files) asked.current.add(file.id);
      const came = countFolders(files.map(folderOf));
      const answered = last.current.then(
        () =>
          new Promise<Choice>((resolve) => {
            if (gone.current) return resolve("flat");
            const answer = (choice: Choice) => {
              open.current = null;
              setQuestion(null);
              resolve(choice);
            };
            open.current = answer;
            setQuestion({ came, answer });
          }),
      );
      last.current = answered;
      const choice = await answered;
      if (choice === "cancel") uppy.removeFiles(ids);
      if (choice !== "keep") return;
      for (const file of files) plan.current.set(file.id, folderOf(file));
    },
    [uppy, last],
  );

  const make = useCallback<Step>(
    async (ids) => {
      if (!uppy) return;
      // By the folder they are to go into: the page may have been another one for some.
      const batches = new Map<string, string[]>();
      for (const file of uppy.getFilesByIds(ids)) {
        if (!file || !plan.current.has(file.id)) continue;
        const into = String(file.meta[FOLDER_META_KEY] ?? "");
        batches.set(into, [...(batches.get(into) ?? []), file.id]);
      }
      for (const [into, batch] of batches) {
        const paths = [...new Set(batch.map((id) => plan.current.get(id) ?? ""))];
        const answer = await makeFolders(into, paths).catch(() => null);
        // In one piece: Uppy copies its whole list for every file it is told of.
        const files = { ...uppy.getState().files };
        for (const id of batch) {
          const file = files[id];
          if (!file) continue;
          if (answer?.ok) {
            const folder = answer.ids[paths.indexOf(plan.current.get(id) ?? "")] ?? ROOT_FOLDER_META;
            files[id] = { ...file, meta: { ...file.meta, [FOLDER_META_KEY]: folder } };
            plan.current.delete(id);
          } else {
            // Not sent anywhere else. "Retry" comes through here again.
            files[id] = { ...file, error: t("failed") };
          }
        }
        uppy.setState(answer?.ok ? { files } : { files, error: t("failed") });
      }
    },
    [uppy, t],
  );

  return { ask, make, question };
}

/** `above`: how many folders deep the one is that they go into. */
export function KeepFoldersDialog({ question, above }: { question: Question | null; above: number }) {
  // It keeps its words while it fades away.
  const shown = useRef(question);
  if (question) shown.current = question;
  return (
    <Dialog open={question !== null} onOpenChange={(open) => !open && question?.answer("cancel")}>
      <DialogContent className="sm:max-w-lg">
        {shown.current ? <Ask {...shown.current} above={above} /> : null}
      </DialogContent>
    </Dialog>
  );
}

function Ask({ came, answer, above }: Question & { above: number }) {
  const t = useTranslations("library.keep");
  const tCommon = useTranslations("common");
  const locale = useLocale();
  const rows = useMemo(() => {
    const { compare } = new Intl.Collator(locale, { numeric: true });
    const order = (a: string[], b: string[]): number => {
      const differs = a.findIndex((name, i) => name !== b[i]);
      return differs < 0 || differs >= b.length ? a.length - b.length : compare(a[differs], b[differs]);
    };
    return [...came].map(([path, count]) => ({ path, names: path.split("/"), count })).sort((a, b) => order(a.names, b.names));
  }, [came, locale]);
  const files = rows.reduce((sum, row) => sum + row.count, 0);
  const tooMany = rows.length > AT_ONCE;
  const tooDeep = rows.some((row) => above + row.names.length > DEEPEST);
  return (
    <>
      <DialogHeader>
        <div className="bg-primary/10 text-primary mb-1 grid size-10 place-items-center rounded-lg">
          <FolderTree className="size-5" />
        </div>
        <DialogTitle>{t("title")}</DialogTitle>
        <DialogDescription>{t("body", { files, folders: rows.length })}</DialogDescription>
      </DialogHeader>
      <ul className="ring-foreground/10 max-h-60 overflow-y-auto rounded-lg p-1.5 text-sm ring-1">
        {rows.slice(0, AT_ONCE).map(({ path, names, count }) => (
          <li
            key={path}
            className="flex items-center gap-2 px-1.5 py-1"
            style={{ paddingLeft: `${0.375 + Math.min(names.length - 1, DEEPEST) * 1.125}rem` }}
          >
            <Folder className="text-muted-foreground size-4 shrink-0" />
            <span className="min-w-0 flex-1 truncate" title={path}>
              {names[names.length - 1]}
            </span>
            {count > 0 ? (
              <span className="text-muted-foreground shrink-0 text-xs">{t("files", { count })}</span>
            ) : null}
          </li>
        ))}
      </ul>
      <p className="text-muted-foreground text-xs">
        {tooMany ? t("tooMany", { limit: AT_ONCE }) : t("hint")} {tooDeep && !tooMany ? t("tooDeep", { limit: DEEPEST }) : null}
      </p>
      <DialogFooter>
        <Button variant="ghost" onClick={() => answer("cancel")}>
          {tCommon("cancel")}
        </Button>
        <Button variant="outline" onClick={() => answer("flat")}>
          {t("flat")}
        </Button>
        <Button disabled={tooMany} onClick={() => answer("keep")}>
          {t("keep")}
        </Button>
      </DialogFooter>
    </>
  );
}
