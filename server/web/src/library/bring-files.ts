"use client";

/**
 * Not upstream: two ways for files to come in, beside the panel's drop zone.
 *
 * - `PasteUpload`: what was copied on the computer (a screenshot, files, a browser's "Copy
 *   image") is uploaded by pasting it on any page of the panel, as if it had been dropped
 *   there. The upload page says so ("Drop anywhere"), but upstream takes a paste inside
 *   Uppy's own window only.
 * - `useEveryFile`: while the end-to-end encrypted uploader is on the screen, what is dropped
 *   or pasted anywhere on the page is for it. Upstream's drop zone took a file that landed
 *   beside Uppy's window, on the sidebar say, and sent it as it was, unencrypted; and beside
 *   the window but inside the uploader nobody took it, so the browser opened the file in
 *   place of the panel, and the keys of the uploads before it were gone.
 */
import { useEffect, useLayoutEffect, useRef } from "react";
import { useTranslations } from "next-intl";
import { filesFromDrop, isExemptTarget, isExternalFileDrag } from "@/components/transfers/drag";
import { useTransfers } from "@/components/transfers/TransfersProvider";

type Take = (files: File[]) => void;

/** Where a paste is somebody else's: a field, and any page behind an open dialog. */
const FIELD = 'input, textarea, select, [contenteditable]:not([contenteditable="false"])';
const DIALOG = '[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]';

const element = (target: EventTarget | null) => (target instanceof Element ? target : null);
/** In Uppy's own window, which takes what lands there itself. */
const isUppys = (target: EventTarget | null) => Boolean(element(target)?.closest(".uppy-Dashboard"));

/** `2026-12-22 23.05.12`, by the reader's clock. */
function now(): string {
  const at = new Date();
  const two = (n: number) => String(n).padStart(2, "0");
  const day = [at.getFullYear(), two(at.getMonth() + 1), two(at.getDate())].join("-");
  return `${day} ${[at.getHours(), at.getMinutes(), at.getSeconds()].map(two).join(".")}`;
}

/**
 * The files of a paste that is meant for the page. None when it is Uppy's: that takes one
 * that lands in its window, and one that lands anywhere while its window has the focus. And
 * none when it is text: a table or a page copied in an office program brings a picture of
 * itself along. Browsers call every copied picture `image.png`, so it is given a name that
 * says when it came.
 */
function pastedFiles(event: ClipboardEvent, word: string): File[] {
  const data = event.clipboardData;
  if (event.defaultPrevented || isUppys(event.target) || isUppys(document.activeElement)) return [];
  if (!data || element(event.target)?.closest(FIELD) || document.querySelector(DIALOG)) return [];
  const html = data.getData("text/html");
  if (html && new DOMParser().parseFromString(html, "text/html").body.textContent?.trim()) return [];
  return Array.from(data.files, (file) => {
    const unnamed = /^image(\.\w+)$/.exec(file.name);
    return unnamed ? new File([file], `${word} ${now()}${unnamed[1]}`, { type: file.type }) : file;
  });
}

/** What the listeners below use, as the last render had it. */
function useLatest(take: Take) {
  const t = useTranslations("library");
  const latest = useRef({ take, word: "" });
  useLayoutEffect(() => {
    latest.current = { take, word: t("pasted") };
  });
  return latest;
}

/** In the panel's layout, beside the zone that takes what is dropped. */
export function PasteUpload(): null {
  const { startFiles } = useTransfers();
  const latest = useLatest((files) => void startFiles(files));
  useEffect(() => {
    const paste = (event: ClipboardEvent) => {
      if (isExemptTarget(event.target)) return;
      const files = pastedFiles(event, latest.current.word);
      if (files.length === 0) return;
      event.preventDefault();
      latest.current.take(files);
    };
    window.addEventListener("paste", paste);
    return () => window.removeEventListener("paste", paste);
  }, [latest]);
  return null;
}

/**
 * Every file that is dropped or pasted on the page, but for those Uppy's window takes
 * itself. The listeners are the document's: the panel's own, which would send the files as
 * they are, are the window's, and hear nothing as long as these are there.
 */
export function useEveryFile(take: Take): void {
  const latest = useLatest(take);
  // Not after the next paint: a paste may be there before it.
  useLayoutEffect(() => {
    const drag = (event: DragEvent) => {
      if (!isExternalFileDrag(event.dataTransfer)) return;
      event.stopPropagation();
      if (isUppys(event.target)) return;
      event.preventDefault();
      if (event.type !== "drop") return;
      void filesFromDrop(event.dataTransfer).then((files) => files.length > 0 && latest.current.take(files));
    };
    const paste = (event: ClipboardEvent) => {
      event.stopPropagation();
      const files = pastedFiles(event, latest.current.word);
      if (files.length === 0) return;
      event.preventDefault();
      latest.current.take(files);
    };
    const drags = ["dragenter", "dragover", "dragleave", "drop"] as const;
    for (const name of drags) document.addEventListener(name, drag);
    document.addEventListener("paste", paste);
    return () => {
      for (const name of drags) document.removeEventListener(name, drag);
      document.removeEventListener("paste", paste);
    };
  }, [latest]);
}
