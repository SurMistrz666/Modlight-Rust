/**
 * The router as the panel mounts it (src/main.tsx).
 *
 * `useTransitions={false}`: react-router otherwise renders a new page as a React transition,
 * and React holds every transition back while an action started in one is running. A click on
 * a link then did nothing until the action had ended.
 */
import type { ComponentProps } from "react";
import { RouterProvider } from "react-router";

export function AppRouter({ router }: { router: ComponentProps<typeof RouterProvider>["router"] }) {
  return <RouterProvider router={router} useTransitions={false} />;
}
