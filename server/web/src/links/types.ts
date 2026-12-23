/** Props of the links page (server/src/pages/dashboard_links.rs). */

export interface LinkView {
  id: string;
  code: string;
  /** Not upstream: the address of the link, as the server hands it out. */
  url: string;
  target: string;
  clicks: number;
  hasPassword: boolean;
  lastUsedAt: string | null;
  expiresAt: string | null;
  createdAt: string;
}

/** Not upstream: which of the account's links are on the page. */
export interface LinkResult {
  /** Links the search and the filter leave. */
  total: number;
  /** Links the account has, and those of them that have expired. */
  all: number;
  expired: number;
  page: number;
  perPage: number;
}

export const LINK_SORTS = ["newest", "oldest", "clicks", "used", "name"] as const;
export type LinkSort = (typeof LINK_SORTS)[number];

export const LINK_SHOWS = ["active", "expired", "protected"] as const;
export type LinkShow = (typeof LINK_SHOWS)[number] | "";
