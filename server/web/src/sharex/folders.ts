/** The folder list of the `folders.listFolders` action, in tree order. */

export interface FolderRow {
  id: string;
  parentId: string | null;
  name: string;
}

export interface FolderChoice {
  id: string;
  name: string;
  depth: number;
}

/** Parents before children, siblings by name; a folder whose parent is gone is shown at the root. */
export function folderChoices(rows: readonly FolderRow[]): FolderChoice[] {
  const ids = new Set(rows.map((r) => r.id));
  const byParent = new Map<string | null, FolderRow[]>();
  for (const row of rows) {
    const key = row.parentId && ids.has(row.parentId) ? row.parentId : null;
    byParent.set(key, [...(byParent.get(key) ?? []), row]);
  }
  const out: FolderChoice[] = [];
  const seen = new Set<string>();
  const walk = (parent: string | null, depth: number) => {
    const byName = (a: FolderRow, b: FolderRow) => a.name.localeCompare(b.name, undefined, { numeric: true });
    const children = [...(byParent.get(parent) ?? [])].sort(byName);
    for (const row of children) {
      if (seen.has(row.id)) continue;
      seen.add(row.id);
      out.push({ id: row.id, name: row.name, depth });
      walk(row.id, depth + 1);
    }
  };
  walk(null, 0);
  // Folders that only contain each other (a cycle) hang off no root.
  for (const row of rows) {
    if (!seen.has(row.id)) {
      seen.add(row.id);
      out.push({ id: row.id, name: row.name, depth: 0 });
    }
  }
  return out;
}
