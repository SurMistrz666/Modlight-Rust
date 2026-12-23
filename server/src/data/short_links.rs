//! Not upstream: one page of an account's short links, searched, filtered and in an order.
//! Upstream's page carries every link the account has: 828 KB of it for 3,000 links, each
//! time a link was made or removed, and none of them can be looked for.

use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::data::search::search_words;
use crate::data::uploads::{MAX_PER_PAGE, page_of};
use crate::db::models::{Columns, JsDate, ShortLink};

/// What `sort` may ask for; the first is what nobody asked for.
pub const LINK_SORTS: &[&str] = &["newest", "oldest", "clicks", "used", "name"];

/// What `show` may ask for. Without one: every link.
pub const LINK_SHOWS: &[&str] = &["active", "expired", "protected"];

#[derive(Debug, Clone, Default)]
pub struct LinkQuery {
    pub search: Option<String>,
    pub sort: String,
    pub show: Option<String>,
    pub page: f64,
    pub per_page: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkPage {
    pub items: Vec<ShortLink>,
    /// Links the search and the filter leave.
    pub total: i64,
    /// Links the account has.
    pub all: i64,
    /// Those of them that have expired.
    pub expired: i64,
    /// The page these are: the last one there is, when a later one was asked for.
    pub page: i64,
    pub per_page: i64,
}

/// A word as it may stand in a link. An address keeps its letters without an accent only: what
/// reads "Święta" in an article's address is `%C5%9Awi%C4%99ta` in the link. The two cases of
/// such a letter are different bytes, so each is looked for.
fn spellings(word: &str) -> Vec<String> {
    let mut all = vec![word.to_string()];
    if !word.is_ascii() {
        let mut first = word.chars();
        let capital: String = first.next().into_iter().flat_map(char::to_uppercase).chain(first).collect();
        for word in [word.to_string(), word.to_lowercase(), word.to_uppercase(), capital] {
            let word = crate::http::cookies::encode_uri_component(&word);
            if !all.contains(&word) {
                all.push(word);
            }
        }
    }
    all
}

/// The word as `LIKE` takes it: an address is full of `%` and `_`.
pub(crate) fn contains(word: &str) -> String {
    let mut pattern = String::with_capacity(word.len() + 2);
    pattern.push('%');
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// The conditions of `query` after `"owner_id" = $1`, as `and (…)` each.
fn push_filter(sql: &mut QueryBuilder<Postgres>, query: &LinkQuery, now: JsDate) {
    match query.show.as_deref() {
        Some("active") => {
            sql.push(r#" and ("expires_at" is null or "expires_at" > "#).push_bind(now).push(")");
        }
        Some("expired") => {
            sql.push(r#" and "expires_at" <= "#).push_bind(now);
        }
        Some("protected") => {
            sql.push(r#" and "password_hash" <> ''"#);
        }
        _ => {}
    }
    for word in search_words(query.search.as_deref().unwrap_or_default()) {
        sql.push(" and (false");
        for word in spellings(word) {
            let word = contains(&word);
            sql.push(r#" or "code" ilike "#).push_bind(word.clone());
            sql.push(r#" or "target" ilike "#).push_bind(word);
        }
        sql.push(")");
    }
}

fn order_for(sort: &str) -> &'static str {
    match sort {
        "oldest" => r#""created_at" asc, "id""#,
        "clicks" => r#""clicks" desc, "created_at" desc, "id""#,
        "used" => r#""last_used_at" desc nulls last, "created_at" desc, "id""#,
        "name" => r#"lower("code") asc, "id""#,
        _ => r#""created_at" desc, "id""#,
    }
}

pub async fn page_of_short_links(db: &PgPool, owner_id: &str, query: &LinkQuery) -> sqlx::Result<LinkPage> {
    let now = JsDate::now();
    let per_page = query.per_page.clamp(1, MAX_PER_PAGE);

    let mut counts = QueryBuilder::new(r#"select count(*), count(*) filter (where "expires_at" <= "#);
    counts.push_bind(now).push("), count(*) filter (where true");
    push_filter(&mut counts, query, now);
    counts.push(r#") from "short_links" where "owner_id" = "#).push_bind(owner_id);
    let (all, expired, total): (i64, i64, i64) = counts.build_query_as().fetch_one(db).await?;

    let last = ((total + per_page - 1) / per_page).max(1);
    let page = page_of(Some(query.page)).min(last);
    let mut list =
        QueryBuilder::new(format!(r#"select {} from {} where "owner_id" = "#, ShortLink::COLUMNS, ShortLink::TABLE));
    list.push_bind(owner_id);
    push_filter(&mut list, query, now);
    list.push(format!(" order by {} limit {per_page} offset {}", order_for(&query.sort), (page - 1) * per_page));
    let items = if total == 0 { Vec::new() } else { list.build_query_as().fetch_all(db).await? };
    Ok(LinkPage { items, total, all, expired, page, per_page })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_looked_for_as_an_address_writes_it() {
        assert_eq!(spellings("promo"), ["promo"]);
        let found = spellings("święta");
        assert!(found.contains(&"%C5%9Awi%C4%99ta".to_string()), "{found:?}");
        assert!(found.contains(&"%C5%9Bwi%C4%99ta".to_string()), "{found:?}");
        assert_eq!(contains("100%_a\\b"), r"%100\%\_a\\b%");
    }
}
