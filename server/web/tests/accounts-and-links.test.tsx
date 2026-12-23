/**
 * Accounts, links and settings as people use them (a review of 2026-12-23): what the panel
 * said was not what happened, or it said nothing at all.
 */
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { NextIntlClientProvider } from "next-intl";
import { createMemoryRouter, RouterProvider } from "react-router";
import { UserManager } from "@/components/admin/UserManager";
import { LinkSettingsDialog } from "@/components/dashboard/LinkSettingsDialog";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { AdminUserRow } from "@/lib/admin-users";
import { routes } from "../src/routes/tree";
import { setLoaderRoutes, setPageSource } from "../src/routes/loader";
import { installRouter } from "../src/runtime/navigation";
import { httpTransport, setActionTransport } from "../src/runtime/rpc";
import { fixtureMessages, FIXTURES } from "../src/fixtures/source";
import { page, pause } from "./panel";
import { settled } from "./settled";

const GENERIC = { en: "Something went wrong. Please try again.", pl: "Coś poszło nie tak. Spróbuj ponownie." };

let actions: { name: string; args: unknown[] }[] = [];
let asked: string[] = [];

/** What Better Auth's client gets from fetch: it keeps the fetch it found when it was made. */
let fetchAnswer: () => Promise<Response>;
const noAnswer = async (): Promise<Response> => {
  throw new TypeError("Failed to fetch");
};
const refusal = (status: number, code: string, message: string) => async () =>
  new Response(JSON.stringify({ code, message }), { status, headers: { "content-type": "application/json" } });

beforeAll(() => {
  vi.stubGlobal("fetch", (input: RequestInfo | URL) => {
    asked.push(String(input));
    return fetchAnswer();
  });
});
afterAll(() => vi.unstubAllGlobals());
beforeEach(() => {
  actions = [];
  asked = [];
  fetchAnswer = noAnswer;
  vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  setActionTransport(httpTransport);
  vi.restoreAllMocks();
});

/** Every action is answered with `ok(name)`; without an answer it fails as a dropped connection does. */
function answer(ok: (name: string) => unknown = () => undefined) {
  setActionTransport(async (_module, name, args) => {
    actions.push({ name, args });
    const value = ok(name);
    if (value === undefined) throw new TypeError("Failed to fetch");
    return { ok: value };
  });
}

async function mount(fixture: string, locale: "en" | "pl" = "en", change?: (props: Record<string, any>) => void) {
  const url = FIXTURES[fixture].url;
  setLoaderRoutes(routes);
  setPageSource(async () => {
    const payload = page(fixture, change);
    const root = (payload as unknown as { layouts: Record<string, Record<string, unknown>> }).layouts.root;
    root.locale = locale;
    root.messages = fixtureMessages(locale);
    return payload;
  });
  const router = createMemoryRouter(routes, { initialEntries: [url] });
  installRouter(router, routes);
  const view = render(<RouterProvider router={router} />);
  await settled(router);
  await pause();
  return view;
}

const field = (id: string) => document.querySelector<HTMLInputElement>(`#${id}`)!;
const type = (id: string, value: string) => fireEvent.change(field(id), { target: { value } });
const said = () => [...document.querySelectorAll("[data-sonner-toast]")].map((t) => t.textContent).join("|");
async function press(button: Element) {
  await act(async () => {
    fireEvent.click(button);
  });
  await pause(60);
}
async function send(inside: Element) {
  await act(async () => {
    fireEvent.submit(inside.closest("form")!);
  });
  await pause(60);
}

describe("a view limit", () => {
  const open = async (item: { views: number; maxViews: number | null }, locale: "en" | "pl" = "en") => {
    answer(() => null);
    render(
      <NextIntlClientProvider locale={locale} messages={fixtureMessages(locale)} timeZone="UTC">
        <LinkSettingsDialog
          open
          onOpenChange={() => {}}
          item={{ id: "f1", filename: "trip.jpg", expiresAt: null, hasPassword: false, ...item }}
        />
      </NextIntlClientProvider>,
    );
    await pause();
  };

  // The server compares the limit with every view the file ever had: 1 on a file opened
  // ten times ended the link at once, under the words "One-time link set".
  it("of one lets the file be opened once more", async () => {
    await open({ views: 10, maxViews: null });
    await press(screen.getByRole("button", { name: "One-time link (1 view)" }));
    expect(actions).toEqual([{ name: "setUploadMaxViews", args: ["f1", 1, { fromNow: true }] }]);
  });

  it("typed in counts from now on as well", async () => {
    await open({ views: 10, maxViews: null });
    type("views-f1", "5");
    await act(async () => {
      fireEvent.keyDown(field("views-f1"), { key: "Enter" });
    });
    await pause();
    expect(actions).toEqual([{ name: "setUploadMaxViews", args: ["f1", 5, { fromNow: true }] }]);
  });

  it("shows what is left of it, not what it once was", async () => {
    await open({ views: 10, maxViews: 12 }, "pl");
    expect(field("views-f1").value).toBe("2");
    expect(document.body.textContent).toContain("Pozostały 2 wyświetlenia.");
    expect(document.body.textContent).toContain("link otwarto dotąd 10 razy");
    cleanup();
    await open({ views: 12, maxViews: 12 }, "pl");
    expect(document.body.textContent).toContain("Limit wyczerpany");
  });
});

describe("a new paste", () => {
  const create = async (published: boolean, locale: "en" | "pl") => {
    answer((name) =>
      name === "createPaste"
        ? {
            code: "p1",
            url: "https://files.example.com/alicja/p1.txt",
            rawUrl: "https://files.example.com/alicja/p1/raw.txt",
            expiresAt: null,
            maxViews: null,
            hasPassword: false,
            published,
          }
        : null,
    );
    const view = await mount("dashboard-paste", locale);
    fireEvent.change(view.container.querySelector("textarea")!, { target: { value: "hello" } });
    await press(screen.getByRole("button", { name: locale === "pl" ? "Utwórz wklejkę" : "Create paste" }));
    return view.container.textContent!;
  };

  // "Private by default" in the profile: the link answers 404 to everybody else.
  it("that is private is not announced as shared", async () => {
    const text = await create(false, "en");
    expect(text).toContain("the link opens for you only");
    expect(text).not.toContain("Your paste is live");
  });

  it("that is private says so in Polish", async () => {
    expect(await create(false, "pl")).toContain("link otworzysz tylko Ty");
  });

  // The toast said "An error occurred in the Server Components render. ..." for both.
  it("that is refused says why, and the text stays", async () => {
    let reason = "quota";
    answer(() => ({ refused: reason }));
    const view = await mount("dashboard-paste", "pl");
    const text = () => view.container.querySelector("textarea")!;
    const create = () => press(screen.getByRole("button", { name: "Utwórz wklejkę" }));
    fireEvent.change(text(), { target: { value: "hello" } });
    await create();
    expect(document.body.textContent).toContain("nie ma już miejsca na tę wklejkę");
    expect(text().value).toBe("hello");
    reason = "tooLong";
    await create();
    expect(document.body.textContent).toContain("Tekst jest za długi na wklejkę");
    // One that cannot be taken is not sent.
    fireEvent.change(text(), { target: { value: "x".repeat(5_000_001) } });
    await create();
    expect(actions).toHaveLength(2);
  });

  // It said "2 linii · 3 znaków" for every number but one ("2 linii", "3 znaków").
  it("counts its lines and characters in Polish", async () => {
    const view = await mount("dashboard-paste", "pl");
    const area = view.container.querySelector("textarea")!;
    const counted = (value: string) => {
      fireEvent.change(area, { target: { value } });
      return area.closest(".overflow-hidden")!.querySelector(".tabular-nums")!.textContent;
    };
    expect(counted("a")).toBe("1 linia · 1 znak");
    expect(counted("a\nb")).toBe("2 linie · 3 znaki");
    expect(counted("a\nb\nc\nd\ne")).toBe("5 linii · 9 znaków");
  });

  it("that is public is ready to be sent", async () => {
    expect(await create(true, "en")).toContain("Your paste is live. Share the link below.");
  });
});

describe("a setting saved while the server does not answer", () => {
  const stillThere = (id: string) => {
    expect(said()).toContain(GENERIC.en);
    expect(field(id), "the page is still there").toBeTruthy();
  };

  it("leaves the settings page as it was: the tag", async () => {
    answer();
    await mount("dashboard-profile");
    type("tag", "alicja2");
    await pause(500);
    await press(screen.getByRole("button", { name: "Save tag" }));
    expect(actions.map((a) => a.name)).toContain("updateTag");
    stillThere("tag");
    expect(field("tag").value).toBe("alicja2");
  });

  it("leaves the settings page as it was: looking for duplicates", async () => {
    answer();
    await mount("dashboard-profile");
    await press(screen.getByRole("button", { name: "Scan for duplicates" }));
    expect(actions.map((a) => a.name)).toContain("scanMyDuplicates");
    stillThere("tag");
  });

  it("leaves the settings page as it was: a picture from the library", async () => {
    answer();
    await mount("dashboard-profile");
    await press(screen.getByRole("button", { name: "Pick from my files" }));
    expect(actions.map((a) => a.name)).toContain("listAvatarPicks");
    stillThere("tag");
  });

  it("leaves the administration as it was: a release of the app", async () => {
    answer((name) =>
      name === "loadRelease" ? { appName: "Modlight", manifest: null, code: null, error: null } : undefined,
    );
    await mount("dashboard-admin");
    await act(async () => {
      fireEvent.mouseDown(screen.getByRole("tab", { name: "Maintenance" }));
    });
    await pause(60);
    type("release-version", "1.2.3");
    type("release-code", "abc123");
    await press(screen.getByRole("button", { name: "Publish" }));
    expect(actions.map((a) => a.name)).toContain("publishAppRelease");
    stillThere("release-version");
    expect(field("release-version").value).toBe("1.2.3");
  });

  it("does not leave the password form shut", async () => {
    answer();
    await mount("dashboard-profile");
    type("pw-current", "correct horse");
    type("pw-new", "battery staple");
    type("pw-confirm", "battery staple");
    await send(field("pw-current"));
    expect(asked.some((u) => u.includes("/change-password"))).toBe(true);
    expect(said()).toContain(GENERIC.en);
    const button = field("pw-current").closest("form")!.querySelector<HTMLButtonElement>("button[type=submit]")!;
    expect(button.disabled).toBe(false);
  });

  it("does not leave the two-factor dialog shut", async () => {
    answer();
    await mount("dashboard-profile");
    await press(screen.getByRole("button", { name: "Enable" }));
    type("gate-pw", "correct horse");
    await send(field("gate-pw"));
    expect(asked.some((u) => u.includes("/two-factor/enable"))).toBe(true);
    expect(said()).toContain(GENERIC.en);
    expect(field("gate-pw").closest("form")!.querySelector<HTMLButtonElement>("button[type=submit]")!.disabled).toBe(false);
  });
});

describe("a refusal", () => {
  // Better Auth's own words are English, whatever the panel speaks.
  it("of the current password is in the reader's language", async () => {
    answer();
    fetchAnswer = refusal(400, "INVALID_PASSWORD", "Invalid password");
    await mount("dashboard-profile", "pl");
    type("pw-current", "wrong horse");
    type("pw-new", "battery staple");
    type("pw-confirm", "battery staple");
    await send(field("pw-current"));
    expect(said()).toContain("To nie jest Twoje obecne hasło.");
    expect(said()).not.toContain("Invalid password");
  });

  it("of a two-factor code at sign-in is in the reader's language", async () => {
    answer();
    fetchAnswer = refusal(401, "INVALID_CODE", "Invalid code");
    const view = await mount("auth-2fa", "pl");
    type("code", "123456");
    await send(field("code"));
    expect(view.container.textContent).toContain("Ten kod się nie zgadza. Spróbuj ponownie.");
    expect(view.container.textContent).not.toContain("Invalid code");
  });

  it("of an address that is taken is in the reader's language", async () => {
    answer();
    fetchAnswer = refusal(422, "USER_ALREADY_EXISTS_USE_ANOTHER_EMAIL", "User already exists. Use another email.");
    const view = await mount("auth-register", "pl");
    for (const [id, value] of Object.entries({ name: "Alicja", email: "a@example.com", password: "correct horse", registrationKey: "k" })) type(id, value);
    await send(field("email"));
    expect(view.container.textContent).toContain("Konto z tym adresem e-mail już istnieje.");
    expect(view.container.textContent).not.toContain("User already exists");
  });
});

describe("the list of accounts", () => {
  // The status column is hidden on a phone: somebody suspended looked like anybody else.
  it("says on a phone who cannot sign in", async () => {
    const row = (name: string, change: Partial<AdminUserRow>): AdminUserRow => ({
      id: name,
      name,
      email: `${name}@example.com`,
      role: "user",
      banned: false,
      createdAt: "2026-10-01T10:00:00.000Z",
      tag: name,
      avatar: null,
      usedQuota: 0,
      maxQuota: -1,
      files: 0,
      allowRootShortLinks: false,
      emailVerified: true,
      invitePending: false,
      ...change,
    });
    answer((name) =>
      name === "listAdminUsers"
        ? [
            row("anna", {}),
            row("gil", { banned: true }),
            row("eve", { invitePending: true, emailVerified: false }),
            row("hal", { emailVerified: false }),
          ]
        : null,
    );
    render(
      <NextIntlClientProvider locale="pl" messages={fixtureMessages("pl")} timeZone="UTC">
        <TooltipProvider>
          <UserManager currentUserId="admin" mailReady />
        </TooltipProvider>
      </NextIntlClientProvider>,
    );
    await pause(60);
    const seen = (email: string) => {
      const cells = screen.getAllByText(email).find((el) => el.closest("tr"))!.closest("tr")!.querySelectorAll("td");
      return [...cells].filter((c) => !c.classList.contains("hidden")).map((c) => c.textContent).join(" ");
    };
    expect(seen("gil@example.com")).toContain("Zbanowany");
    expect(seen("eve@example.com")).toContain("Zaproszony");
    expect(seen("hal@example.com")).toContain("Niepotwierdzony");
    expect(seen("anna@example.com")).not.toMatch(/Zbanowany|Zaproszony|Niepotwierdzony/);
  });
});

describe("an API token", () => {
  // One press beside "Narrow" cut a program off, and a revoked token does not come back.
  it("is revoked after a question that names it", async () => {
    answer(() => null);
    const view = await mount("dashboard-tokens", "pl");
    const button = (name: string, inside: ParentNode = document) =>
      [...inside.querySelectorAll("button")].find((b) => b.textContent === name)!;
    await press(button("Unieważnij", view.container));
    const dialog = document.querySelector<HTMLElement>("[role=dialog]")!;
    expect(dialog.textContent).toContain("Unieważnić token „ShareX”?");
    await press(button("Anuluj", dialog));
    expect(actions.filter((a) => a.name === "revokeUploadToken")).toEqual([]);
    await press(button("Unieważnij", view.container));
    await press(button("Unieważnij", document.querySelector("[role=dialog]")!));
    expect(actions.filter((a) => a.name === "revokeUploadToken")).toEqual([{ name: "revokeUploadToken", args: ["t1"] }]);
    expect(said()).toContain("Token unieważniony");
  });
});

describe("the list of short links", () => {
  // On a phone there is room for some twenty characters, and the host name took them all.
  it("keeps the address after the host in view on a phone", async () => {
    answer(() => null);
    const view = await mount("dashboard-links");
    const addresses = [...view.container.querySelectorAll("li code")].map((code) => {
      const seen = code.cloneNode(true) as Element;
      for (const hidden of seen.querySelectorAll(".max-sm\\:hidden")) hidden.remove();
      return [seen.textContent, code.textContent];
    });
    expect(addresses).toEqual([
      ["/promo", "s.example.com/promo"],
      ["/alicja/secret", "s.example.com/alicja/secret"],
    ]);
  });

  // "Święta" was announced, and made, as "wi-ta".
  it("shows the own address the server will make of a Polish word", async () => {
    answer(() => null);
    const view = await mount("dashboard-links", "pl");
    fireEvent.change(view.container.querySelector('input[placeholder="moj-link"]')!, { target: { value: "Święta Łódź" } });
    await pause();
    expect(view.container.textContent).toContain("https://s.example.com/alicja/swieta-lodz");
  });
});
