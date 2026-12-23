/**
 * An entry of the audit log in the reader's words: what happened, who did it, to whom or to
 * what, and what else is worth a line. Everything else an entry holds is under "Details".
 */
import { humanFileSize } from "@/lib/format";
import { isUnlimited } from "@/lib/quota";
import { fold } from "../runtime/fold";
import type { AuditEntry, AuditPerson } from "./actions";

type T = {
  (key: string, values?: Record<string, string | number | Date>): string;
  has(key: string): boolean;
};

export interface Words {
  /** library.audit */
  t: T;
  /** admin.users: the names the edit dialog has for the fields of an account */
  users: T;
  /** common */
  common: T;
  date(iso: string): string;
}

/** Entries whose details turn their meaning around: the field, its value, and what they are then. */
const TURNED: Record<string, [field: string, value: boolean, then: string]> = {
  "admin.registration_toggled": ["enabled", false, "admin.registration_off"],
  "admin.registration_key_changed": ["cleared", true, "admin.registration_key_removed"],
  "admin.upload.published": ["published", false, "admin.upload.unpublished"],
  "admin.user.deleted": ["removed", false, "admin.user.files_deleted"],
  "admin.user.email_verified": ["verified", false, "admin.user.email_unverified"],
  "mail.test_sent": ["ok", false, "mail.test_failed"],
  "mail.verification_toggled": ["required", false, "mail.verification_off"],
  "vault.unlock_failed": ["rateLimited", true, "vault.unlock_limited"],
};

/** What happened. An action this panel does not know is its code. */
export function titleOf(entry: AuditEntry, t: T): string {
  const turned = TURNED[entry.action];
  const action = turned && Boolean(entry.detail[turned[0]]) === turned[1] ? turned[2] : entry.action;
  return t.has(`actions.${action}`) ? t(`actions.${action}`) : entry.action;
}

/**
 * The actions whose name has the word, for the search: the server keeps codes. `names` is
 * `library.audit.actions`, a tree because a message's key may not have a dot in it. Without
 * its accents a word of a name is found by its beginning alone: "Ola" is somebody's name,
 * not what "Połączono" has in the middle.
 */
export function actionsNamed(word: string, names: unknown): string[] {
  const found = new Set<string>();
  const typed = word.toLocaleLowerCase();
  const plain = fold(word);
  const has = (name: string) =>
    name.toLocaleLowerCase().includes(typed) ||
    fold(name)
      .split(/\s+/)
      .some((part) => part.startsWith(plain));
  const walk = (tree: unknown, path: string) => {
    if (typeof tree === "string") {
      if (has(tree) || path === typed) {
        const base = Object.entries(TURNED).find(([, [, , then]]) => then === path);
        found.add(base ? base[0] : path);
      }
    } else if (tree && typeof tree === "object") {
      for (const [key, value] of Object.entries(tree)) walk(value, path ? `${path}.${key}` : key);
    }
  };
  walk(names, "");
  return [...found];
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null;
}

function count(value: unknown): number | null {
  return typeof value === "number" && value > 0 ? value : null;
}

function called(name: string | null, email: string | null): string | null {
  return name && email && name !== email ? `${name} (${email})` : (name ?? email);
}

function personOf(person: AuditPerson | null): string | null {
  return person && called(text(person.name), text(person.email));
}

/** Whoever has the link typed the password; the entry is kept under the owner of the files. */
const byVisitor = (entry: AuditEntry) => entry.kind === "access" && entry.detail.by === "visitor";

export function whoDid(entry: AuditEntry, t: T): string {
  if (byVisitor(entry)) return t("visitor");
  if (entry.detail.via === "publish-token") return t("publishToken");
  return personOf(entry.by) ?? text(entry.detail.byEmail) ?? t("goneAccount");
}

/** Whose account it was about. */
function whom(entry: AuditEntry): string | null {
  const { detail } = entry;
  return (
    personOf(byVisitor(entry) ? entry.by : entry.about) ??
    called(text(detail.targetName), text(detail.targetEmail)) ??
    text(detail.ownerTag)
  );
}

/** What it was about: a build, a file, an application, an address, or else an account. */
export function subjectOf(entry: AuditEntry): string | null {
  const { detail } = entry;
  if (entry.kind === "releases") {
    const build = [detail.version, detail.platform, detail.arch].map(text).filter(Boolean);
    return build.length > 0 ? build.join(" ") : text(detail.filename);
  }
  if (entry.action === "mail.test_sent") return text(detail.to);
  if (entry.action.startsWith("api_token.")) return text(detail.client) ?? text(detail.name);
  return text(detail.filename) ?? whom(entry);
}

/** The fields of `detail.changes`, with the names and the values the edit dialog shows. */
function changesOf(changes: unknown, { t, users, common }: Words): string[] {
  if (!changes || typeof changes !== "object") return [];
  const names: Record<string, string> = {
    name: users("name"),
    username: users("usernameLabel"),
    tag: users("tagLabel"),
    role: users("role"),
    banned: users("banned"),
    maxQuota: users("quotaLabel"),
    rootShortLinks: users("rootLinksLabel"),
    publicProfile: users("publicProfileLabel"),
    skipTagInUrl: users("skipTagLabel"),
  };
  const said = (field: string, value: unknown): string => {
    if (typeof value === "boolean") return common(value ? "yes" : "no");
    if (field === "role") return users(value === "admin" ? "roleAdmin" : "roleUser");
    if (field === "maxQuota" && typeof value === "number") {
      return isUnlimited(value) ? users("quotaUnlimited") : humanFileSize(value);
    }
    return text(value) ?? t("none");
  };
  return Object.entries(changes as Record<string, { from?: unknown; to?: unknown }>).map(([field, change]) =>
    t("change", { field: names[field] ?? field, from: said(field, change?.from), to: said(field, change?.to) }),
  );
}

/** What else is worth a line. */
export function factsOf(entry: AuditEntry, words: Words): string[] {
  const { t, date } = words;
  const { detail, action } = entry;
  const facts = changesOf(detail.changes, words);
  if (text(detail.filename) && entry.kind === "files") {
    const owner = whom(entry);
    if (owner) facts.push(t("facts.owner", { who: owner }));
  }
  if (text(detail.from) && text(detail.to)) facts.push(`${detail.from} → ${detail.to}`);
  if ("expiresAt" in detail) {
    const at = text(detail.expiresAt);
    facts.push(at ? t("facts.expires", { date: date(at) }) : t("facts.neverExpires"));
  }
  const views = "viewsLeft" in detail ? detail.viewsLeft : detail.maxViews;
  if ("viewsLeft" in detail || "maxViews" in detail) {
    const cap = count(views);
    facts.push(cap ? t("facts.views", { count: cap }) : t("facts.anyViews"));
  }
  if (typeof detail.passwordSet === "boolean") {
    facts.push(t(detail.passwordSet ? "facts.passwordSet" : "facts.passwordRemoved"));
  }
  const files =
    count(detail.files) ??
    (action === "uploads.duplicates_trashed" ? count(detail.count) : null) ??
    (Array.isArray(detail.uploadIds) ? count(detail.uploadIds.length) : null);
  if (files) facts.push(t("facts.files", { count: files }));
  const bytes = count(detail.bytes) ?? count(detail.size);
  if (bytes) facts.push(humanFileSize(bytes));
  const failed = count(detail.failed) ?? count(detail.left);
  if (failed) facts.push(t("facts.left", { count: failed }));
  if (Array.isArray(detail.changed) && detail.changed.length > 0) facts.push(detail.changed.join(", "));
  const reason = action === "downloads.rejected" ? text(detail.reason) : null;
  if (reason) facts.push(reason);
  return facts;
}

/** Every field as it was written down. */
export function detailsOf(entry: AuditEntry): [string, string][] {
  const fields = Object.entries(entry.detail).map(([key, value]): [string, string] => [
    key,
    typeof value === "string" ? value : JSON.stringify(value),
  ]);
  return [["action", entry.action], ...fields];
}
