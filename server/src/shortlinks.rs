//! Port of `lib/shortlinks.ts`: minting short links, and resolving them.
//!
//! Minting has two callers (the panel's action and `POST /api/shortlinks`).
//! [`normalize_target`] is a SECURITY CONTROL, not a convenience: a shortener
//! that will redirect to a `javascript:` URL is an XSS vector on whichever
//! domain serves it, so there is exactly one implementation and both entry
//! points go through it.

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::config::{Config, js_trim};
use crate::db::models::{Columns, JsDate, ShortLink};
use crate::media::bots::is_preview_bot;
use crate::media::serve::first_header;
use crate::naming::{SHORT_CODE_MAX, scoped_short_code};

/// Why a short link could not be created (`ShortLinkIssue`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLinkIssue {
    InvalidUrl,
    InvalidCode,
    CodeTaken,
    CodeTooLong,
    RootNotAllowed,
    NoTag,
    /// Not upstream, where a password of spaces only made a link without one.
    InvalidPassword,
    Error,
}

impl ShortLinkIssue {
    pub fn as_str(self) -> &'static str {
        match self {
            ShortLinkIssue::InvalidUrl => "invalid-url",
            ShortLinkIssue::InvalidCode => "invalid-code",
            ShortLinkIssue::CodeTaken => "code-taken",
            ShortLinkIssue::CodeTooLong => "code-too-long",
            ShortLinkIssue::RootNotAllowed => "root-not-allowed",
            ShortLinkIssue::NoTag => "no-tag",
            ShortLinkIssue::InvalidPassword => "invalid-password",
            ShortLinkIssue::Error => "error",
        }
    }
}

/// `CreateShortLinkResult`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateShortLinkResult {
    Ok { code: String, url: String },
    Refused(ShortLinkIssue),
}

impl CreateShortLinkResult {
    /// `{ ok: true, code, url }` / `{ ok: false, reason }`
    pub fn to_json(&self) -> Value {
        match self {
            CreateShortLinkResult::Ok { code, url } => serde_json::json!({ "ok": true, "code": code, "url": url }),
            CreateShortLinkResult::Refused(r) => serde_json::json!({ "ok": false, "reason": r.as_str() }),
        }
    }
}

/// `CreateShortLinkInput`, as the raw values the caller sent (the action
/// passes the client's object through; the HTTP route validated types first).
#[derive(Debug, Clone, Default)]
pub struct CreateShortLinkInput {
    pub target: Value,
    pub custom_code: Option<Value>,
    pub expires_in_days: Option<Value>,
    pub password: Option<Value>,
    /// Prefix the link with the owner's tag; defaults to true.
    pub use_user_code: Option<Value>,
}

/// Longest raw target this will even try to parse.
pub const TARGET_MAX: usize = 4096;
/// Longest raw custom code accepted before slugifying.
const CUSTOM_CODE_MAX: usize = 256;
/// Longest expiry a caller may ask for, in days (10 years).
const EXPIRY_MAX_DAYS: f64 = 3650.0;
const MS_PER_DAY: f64 = 86_400_000.0;

/// `/^([a-zA-Z][a-zA-Z0-9+.-]*):/`: the scheme a value starts with, if any.
fn scheme_of(input: &str) -> Option<&str> {
    let b = input.as_bytes();
    if b.is_empty() || !b[0].is_ascii_alphabetic() {
        return None;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'+' | b'.' | b'-')) {
        i += 1;
    }
    if i < b.len() && b[i] == b':' { Some(&input[..i]) } else { None }
}

/// Accept what people actually type: a bare host is promoted to `https://`.
/// Returns the normalised absolute URL, or `None` when it cannot be made into
/// one (any non-web scheme is refused outright).
pub fn normalize_target(raw: &str) -> Option<String> {
    // Length before trim (UTF-16 units, as `.length`).
    if raw.encode_utf16().count() > TARGET_MAX {
        return None;
    }
    let input = js_trim(raw);
    if input.is_empty() {
        return None;
    }
    let scheme = scheme_of(input);
    if let Some(s) = scheme {
        let s = s.to_ascii_lowercase();
        if s != "http" && s != "https" {
            return None;
        }
    }
    let candidate = if scheme.is_some() { input.to_string() } else { format!("https://{input}") };
    let url = url::Url::parse(&candidate).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    // A hostname with no dot is almost certainly a typo rather than an
    // intranet name.
    let host = url.host_str().unwrap_or("");
    if !host.contains('.') && host != "localhost" {
        return None;
    }
    Some(url.to_string())
}

/// Days from now to an absolute expiry, or `None` for "never". Non-numbers,
/// non-finite and non-positive values mean "never"; clamped to 10 years.
pub fn expiry_from_days(days: Option<&Value>) -> Option<JsDate> {
    let d = days.and_then(|v| match v {
        Value::Number(n) => n.as_f64(),
        _ => crate::rpc::tagged::raw_num(v).filter(|_| v.is_object()),
    })?;
    if !d.is_finite() || d <= 0.0 {
        return None;
    }
    let ms = JsDate::now().millis() as f64 + d.min(EXPIRY_MAX_DAYS) * MS_PER_DAY;
    JsDate::from_millis(ms.trunc() as i64)
}

/// Absolute short link: SHORTLINK_URL + "/" + code when a dedicated shortener
/// domain is configured, else APP_URL + "/s/" + code.
///
/// Not upstream: a code that domain keeps for the site itself (`api`) has its `/s/` there too.
pub fn short_link_url(config: &Config, stored: &str) -> String {
    let own_domain = config.short_url != config.app_url;
    if own_domain && !crate::http::proxy::is_passthrough(&format!("/{stored}")) {
        return format!("{}/{stored}", config.short_url);
    }
    format!("{}/s/{stored}", config.short_url)
}

async fn is_code_taken(db: &PgPool, stored: &str) -> sqlx::Result<bool> {
    let hit: Option<uuid::Uuid> =
        sqlx::query_scalar(r#"select "id" from "short_links" where "short_links"."code" = $1 limit 1"#)
            .bind(stored)
            .fetch_optional(db)
            .await?;
    Ok(hit.is_some())
}

/// Random leaf, unique within the scope it will be stored under.
async fn unique_code(db: &PgPool, tag: Option<&str>) -> anyhow::Result<String> {
    for _ in 0..50 {
        let c = crate::ids::human_code(7);
        if !is_code_taken(db, &scoped_short_code(tag, &c)).await? {
            return Ok(c);
        }
    }
    anyhow::bail!("Could not allocate a unique code")
}

/// A thrown error (`TypeError` on a value of the wrong type, the code
/// allocator giving up, the database failing).
pub type Thrown = anyhow::Error;

/// `x?.trim()` on a raw value: `None` for null/undefined, the trimmed string,
/// or the TypeError a non-string raises.
fn optional_trim(value: Option<&Value>, what: &str) -> Result<Option<String>, Thrown> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) if crate::rpc::tagged::is_undefined(v) => Ok(None),
        Some(Value::String(s)) => Ok(Some(js_trim(s).to_string())),
        Some(_) => Err(anyhow::anyhow!("input.{what}?.trim is not a function")),
    }
}

/// Mint a short link for `owner_id`: the whole decision, minus how the caller
/// authenticated and whether a cache needs revalidating.
pub async fn create_short_link_for(
    db: &PgPool,
    config: &Config,
    owner_id: &str,
    input: &CreateShortLinkInput,
) -> Result<CreateShortLinkResult, Thrown> {
    use CreateShortLinkResult::Refused;
    let target = match &input.target {
        Value::String(s) => normalize_target(s),
        // `raw.length > TARGET_MAX` is false for a non-string, then `raw.trim()` throws.
        Value::Null => return Err(anyhow::anyhow!("Cannot read properties of null (reading 'length')")),
        v if crate::rpc::tagged::is_undefined(v) => {
            return Err(anyhow::anyhow!("Cannot read properties of undefined (reading 'length')"));
        }
        _ => return Err(anyhow::anyhow!("raw.trim is not a function")),
    };
    let Some(target) = target else {
        return Ok(Refused(ShortLinkIssue::InvalidUrl));
    };
    let Some(prefs) = crate::data::user_prefs::get_user_prefs(db, owner_id).await? else {
        return Ok(Refused(ShortLinkIssue::Error));
    };
    // Scope, enforced here rather than in the form.
    let wants_prefix = !matches!(input.use_user_code, Some(Value::Bool(false)));
    let tag: Option<String> = if wants_prefix {
        match prefs.user_code.clone().filter(|t| !t.is_empty()) {
            Some(t) => Some(t),
            None => return Ok(Refused(ShortLinkIssue::NoTag)),
        }
    } else {
        if !crate::data::user_prefs::may_create_root_short_link(prefs.role.as_deref(), prefs.allow_root_short_links) {
            return Ok(Refused(ShortLinkIssue::RootNotAllowed));
        }
        None
    };
    let custom = optional_trim(input.custom_code.as_ref(), "customCode")?.filter(|c| !c.is_empty());
    let code = match &custom {
        Some(c) => {
            if c.encode_utf16().count() > CUSTOM_CODE_MAX {
                return Ok(Refused(ShortLinkIssue::CodeTooLong));
            }
            let slug = crate::ids::slugify(c);
            if slug.is_empty() {
                return Ok(Refused(ShortLinkIssue::InvalidCode));
            }
            slug
        }
        None => unique_code(db, tag.as_deref()).await?,
    };
    let stored = scoped_short_code(tag.as_deref(), &code);
    // short_links.code is varchar(64); the scoped form has to fit.
    if stored.encode_utf16().count() > SHORT_CODE_MAX {
        return Ok(Refused(ShortLinkIssue::CodeTooLong));
    }
    // `/s/{tag}/unlock` is the password page of the link `/s/{tag}`: a link with that address
    // was created, listed, and answered 404.
    let unlock_page = tag.is_some() && code == "unlock";
    if custom.is_some() && (unlock_page || is_code_taken(db, &stored).await?) {
        return Ok(Refused(ShortLinkIssue::CodeTaken));
    }
    let typed = input.password.as_ref().and_then(Value::as_str).is_some_and(|p| !p.is_empty());
    let password = optional_trim(input.password.as_ref(), "password")?.filter(|p| !p.is_empty());
    if typed && password.is_none() {
        return Ok(Refused(ShortLinkIssue::InvalidPassword));
    }
    let password_hash = match password {
        Some(p) => Some(crate::password::hash_password(&p).await?),
        None => None,
    };
    let expires_at = expiry_from_days(input.expires_in_days.as_ref());
    let inserted = sqlx::query(
        r#"insert into "short_links" ("owner_id", "code", "target", "expires_at", "password_hash") values ($1, $2, $3, $4, $5)"#,
    )
    .bind(owner_id)
    .bind(&stored)
    .bind(&target)
    .bind(expires_at)
    .bind(&password_hash)
    .execute(db)
    .await;
    if let Err(err) = inserted {
        // Unique index race: somebody claimed the code between check and insert.
        if crate::uploads::is_unique_violation(&err) {
            return Ok(Refused(ShortLinkIssue::CodeTaken));
        }
        return Ok(Refused(ShortLinkIssue::Error));
    }
    let url = short_link_url(config, &stored);
    Ok(CreateShortLinkResult::Ok { code: stored, url })
}

/// Not upstream: what may be changed about a link that exists. All of it but its address, which
/// is what somebody else holds; upstream has `retargetShortLink`, which no page of it calls.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShortLinkChange {
    pub target: Option<String>,
    /// `Some(None)`: never expires.
    pub expires_at: Option<Option<JsDate>>,
    /// `Some(None)`: no password.
    pub password: Option<Option<String>>,
}

/// Longest password of a link. scrypt's first step is linear in it: an unbounded one is CPU
/// the caller gets to spend for us.
pub const PASSWORD_MAX: usize = 1024;

impl ShortLinkChange {
    /// The panel's `{ target?, expiresAt?, password? }`, or why it is refused.
    pub fn read(raw: Option<&Value>) -> Result<ShortLinkChange, &'static str> {
        let field = |name: &str| crate::js_value::prop(raw, name).filter(|v| !crate::rpc::tagged::is_undefined(v));
        let target = match field("target") {
            None => None,
            Some(v) => Some(v.as_str().and_then(normalize_target).ok_or(ShortLinkIssue::InvalidUrl.as_str())?),
        };
        let expires_at = match field("expiresAt") {
            None => None,
            Some(v) => {
                let when = crate::uploads::parse_expiry(Some(v)).map_err(|_| "invalid-expiry")?;
                let latest = JsDate::from_millis(JsDate::now().millis() + (EXPIRY_MAX_DAYS * MS_PER_DAY) as i64);
                Some(when.map(|when| latest.filter(|latest| latest.millis() < when.millis()).unwrap_or(when)))
            }
        };
        let password = match field("password") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => {
                // Without the spaces around it, as when a link is made and when it is opened.
                let password = v.as_str().map(js_trim).unwrap_or_default();
                if password.is_empty() {
                    return Err(ShortLinkIssue::InvalidPassword.as_str());
                }
                if password.encode_utf16().count() > PASSWORD_MAX {
                    return Err("password-too-long");
                }
                Some(Some(password.to_string()))
            }
        };
        Ok(ShortLinkChange { target, expires_at, password })
    }
}

/// Change a link of `owner_id`. `false`: there is no such link of theirs.
pub async fn edit_short_link_for(
    db: &PgPool,
    owner_id: &str,
    id: Option<&str>,
    change: ShortLinkChange,
) -> Result<bool, Thrown> {
    let (sets_password, password_hash) = match change.password {
        None => (false, None),
        Some(None) => (true, None),
        Some(Some(p)) => (true, Some(crate::password::hash_password(&p).await?)),
    };
    let done = sqlx::query(
        r#"update "short_links" set
             "target" = coalesce($3, "target"),
             "expires_at" = case when $4 then $5 else "expires_at" end,
             "password_hash" = case when $6 then $7 else "password_hash" end
           where "id" = $1::uuid and "owner_id" = $2"#,
    )
    .bind(id)
    .bind(owner_id)
    .bind(change.target)
    .bind(change.expires_at.is_some())
    .bind(change.expires_at.flatten())
    .bind(sets_password)
    .bind(password_hash)
    .execute(db)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Not upstream: remove the links of `owner_id` that have expired. Nothing else ever removed
/// them, and each kept its address taken. Answers how many there were.
pub async fn delete_expired_short_links(db: &PgPool, owner_id: &str) -> sqlx::Result<u64> {
    let done = sqlx::query(r#"delete from "short_links" where "owner_id" = $1 and "expires_at" <= $2"#)
        .bind(owner_id)
        .bind(JsDate::now())
        .execute(db)
        .await?;
    Ok(done.rows_affected())
}

/// A plain-text response the way `new Response("text", {status})` builds one.
pub fn text_response(status: StatusCode, body: &str) -> Response {
    let mut res = (status, body.to_string()).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain;charset=UTF-8"));
    res
}

/// `Response.redirect(url, 302)`: no body, `Location` serialised by the URL parser.
pub fn redirect_302(location: &str) -> Response {
    let mut res = StatusCode::FOUND.into_response();
    let href = url::Url::parse(location).map(|u| u.to_string()).unwrap_or_else(|_| location.to_string());
    if let Ok(v) = HeaderValue::from_str(&href) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

/// Whether a request for a short link is somebody opening it. Not upstream, which counted
/// every request: a link pasted into a chat had its first clicks from the programs that draw
/// its preview (a file's views leave the same programs out), and `HEAD` opens nothing.
pub fn is_a_click(method: &Method, headers: &HeaderMap) -> bool {
    method != Method::HEAD && !is_preview_bot(first_header(headers, "user-agent").as_deref())
}

/// Resolve a stored short-link code to its redirect: 404 unknown, 410 expired,
/// the unlock page for a password-protected link without a valid token, else
/// a 302 to the target (the click is counted in the background, when it [`is_a_click`]).
pub async fn redirect_short_link(
    db: &PgPool,
    config: &Config,
    stored: &str,
    click: bool,
    read_cookie: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<Response> {
    let sql =
        format!(r#"select {} from {} where "short_links"."code" = $1 limit 1"#, ShortLink::COLUMNS, ShortLink::TABLE);
    let link: Option<ShortLink> = sqlx::query_as(&sql).bind(stored).fetch_optional(db).await?;
    let Some(link) = link else {
        return Ok(text_response(StatusCode::NOT_FOUND, "Not found"));
    };
    if link.expires_at.is_some_and(|e| e.millis() <= JsDate::now().millis()) {
        return Ok(text_response(StatusCode::GONE, "This link has expired"));
    }
    if let Some(hash) = link.password_hash.as_deref().filter(|h| !h.is_empty()) {
        let id = link.id.to_string();
        let token = read_cookie(&crate::password::unlock_cookie_name(crate::password::UnlockScope::Shortlink, &id));
        if !crate::password::verify_shortlink_unlock_token(&config.auth.secret, token.as_deref(), &id, hash) {
            // `stored` may contain a slash; it is already a path.
            return Ok(redirect_302(&format!("{}/s/{stored}/unlock", config.app_url)));
        }
    }
    if !click {
        return Ok(redirect_302(&link.target));
    }
    let pool = db.clone();
    let id = link.id;
    tokio::spawn(async move {
        let _ = sqlx::query(
            r#"update "short_links" set "clicks" = "short_links"."clicks" + 1, "last_used_at" = $1 where "short_links"."id" = $2"#,
        )
        .bind(JsDate::now())
        .bind(id)
        .execute(&pool)
        .await;
    });
    Ok(redirect_302(&link.target))
}

/// A short link as listed by the panel (`links` page, `listShortLinks` mapping).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    pub id: uuid::Uuid,
    pub code: String,
    /// Not upstream, whose page puts `/s/` before the code on a domain of the links' own as
    /// well: the address in the list was longer than the one a new link was copied with.
    pub url: String,
    pub target: String,
    pub clicks: i32,
    pub has_password: bool,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub created_at: String,
}

/// `SELECT * FROM short_links WHERE owner_id = $1 ORDER BY created_at DESC`.
pub async fn list_short_links(db: &PgPool, owner_id: &str) -> sqlx::Result<Vec<ShortLink>> {
    let sql = format!(
        r#"select {} from {} where "short_links"."owner_id" = $1 order by "short_links"."created_at" desc"#,
        ShortLink::COLUMNS,
        ShortLink::TABLE
    );
    sqlx::query_as(&sql).bind(owner_id).fetch_all(db).await
}

#[cfg(test)]
mod tests {
    //! tests/unit/shortlink-target.test.ts
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(normalize_target("google.pl").as_deref(), Some("https://google.pl/"));
        assert_eq!(
            normalize_target("  https://Example.COM/a b?x=1  ").as_deref(),
            Some("https://example.com/a%20b?x=1")
        );
        assert_eq!(normalize_target("http://localhost:3000/x").as_deref(), Some("http://localhost:3000/x"));
        assert_eq!(normalize_target("javascript:alert(1)"), None);
        assert_eq!(normalize_target("JavaScript:alert(1)"), None);
        assert_eq!(normalize_target("data:text/html,x"), None);
        assert_eq!(normalize_target("ftp://example.com"), None);
        assert_eq!(normalize_target("intranet"), None);
        assert_eq!(normalize_target(""), None);
        assert_eq!(normalize_target("   "), None);
        assert_eq!(normalize_target(&format!("https://example.com/{}", "a".repeat(5000))), None);
        assert_eq!(normalize_target("www.google.pl/search?q=a").as_deref(), Some("https://www.google.pl/search?q=a"));
        for bad in [
            "  javascript:alert(1)",
            "\njavascript:alert(1)",
            "java\tscript:alert(1)",
            "java\nscript:alert(1)",
            "vbscript:x",
            "file:///etc/passwd",
            "notaurl",
        ] {
            assert_eq!(normalize_target(bad), None, "{bad:?}");
        }
        assert!(normalize_target(&format!("https://example.com/{}", "a".repeat(3000))).is_some());
        assert_eq!(normalize_target("http://example.com/x").as_deref(), Some("http://example.com/x"));
    }

    #[test]
    fn expiry_and_urls() {
        assert!(expiry_from_days(Some(&serde_json::json!(0))).is_none());
        assert!(expiry_from_days(Some(&serde_json::json!(-3))).is_none());
        assert!(expiry_from_days(Some(&serde_json::json!("5"))).is_none());
        assert!(expiry_from_days(None).is_none());
        let d = expiry_from_days(Some(&serde_json::json!(1e308))).unwrap();
        assert!(d.millis() - JsDate::now().millis() <= (3650.0 * MS_PER_DAY) as i64);
        let c = Config::from_env_map(&Default::default()).unwrap();
        assert_eq!(short_link_url(&c, "tag/x"), "http://localhost:8420/s/tag/x");
        let own = [("SHORTLINK_URL".to_string(), "https://s.example.com".to_string())].into_iter().collect();
        let own = Config::from_env_map(&own).unwrap();
        assert_eq!(short_link_url(&own, "tag/x"), "https://s.example.com/tag/x");
        assert_eq!(short_link_url(&own, "iconic"), "https://s.example.com/iconic");
        assert_eq!(short_link_url(&own, "api"), "https://s.example.com/s/api");
    }

    #[test]
    fn a_change_says_only_what_changes() {
        let read = |v: Value| ShortLinkChange::read(Some(&v));
        assert_eq!(read(serde_json::json!({})), Ok(ShortLinkChange::default()));
        assert_eq!(
            read(serde_json::json!({ "target": "example.org", "expiresAt": null, "password": null })),
            Ok(ShortLinkChange {
                target: Some("https://example.org/".into()),
                expires_at: Some(None),
                password: Some(None)
            })
        );
        assert_eq!(read(serde_json::json!({ "target": "javascript:alert(1)" })), Err("invalid-url"));
        assert_eq!(read(serde_json::json!({ "target": null })), Err("invalid-url"));
        assert_eq!(read(serde_json::json!({ "expiresAt": "soon" })), Err("invalid-expiry"));
        assert_eq!(read(serde_json::json!({ "password": "   " })), Err("invalid-password"));
        assert_eq!(read(serde_json::json!({ "password": 7 })), Err("invalid-password"));
        assert_eq!(read(serde_json::json!({ "password": "a".repeat(1025) })), Err("password-too-long"));
        assert_eq!(read(serde_json::json!({ "password": " pw " })).unwrap().password, Some(Some("pw".into())));
        // Ten years at most, as for a new link.
        let far = read(serde_json::json!({ "expiresAt": "9000-01-01T00:00:00Z" })).unwrap().expires_at;
        let days = (far.flatten().unwrap().millis() - JsDate::now().millis()) as f64 / MS_PER_DAY;
        assert!((3649.0..=3650.0).contains(&days), "{days}");
    }
}
