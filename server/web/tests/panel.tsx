/** The panel as src/main.tsx mounts it, on fixture pages a test can change. */
import { act, render } from "@testing-library/react";
import { createMemoryRouter } from "react-router";
import { AppRouter } from "../src/runtime/AppRouter";
import { routes } from "../src/routes/tree";
import { setLoaderRoutes, setPageSource } from "../src/routes/loader";
import { installRouter } from "../src/runtime/navigation";
import { expandFixture, FIXTURES } from "../src/fixtures/source";
import type { PagePayload } from "../src/runtime/payload";
import { settled } from "./settled";

export const pause = (ms = 30) => act(() => new Promise((r) => setTimeout(r, ms)));

/** A fixture page, with its props changed. */
export function page(name: string, change?: (props: Record<string, any>) => void): PagePayload {
  const payload = expandFixture(FIXTURES[name]);
  if (change) change((payload as { props: Record<string, any> }).props);
  return payload;
}

export async function openPanel(start: string, source: (url: URL) => PagePayload | Promise<PagePayload>) {
  setLoaderRoutes(routes);
  setPageSource(async (url) => source(url));
  const router = createMemoryRouter(routes, { initialEntries: [start] });
  installRouter(router, routes);
  const view = render(<AppRouter router={router} />);
  const settle = async () => {
    await settled(router);
    await pause();
  };
  await settle();
  /** The page's data once more, as after an action or a finished upload. */
  const refresh = async () => {
    await act(() => router.revalidate());
    await pause();
  };
  const go = async (to: string) => {
    await act(() => router.navigate(to));
    await settle();
  };
  return { router, view, settle, refresh, go };
}
