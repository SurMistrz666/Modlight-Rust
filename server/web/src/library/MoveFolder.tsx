"use client";

/**
 * Not upstream: a folder can be moved into another one, by dragging it there or from its menu.
 * The server always could (`moveFolder`, `PATCH /api/folders`) and nothing in the panel asked
 * it to: for a folder made in the wrong place a new one had to be made, its files moved and
 * the old one deleted, and its public address went with it.
 */
import {
  cloneElement,
  type ComponentProps,
  type DragEvent,
  type ReactElement,
  useCallback,
  useRef,
  useState,
  useTransition,
} from "react";
import dynamic from "next/dynamic";
import { useRouter } from "next/navigation";
import { useTranslations } from "next-intl";
import { toast } from "sonner";
import { cn } from "@/lib/utils";
import { moveFolder } from "@/app/actions/folders";

/** `MAX_FOLDER_DEPTH` in server/src/folders.rs. */
export const DEEPEST = 8;

export interface FolderToMove {
  id: string;
  name: string;
  parentId: string | null;
}

/** Where a folder goes: into another one, or to the top level (`null`). */
export interface Place {
  id: string | null;
  name: string;
}

// ── Moving ──────────────────────────────────────────────────────────────────

/** Moves a folder, says where it is now, and offers to take that back. */
export function useMoveFolder(): { move: (folder: FolderToMove, to: Place) => void; moving: boolean } {
  const t = useTranslations("library.moveFolder");
  const tLibrary = useTranslations("library");
  const router = useRouter();
  const [moving, start] = useTransition();

  /** The refusals of `move_folder_for` (server/src/folders.rs), in the reader's language. */
  const refused = useCallback(
    (error: unknown) => {
      const why = error instanceof Error ? error.message : "";
      if (why.includes("nested at most")) return t("deepest", { limit: DEEPEST });
      if (why.includes("inside itself")) return t("inside");
      return t(why === "Folder not found" ? "gone" : "failed");
    },
    [t],
  );

  const move = useCallback(
    (folder: FolderToMove, to: Place) => {
      const go = (parentId: string | null, done: () => void) =>
        start(async () => {
          try {
            await moveFolder(folder.id, parentId);
            done();
          } catch (error) {
            toast.error(refused(error));
          }
          router.refresh();
        });
      const { name } = folder;
      go(to.id, () =>
        toast.success(to.id === null ? t("doneTop", { name }) : t("done", { name, folder: to.name }), {
          duration: 10_000,
          action: {
            label: tLibrary("undo"),
            onClick: () => go(folder.parentId, () => toast.success(t("back", { name }))),
          },
        }),
      );
    },
    [refused, router, t, tLibrary],
  );
  return { move, moving };
}

// ── The window ──────────────────────────────────────────────────────────────

/** The window that moves files (FileMenu.tsx), which a page may not have loaded. */
const Dialog = dynamic(() => import("@/components/dashboard/FileMenu").then((module) => module.MoveToFolderDialog));

/** "Move to…" of `folder`; closed while that is null. */
export function MoveFolderDialog({
  folder,
  onClose,
  onMove,
}: {
  folder: FolderToMove | null;
  onClose: () => void;
  onMove: (folder: FolderToMove, to: Place) => void;
}) {
  // It keeps its words while it fades away.
  const shown = useRef(folder);
  if (folder) shown.current = folder;
  const of = shown.current;
  if (!of) return null;
  return (
    <Dialog
      open={folder !== null}
      onOpenChange={(open) => !open && onClose()}
      ids={[]}
      currentFolderId={of.parentId}
      label={of.name}
      folderToMove={of}
      onMoveFolder={(to) => onMove(of, to)}
    />
  );
}

// ── Dragging ────────────────────────────────────────────────────────────────

/** A type of its own, as dragged files have: before the drop a page may read types alone. */
const TYPE = "application/x-modlight-folder";

/** The folder being dragged and, as far as is known, the folders in it. */
let dragged: { folder: FolderToMove; inside: ReadonlySet<string> } | null = null;

export function startFolderDrag(e: DragEvent, folder: FolderToMove, inside: Iterable<string> = []): void {
  dragged = { folder, inside: new Set(inside) };
  e.dataTransfer.setData(TYPE, folder.id);
  e.dataTransfer.setData("text/plain", folder.name);
  e.dataTransfer.effectAllowed = "move";
}

export function endFolderDrag(): void {
  dragged = null;
}

/** The dragged folder, when it can go to this place, which lies in the folders `above`. Not
 *  into itself or a folder of its own, and where it is already nothing would happen. */
export function folderFor(e: DragEvent, place: string | null, above: readonly string[] = []): FolderToMove | null {
  if (!dragged || !Array.from(e.dataTransfer.types).includes(TYPE)) return null;
  const { folder, inside } = dragged;
  if (place === folder.parentId || place === folder.id || above.includes(folder.id)) return null;
  return place !== null && inside.has(place) ? null : folder;
}

/** What a place needs to take a dragged folder; `over` while one that can go there is above it. */
export function useFolderDrop(place: string | null, onDropFolder: (folder: FolderToMove) => void) {
  const [over, setOver] = useState(false);
  const depth = useRef(0);
  return {
    over,
    handlers: {
      onDragEnter: (e: DragEvent) => {
        if (!folderFor(e, place)) return;
        depth.current += 1;
        setOver(true);
      },
      onDragLeave: () => {
        depth.current = Math.max(0, depth.current - 1);
        if (depth.current === 0) setOver(false);
      },
      onDragOver: (e: DragEvent) => {
        if (!folderFor(e, place)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
      },
      onDrop: (e: DragEvent) => {
        depth.current = 0;
        setOver(false);
        const folder = folderFor(e, place);
        if (!folder) return;
        e.preventDefault();
        e.stopPropagation();
        endFolderDrag();
        onDropFolder(folder);
      },
    },
  };
}

/** A tile among the folders: it can be dragged, and it takes another folder. With one above it
 *  its card looks chosen, which every skin shows. */
export function FolderTile({
  folder,
  onDropFolder,
  children,
  ...props
}: Omit<ComponentProps<"div">, "children"> & {
  folder: FolderToMove;
  onDropFolder: (folder: FolderToMove, to: Place) => void;
  children: ReactElement<{ selected?: boolean }>;
}) {
  const { over, handlers } = useFolderDrop(folder.id, (dropped) => onDropFolder(dropped, folder));
  return (
    <div
      {...props}
      {...handlers}
      draggable
      onDragStart={(e) => startFolderDrag(e, folder)}
      onDragEnd={endFolderDrag}
    >
      {cloneElement(children, { selected: over || children.props.selected })}
    </div>
  );
}

/** A folder in the line above the tiles: one of them goes up when it is dropped there. */
export function FolderCrumb({ to, className, ...props }: ComponentProps<"span"> & { to: Place }) {
  const { move } = useMoveFolder();
  const { over, handlers } = useFolderDrop(to.id, (folder) => move(folder, to));
  return (
    <span
      {...props}
      {...handlers}
      className={cn("-mx-1 rounded px-1", className, over && "ring-primary bg-primary/10 ring-2")}
    />
  );
}
