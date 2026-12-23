//! Not upstream: the audit log as the administration page reads it. Upstream writes it
//! (`lib/audit.ts`, [`crate::audit`]) and shows it nowhere, so what it holds was for whoever
//! can open the database.

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

use crate::data::search::loosely;
use crate::db::types::JsDate;

/// Entries that are read at a time.
pub const AUDIT_PAGE: usize = 50;

/// What `kind` may ask for, and how the names of its actions begin.
pub const AUDIT_KINDS: &[(&str, &[&str])] = &[
    ("accounts", &["admin.user."]),
    ("files", &["admin.upload.", "admin.trash.", "admin.orphans.", "uploads.", "convert."]),
    ("access", &["api_token.", "vault."]),
    ("settings", &["admin.registration", "mail.", "turnstile."]),
    ("releases", &["release.", "downloads."]),
];

/// Fields that hold an identifier: a run of letters nobody means when they look for "ola".
/// The whole of one finds its entries.
const IDENTIFIERS: &[&str] =
    &["by", "targetUserId", "ownerId", "uploadId", "id", "upload", "replacedBy", "grant", "token", "sha256"];

/// A word that is looked for.
#[derive(Debug, Clone, Default)]
pub struct AuditWord {
    pub text: String,
    /// Actions whose name in the reader's language has it: the log keeps codes, and only the
    /// panel knows that `admin.user.password_reset` reads "New password set".
    pub actions: Vec<String>,
}

/// How many words are looked for, as in the library.
pub const AUDIT_WORDS: usize = 12;

#[derive(Debug, Clone, Default)]
pub struct AuditQuery {
    /// Entries older than this one.
    pub before: Option<Uuid>,
    /// One of [`AUDIT_KINDS`]; anything else is all of them.
    pub kind: Option<String>,
    pub search: Vec<AuditWord>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditPerson {
    pub id: String,
    pub name: String,
    pub email: String,
    pub tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditEntry {
    pub id: Uuid,
    pub at: String,
    pub action: String,
    /// One of [`AUDIT_KINDS`].
    pub kind: Option<&'static str>,
    /// Who did it. Nobody when the account is gone, or it was no account (a token that
    /// publishes the app's builds): `detail.byEmail` may still say.
    pub by: Option<AuditPerson>,
    /// Whose account or file it was about, when the entry names one that is still there.
    pub about: Option<AuditPerson>,
    pub detail: Map<String, Value>,
    pub ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    /// Whether there are older ones: ask again with the last entry's id as `before`.
    pub more: bool,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    created_at: JsDate,
    action: String,
    detail: Option<Value>,
    ip: Option<String>,
    by_id: Option<String>,
    by_name: Option<String>,
    by_email: Option<String>,
    by_tag: Option<String>,
    about_id: Option<String>,
    about_name: Option<String>,
    about_email: Option<String>,
    about_tag: Option<String>,
}

fn person(id: Option<String>, name: Option<String>, email: Option<String>, tag: Option<String>) -> Option<AuditPerson> {
    Some(AuditPerson { id: id?, name: name.unwrap_or_default(), email: email.unwrap_or_default(), tag })
}

impl From<Row> for AuditEntry {
    fn from(row: Row) -> AuditEntry {
        AuditEntry {
            id: row.id,
            at: row.created_at.to_iso_string(),
            kind: AUDIT_KINDS
                .iter()
                .find(|(_, begin)| begin.iter().any(|b| row.action.starts_with(b)))
                .map(|(kind, _)| *kind),
            action: row.action,
            by: person(row.by_id, row.by_name, row.by_email, row.by_tag),
            about: person(row.about_id, row.about_name, row.about_email, row.about_tag),
            detail: match row.detail {
                Some(Value::Object(fields)) => fields,
                _ => Map::new(),
            },
            // "unknown" is what `client_ip` answers behind no proxy it trusts.
            ip: row.ip.filter(|ip| !ip.is_empty() && ip != "unknown"),
        }
    }
}

/// The newest entries first. The log only grows and grows at the top, so a place in it is an
/// entry, not a number: with a page by number everything moves down as somebody reads.
pub async fn page_of_audit_log(db: &PgPool, query: &AuditQuery) -> sqlx::Result<AuditPage> {
    let mut sql = QueryBuilder::<Postgres>::new(
        r#"select a."id", a."created_at", a."action", a."detail", a."ip",
             u."id" as "by_id", u."name" as "by_name", u."email" as "by_email", u."user_code" as "by_tag",
             o."id" as "about_id", o."name" as "about_name", o."email" as "about_email", o."user_code" as "about_tag"
           from "audit_log" a
           left join "user" u on u."id" = a."user_id"
           left join "user" o on o."id" = coalesce(a."detail"->>'targetUserId', a."detail"->>'ownerId')
           where true"#,
    );
    if let Some(before) = query.before {
        sql.push(
            r#" and (a."created_at", a."id") < (select b."created_at", b."id" from "audit_log" b where b."id" = "#,
        );
        sql.push_bind(before).push(")");
    }
    let kind = query.kind.as_deref().and_then(|kind| AUDIT_KINDS.iter().find(|(name, _)| *name == kind));
    if let Some((_, beginnings)) = kind {
        sql.push(" and (false");
        for beginning in *beginnings {
            sql.push(r#" or starts_with(a."action", "#).push_bind(*beginning).push(")");
        }
        sql.push(")");
    }
    for word in query.search.iter().take(AUDIT_WORDS) {
        let pattern = loosely(&word.text);
        sql.push(r#" and (a."action" = any("#).push_bind(word.actions.clone()).push(")");
        for column in [
            r#"a."ip""#,
            r#"u."name""#,
            r#"u."email""#,
            r#"u."user_code""#,
            r#"o."name""#,
            r#"o."email""#,
            r#"o."user_code""#,
        ] {
            sql.push(format!(" or {column} ~ ")).push_bind(pattern.clone());
        }
        // What an entry says, not what its fields are called: "email" is in all of them.
        sql.push(
            r#" or exists (select 1 from jsonb_each_text(
                  case when jsonb_typeof(a."detail") = 'object' then a."detail" else '{}'::jsonb end) d
                where (d."key" <> all("#,
        );
        sql.push_bind(IDENTIFIERS.iter().map(|key| key.to_string()).collect::<Vec<_>>());
        sql.push(r#") and d."value" ~ "#).push_bind(pattern);
        sql.push(r#") or d."value" = "#).push_bind(word.text.clone()).push("))");
    }
    sql.push(format!(r#" order by a."created_at" desc, a."id" desc limit {}"#, AUDIT_PAGE + 1));
    let rows: Vec<Row> = sql.build_query_as().fetch_all(db).await?;
    let more = rows.len() > AUDIT_PAGE;
    Ok(AuditPage { entries: rows.into_iter().take(AUDIT_PAGE).map(AuditEntry::from).collect(), more })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action the server writes down belongs to a kind, or the filter would hide it
    /// from whoever looks for it by kind.
    #[test]
    fn every_action_of_the_log_is_of_one_kind() {
        let sources = crate::paths::Paths::crate_dir().root.join("src");
        let mut found = std::collections::BTreeSet::new();
        let mut folders = vec![sources];
        let name = regex::Regex::new(
            r#""((?:admin|uploads|convert|api_token|vault|mail|turnstile|release|downloads)\.[a-z_]+(?:\.[a-z_]+)?)""#,
        )
        .unwrap();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if text.contains("audit") {
                        found.extend(name.captures_iter(&text).map(|c| c[1].to_string()));
                    }
                }
            }
        }
        assert!(found.contains("admin.user.password_reset") && found.contains("vault.enabled"), "{found:?}");
        for action in found {
            let kinds = AUDIT_KINDS.iter().filter(|(_, begin)| begin.iter().any(|b| action.starts_with(b)));
            assert_eq!(kinds.count(), 1, "{action}");
        }
    }
}
