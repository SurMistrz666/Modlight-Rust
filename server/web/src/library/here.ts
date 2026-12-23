/**
 * The address of a file for the page that shows it: on the host the page was opened on.
 *
 * The server answers on several hosts (`APP_DOMAINS`) and an account hands its links out on
 * the one it has chosen (or on `APP_URL`), so that is what gets copied. But whatever a page
 * loaded from there it loaded as a stranger: the session, the password a visitor has typed,
 * the key of an encrypted account and the view that was already paid for are cookies of one
 * host. Read on another one, the panel had no pictures of private files and could not
 * download them, its thumbnails used one-time links up, a visitor gave the right password
 * and saw nothing, and a PDF stayed empty for everybody (`frame-ancestors 'self'`).
 *
 * `buildOpenUrl` (components/dashboard/media.ts) is the same for "Open".
 */
export function here(url: string): string {
  return url.replace(/^https?:\/\/[^/]+(?=\/)/i, "");
}
