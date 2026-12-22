//! Loader of `app/(app)/dashboard/trash/page.tsx` (CONTRACT 6.13): the
//! trashed files with their purge countdown, last thrown away first, and the
//! totals of the WHOLE trash.
//!
//! Not upstream: the pages (`?page=`, `?per=`, as in the library) and that order.
//! Upstream lists the 120 newest by upload time and nothing says where the rest
//! is: an old file thrown away by mistake could not be restored while 120 newer
//! ones were in there.

use serde::Serialize;

use crate::data::uploads::{FileItem, ListParams, SORT_DELETED, file_item, list_uploads};
use crate::db::types::JsDate;
use crate::maintenance::trash::trash_days_left;
use crate::media::urls::user_base_url;
use crate::pages::dashboard::{page_param, per_page_param};
use crate::pages::meta::PageMeta;
use crate::pages::{PageCtx, PageData, PageResult};
use crate::uploads::{TrashTotals, UploadActor, trash_totals_for};

/// `TrashItem`: a FileItem with its countdown.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    #[serde(flatten)]
    pub item: FileItem,
    pub days_left: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrashProps {
    tag: String,
    link_base: String,
    totals: Option<TrashTotals>,
    items: Vec<TrashItem>,
    total: i64,
    page: i64,
    per_page: i64,
}

pub async fn load(ctx: PageCtx) -> PageResult {
    let session = ctx.require_user().await?;
    let user = &session.user;
    let db = &ctx.state.db;
    let tag = user.user_code.clone().unwrap_or_default();
    let actor =
        UploadActor { user_id: user.id.clone(), email: Some(user.email.clone()), is_admin: false, ip: ctx.client_ip() };

    let (result, prefs, totals) = tokio::try_join!(
        async {
            list_uploads(
                db,
                &ListParams {
                    user_id: user.id.clone(),
                    trashed: true,
                    page: Some(page_param(ctx.search.get("page"))),
                    per_page: Some(per_page_param(ctx.search.get("per"))),
                    sort: Some(SORT_DELETED.into()),
                    within_last_page: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(anyhow::Error::from)
        },
        async { ctx.account.prefs(db, &session).await.map_err(anyhow::Error::from) },
        async {
            if tag.is_empty() {
                return Ok(None);
            }
            trash_totals_for(db, &actor, &tag).await.map(Some).map_err(|e| anyhow::anyhow!("{e}"))
        },
    )?;

    let link_base = user_base_url(&ctx.state.config, prefs.as_ref().and_then(|p| p.preferred_domain.as_deref()));
    // One clock for the whole page.
    let now = JsDate::now().millis();
    let items = result
        .items
        .iter()
        .map(|u| TrashItem { item: file_item(u, None), days_left: trash_days_left(u.deleted_at, now) })
        .collect();
    let (total, page, per_page) = (result.total, result.page, result.per_page);
    PageData::new(&TrashProps { tag, link_base, totals, items, total, page, per_page }, PageMeta::default())
}
