/**
 * Waits until the router has its page. The first page of a test file brings its modules
 * along, which takes longer than everything after it: with two seconds at most, as each
 * file had it, the first test failed now and then on a computer that was busy.
 */
import { act } from "@testing-library/react";
import { patience } from "./patience";

interface Loading {
  state: { initialized: boolean; navigation: { state: string } };
}

export async function settled(router: Loading): Promise<void> {
  const from = Date.now();
  while (!router.state.initialized || router.state.navigation.state !== "idle") {
    if (Date.now() - from > patience(20_000)) throw new Error("the page did not load");
    await act(() => new Promise((r) => setTimeout(r, 10)));
  }
}
