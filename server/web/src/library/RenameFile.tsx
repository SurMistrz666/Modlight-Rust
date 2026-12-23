"use client";

/**
 * Not upstream, where a file is called for good what it was called when it was sent: another
 * name for one file, from its menu, from its details and with F2 (as in the folders). Its
 * links stay as they are. The extension is what the file is, and the server keeps it, so it
 * stands beside the field and not in it.
 */
import { useRouter } from "next/navigation";
import { useEffect, useRef, useState, useTransition } from "react";
import { useTranslations } from "next-intl";
import { Check, Loader2 } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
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
import type { FileItem } from "@/components/dashboard/types";
import { renameFile } from "./actions";

/** The column's length (`FILENAME_MAX` in server/src/media/paths.rs). */
const LONGEST = 512;

/** A name in two: what can be typed, and the extension with its dot. `.env` has none. */
export function splitName(name: string): [stem: string, ext: string] {
  const ext = /(?:\.tar)?\.[a-z0-9]+$/i.exec(name)?.[0] ?? "";
  return ext.length < name.length ? [name.slice(0, name.length - ext.length), ext] : [name, ""];
}

type Named = Pick<FileItem, "id" | "filename">;

/** Open while there is a file. */
export function RenameFileDialog({ item, onClose }: { item: Named | null; onClose: () => void }) {
  return (
    <Dialog open={item !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-md">
        {/* Of its own, so that it starts with the name the file has when it is opened (and
            keeps it while the dialog fades away). */}
        <RenameForm item={item ?? { id: "", filename: "" }} onDone={onClose} />
      </DialogContent>
    </Dialog>
  );
}

function RenameForm({ item, onDone }: { item: Named; onDone: () => void }) {
  const t = useTranslations("library.rename");
  const tCommon = useTranslations("common");
  const router = useRouter();
  const [[start, ext]] = useState(() => splitName(item.filename));
  const [value, setValue] = useState(start);
  const [refused, setRefused] = useState<string | null>(null);
  const [pending, startTransition] = useTransition();
  useEffect(() => setRefused(null), [value]);
  // Typing replaces the old name.
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.select(), []);

  const typed = value.trim();
  // Typed with its extension: once is enough.
  const whole = ext !== "" && typed.toLowerCase().endsWith(ext.toLowerCase());
  const named = whole ? typed : typed + ext;
  const empty = /^[.\s]*$/.test(whole ? typed.slice(0, -ext.length) : typed);
  const wrong = /[/\\]/.test(typed) ? t("characters") : refused;

  function save() {
    if (empty || wrong || pending) return;
    if (named === item.filename) return onDone();
    startTransition(async () => {
      const answer = await renameFile(item.id, named).catch(() => null);
      if (answer?.ok) {
        toast.success(t("done", { name: answer.filename }));
        onDone();
        router.refresh();
        return;
      }
      const error = answer?.error;
      setRefused(
        error === "not-found"
          ? t("gone")
          : error === "name-too-long"
            ? t("long", { limit: LONGEST })
            : error === "invalid-name"
              ? t("characters")
              : t("failed"),
      );
    });
  }

  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <DialogHeader>
        <DialogTitle>{tCommon("rename")}</DialogTitle>
        <DialogDescription>{t("hint")}</DialogDescription>
      </DialogHeader>
      <div className="flex flex-col gap-2">
        <Label htmlFor="rename-file">{t("label")}</Label>
        <div className="flex items-center gap-2">
          <Input
            ref={field}
            id="rename-file"
            value={value}
            onChange={(e) => setValue(e.target.value)}
            maxLength={LONGEST - ext.length}
            aria-invalid={wrong ? true : undefined}
            aria-describedby={wrong ? "rename-file-wrong" : undefined}
            autoComplete="off"
            spellCheck={false}
            autoFocus
            className="flex-1"
          />
          {ext ? <span className="text-muted-foreground shrink-0 text-sm">{ext}</span> : null}
        </div>
        {wrong ? (
          <p id="rename-file-wrong" role="alert" className="text-destructive text-xs">
            {wrong}
          </p>
        ) : null}
      </div>
      <DialogFooter showCloseButton>
        <Button type="submit" disabled={pending || empty || Boolean(wrong)}>
          {pending ? <Loader2 className="size-4 animate-spin" /> : <Check className="size-4" />}
          {tCommon("save")}
        </Button>
      </DialogFooter>
    </form>
  );
}
