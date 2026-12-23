//! Loader of `app/(app)/dashboard/links/page.tsx` (CONTRACT 6.15): the
//! account's short links (expired ones included), newest first.
//!
//! Not upstream: a page of them at a time, with a search, a filter and an order
//! ([`crate::data::short_links`]).

use serde::Serialize;

use crate::config::Config;
use crate::data::short_links::{LINK_SHOWS, LINK_SORTS, LinkQuery, page_of_short_links};
use crate::data::user_prefs::may_create_root_short_link;
use crate::db::models::ShortLink;
use crate::pages::dashboard::{page_param, per_page_param, search_param};
use crate::pages::meta::PageMeta;
use crate::pages::{PageCtx, PageData, PageResult, SearchParams};
use crate::shortlinks::{LinkView, short_link_url};

/// The page's mapping of a row (no password hash, no owner id).
pub fn link_view(config: &Config, l: &ShortLink) -> LinkView {
    LinkView {
        id: l.id,
        code: l.code.clone(),
        url: short_link_url(config, &l.code),
        target: l.target.clone(),
        clicks: l.clicks,
        has_password: l.password_hash.as_deref().is_some_and(|h| !h.is_empty()),
        last_used_at: l.last_used_at.map(|d| d.to_iso_string()),
        expires_at: l.expires_at.map(|d| d.to_iso_string()),
        created_at: l.created_at.to_iso_string(),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResultTotals {
    /// Links the search and the filter leave; `all` and `expired` are of the whole account.
    total: i64,
    all: i64,
    expired: i64,
    page: i64,
    per_page: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LinksProps {
    links: Vec<LinkView>,
    user_code: Option<String>,
    can_use_root: bool,
    result: ResultTotals,
    search: String,
    sort: String,
    /// One of [`LINK_SHOWS`], or `""`.
    show: String,
}

/// `?search=&show=&sort=&page=&per=`, read as the library's page reads its own.
fn query_of(sp: &SearchParams) -> LinkQuery {
    let one_of = |name: &str, known: &[&str]| sp.get(name).filter(|v| known.contains(v)).map(str::to_string);
    LinkQuery {
        search: search_param(sp),
        sort: one_of("sort", LINK_SORTS).unwrap_or_else(|| LINK_SORTS[0].to_string()),
        show: one_of("show", LINK_SHOWS),
        page: page_param(sp.get("page")),
        per_page: per_page_param(sp.get("per")),
    }
}

pub async fn load(ctx: PageCtx) -> PageResult {
    let session = ctx.require_user().await?;
    let db = &ctx.state.db;
    let query = query_of(&ctx.search);
    let (found, prefs) =
        tokio::try_join!(page_of_short_links(db, &session.user.id, &query), ctx.account.prefs(db, &session))?;
    let props = LinksProps {
        links: found.items.iter().map(|l| link_view(&ctx.state.config, l)).collect(),
        user_code: prefs.as_ref().and_then(|p| p.user_code.clone()),
        can_use_root: prefs
            .as_ref()
            .is_some_and(|p| may_create_root_short_link(p.role.as_deref(), p.allow_root_short_links)),
        result: ResultTotals {
            total: found.total,
            all: found.all,
            expired: found.expired,
            page: found.page,
            per_page: found.per_page,
        },
        search: query.search.unwrap_or_default(),
        sort: query.sort,
        show: query.show.unwrap_or_default(),
    };
    PageData::new(&props, PageMeta::titled(ctx.t("links").t("metaTitle")))
}
