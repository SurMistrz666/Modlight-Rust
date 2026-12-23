/**
 * Admin -> Log (src/admin/AuditLog.tsx): what the audit log says in the reader's words, a word
 * of theirs turned into the codes the server keeps, fifty entries at a time; and switching off
 * a lost second factor from the dialog of an account (src/admin/TwoFactorOff.tsx).
 */
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { NextIntlClientProvider } from "next-intl";
import { AuditLog } from "../src/admin/AuditLog";
import { TwoFactorOff } from "../src/admin/TwoFactorOff";
import type { AuditEntry, AuditPage, AuditQuery } from "../src/admin/actions";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { fixtureMessages } from "../src/fixtures/source";
import { pause } from "./panel";

const CHIEF = { id: "u-chief", name: "Szef", email: "szef@example.test", tag: "szef" };
const OLA = { id: "u-ola", name: "Ola Żółć", email: "ola@example.test", tag: "ola" };

let last = 0;
function entry(action: string, detail: Record<string, unknown> = {}, more: Partial<AuditEntry> = {}): AuditEntry {
  return {
    id: `e-${++last}`,
    at: "2026-12-23T08:41:00.000Z",
    action,
    kind: action.startsWith("vault.") ? "access" : action.startsWith("downloads.") ? "releases" : "accounts",
    by: CHIEF,
    about: null,
    detail,
    ip: "192.0.2.7",
    ...more,
  };
}

/** The log on `pages`, one for each time it asks; what it asked. */
async function open(locale: "en" | "pl", ...pages: AuditPage[]) {
  const asked: AuditQuery[] = [];
  setActionTransport(async (module, name, args) => {
    expect(`${module}/${name}`).toBe("admin/loadAuditLog");
    asked.push(args[0] as AuditQuery);
    return { ok: pages[Math.min(asked.length, pages.length) - 1] };
  });
  render(
    <NextIntlClientProvider locale={locale} messages={fixtureMessages(locale)} timeZone="Europe/Warsaw">
      <AuditLog />
    </NextIntlClientProvider>,
  );
  await pause();
  return asked;
}

const rows = () => screen.queryAllByRole("listitem").map((li) => li.textContent ?? "");

afterEach(() => setActionTransport(httpTransport));

describe("the log", () => {
  it("says what happened, to whom, and who did it", async () => {
    const changes = {
      role: { from: "user", to: "admin" },
      maxQuota: { from: -1, to: 5 * 1024 ** 3 },
      banned: { from: false, to: true },
      username: { from: null, to: "ola" },
      colour: { from: "red", to: 7 },
    };
    await open("pl", {
      more: false,
      entries: [
        entry("admin.user.changed", { targetUserId: OLA.id, changes }, { about: OLA }),
        entry("admin.user.deleted", { targetName: "Leo", targetEmail: "leo@example.test", removed: true, files: 3, bytes: 2048 }),
        entry("admin.upload.trashed", { filename: "raport.pdf", ownerId: OLA.id }, { about: OLA, kind: "files" }),
        entry("vault.unlock_failed", { by: "visitor", rateLimited: true }, { by: OLA }),
        entry("downloads.published", { by: "publish-token", via: "publish-token", version: "0.12.0", platform: "macos", arch: "arm64" }, { by: null }),
        entry("admin.upload.published", { published: false, filename: "a.png" }, { by: null, kind: "files", ip: null }),
        entry("something.new", { byEmail: "dawny@example.test", what: [1, 2] }, { by: null, kind: null }),
      ],
    });
    const [changed, deleted, trashed, visitor, build, hidden, unknown] = rows();
    expect(changed).toContain("Zmieniono konto: Ola Żółć (ola@example.test)");
    expect(changed).toContain(
      "Rola: Użytkownik → Administrator · Limit miejsca: Bez limitu → 5.0 GB · Zbanowany: Nie → Tak · Login: brak → ola · colour: red → brak",
    );
    expect(changed).toContain("Kto: Szef (szef@example.test), z adresu 192.0.2.7");
    // The time where the reader is.
    expect(changed).toContain("09:41");
    expect(deleted).toContain("Usunięto konto: Leo (leo@example.test)");
    expect(deleted).toContain("3 pliki · 2.0 KB");
    expect(trashed).toContain("Przeniesiono plik do kosza: raport.pdf");
    expect(trashed).toContain("Właściciel: Ola Żółć (ola@example.test)");
    // Kept under the owner of the files, who had nothing to do with it.
    expect(visitor).toContain("Zbyt wiele złych haseł szyfrowania: Ola Żółć (ola@example.test)");
    expect(visitor).toContain("Kto: ktoś, kto ma link");
    expect(build).toContain("Opublikowano wydanie aplikacji: 0.12.0 macos arm64");
    expect(build).toContain("Kto: token publikowania");
    expect(hidden).toContain("Ukryto plik: a.png");
    expect(hidden).toContain("Kto: konto, którego już nie ma");
    // Of a newer server: its code, and all it holds.
    expect(unknown).toContain("something.new");
    expect(unknown).toContain("Kto: dawny@example.test, z adresu 192.0.2.7");
    expect(unknown).not.toContain("[1,2]");
    fireEvent.click(screen.getAllByRole("button", { name: "Szczegóły" }).at(-1)!);
    expect(rows()[6]).toContain("what[1,2]");
    expect(screen.getByRole("heading").textContent).toBe("środa, 23 grudnia 2026");
  });

  it("has a name for every action the server writes down", () => {
    const flat = (tree: object, path = ""): string[] =>
      Object.entries(tree).flatMap(([k, v]) => (typeof v === "string" ? [`${path}${k}`] : flat(v, `${path}${k}.`)));
    const messages = fixtureMessages("en") as { library: { audit: { actions: object } } };
    const named = flat(messages.library.audit.actions);
    const server = path.resolve(import.meta.dirname, "../../src");
    const files = readdirSync(server, { recursive: true, encoding: "utf8" });
    const sources = files.filter((f) => f.endsWith(".rs") && !f.endsWith("audit_log.rs"));
    const code = /"((?:admin|uploads|convert|api_token|vault|mail|turnstile|release|downloads)\.[a-z_]+(?:\.[a-z_]+)?)"/g;
    const written = new Set<string>();
    for (const file of sources) {
      const text = readFileSync(path.join(server, file), "utf8");
      if (text.includes("audit")) for (const m of text.matchAll(code)) written.add(m[1]);
    }
    expect(written.size).toBeGreaterThan(30);
    // "convert.avif" is the name of a file in a test.
    written.delete("convert.avif");
    expect([...written].filter((action) => !named.includes(action))).toEqual([]);
  });

  it("asks for a word of the reader's by the codes the server keeps", async () => {
    const asked = await open("pl", { more: false, entries: [entry("admin.user.password_reset")] }, { more: false, entries: [] });
    expect(asked).toEqual([{ search: [] }]);
    const field = screen.getByRole("textbox");
    fireEvent.change(field, { target: { value: "ha" } });
    fireEvent.change(field, { target: { value: " HASŁO  Ola" } });
    await pause(400);
    expect(asked).toHaveLength(2);
    const [password, name] = asked[1].search!;
    expect(password.text).toBe("HASŁO");
    expect(password.actions).toContain("admin.user.password_reset");
    expect(password.actions).toContain("vault.password_changed");
    expect(password.actions).toContain("mail.password_cleared");
    expect(password.actions).not.toContain("admin.user.created");
    expect(name).toEqual({ text: "Ola", actions: [] });
    screen.getByText("Żadne zdarzenie nie pasuje.");
    // What an entry is called when its details turn it around is still that entry.
    fireEvent.change(field, { target: { value: "Zamknięto" } });
    await pause(400);
    expect(asked[2].search![0].actions).toEqual(["admin.registration_toggled"]);
  });

  it("goes on from the last entry it shows", async () => {
    const first = entry("vault.enabled");
    const older = entry("vault.disabled", {}, { at: "2026-12-21T10:00:00.000Z" });
    const asked = await open("en", { more: true, entries: [first] }, { more: false, entries: [older] });
    expect(rows()).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Show older ones" }));
    await pause();
    expect(asked[1]).toEqual({ search: [], before: first.id });
    expect(rows()).toHaveLength(2);
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual([
      "Wednesday, December 23, 2026",
      "Monday, December 21, 2026",
    ]);
    expect(screen.queryByRole("button", { name: "Show older ones" })).toBeNull();
  });

  it("does not show the answer to an earlier question", async () => {
    const answers: ((page: AuditPage) => void)[] = [];
    setActionTransport(async () => ({ ok: await new Promise<AuditPage>((r) => answers.push(r)) }));
    render(
      <NextIntlClientProvider locale="en" messages={fixtureMessages("en")} timeZone="UTC">
        <AuditLog />
      </NextIntlClientProvider>,
    );
    await pause();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "ola" } });
    await pause(400);
    expect(answers).toHaveLength(2);
    await act(async () => answers[1]({ more: false, entries: [entry("vault.enabled")] }));
    await act(async () => answers[0]({ more: true, entries: [entry("vault.disabled"), entry("vault.unlocked")] }));
    await pause();
    expect(rows()).toHaveLength(1);
    expect(rows()[0]).toContain("Encryption turned on");
  });
});

describe("a lost second factor", () => {
  async function dialog(self: boolean, answer: unknown) {
    const calls: unknown[][] = [];
    const done: number[] = [];
    setActionTransport(async (module, name, args) => {
      calls.push([module, name, ...args]);
      return { ok: answer };
    });
    const view = render(
      <NextIntlClientProvider locale="en" messages={fixtureMessages("en")} timeZone="UTC">
        <TwoFactorOff user={OLA} self={self} mailReady onDone={() => done.push(1)} />
      </NextIntlClientProvider>,
    );
    return { view, calls, done };
  }

  it("is switched off after a question", async () => {
    const { calls, done } = await dialog(false, { ok: true });
    fireEvent.click(screen.getByRole("button", { name: "Turn off" }));
    const question = within(screen.getByRole("alert"));
    expect(screen.getByRole("alert").textContent).toContain("Turn it off for Ola Żółć?");
    fireEvent.click(question.getByRole("button", { name: "Cancel" }));
    expect(calls).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Turn off" }));
    fireEvent.click(screen.getByRole("button", { name: "Yes, turn it off" }));
    await pause();
    expect(calls).toEqual([["admin", "switchOffTwoFactor", OLA.id]]);
    expect(done).toHaveLength(1);
  });

  it("is not one's own", async () => {
    await dialog(true, { ok: true });
    expect(screen.queryByRole("button")).toBeNull();
    screen.getByText("You can turn your own off on your profile page.");
  });
});
