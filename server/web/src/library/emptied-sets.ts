import type { DuplicateGroup } from "@/lib/data/duplicates";
import { keepsACopy } from "@/components/profile/duplicate-selection";

/**
 * Not upstream: the checksums of the sets the clean-up would leave without a copy, as the
 * warning beside its button counts them. The server refuses to take the last copy of any
 * other: the page counts copies as they were when it was loaded.
 */
export function emptiedSets(
  groups: readonly DuplicateGroup[],
  selected: ReadonlySet<string>,
): string[] {
  return groups.filter((group) => !keepsACopy(group, selected)).map((group) => group.checksum);
}
