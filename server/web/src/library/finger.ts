/**
 * Not upstream: whether the panel is used with a finger. Nothing is dragged, clicked twice or
 * with another button there, and upstream's sentences tell a phone to do all three.
 */
import { useState } from "react";

export function useFinger(): boolean {
  const [finger] = useState(() => window.matchMedia("(hover: none) and (pointer: coarse)").matches);
  return finger;
}
