/**
 * Minting a token for a .sxcu file and handing the file to the browser.
 */
import { createUploadToken } from "@/app/actions/tokens";

/** The only scopes a ShareX configuration is ever made with. */
export type ConfigScope = "upload" | "links";

/**
 * A new token of exactly `scope`. The file it goes into is plain text in a
 * settings folder that syncs and gets screenshotted, so a token the server
 * settled differently is not written anywhere.
 */
export async function mintConfigToken(name: string, scope: ConfigScope): Promise<string> {
  const minted = await createUploadToken(name, scope);
  if (minted.scope !== scope) throw new Error(`the server made a "${minted.scope}" token`);
  return minted.token;
}

/** Save `content` as `fileName`. */
export function downloadText(content: string, fileName: string): void {
  const url = URL.createObjectURL(new Blob([content], { type: "application/json" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}
