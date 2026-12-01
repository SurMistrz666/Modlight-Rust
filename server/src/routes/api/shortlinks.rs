//! Port of `app/api/shortlinks/route.ts`: the caller's short links over HTTP
//! (shortening the clipboard is a hotkey in the desktop client, and a hotkey
//! cannot invoke a server action).
//!
//! Minting goes through `shortlinks::create_short_link_for`, the same core the
//! panel's action uses: its target normalisation refuses `javascript:` and
//! `data:` URLs, and that guard existing in only one of two paths is how a
//! shortener becomes an XSS vector on its own domain.
//!
//! Every answer is a JSON body; a refusal carries `ok: false` and a `reason`
//! (the contract), plus a `message`. Upstream sends the message only for a
//! MALFORMED request; here (not upstream, additive) every refusal has one, in
//! the request's language, because ShareX shows a field of the answer as it is
//! (docs/SHAREX.md): the panel's own words for the reason, `links.issue.*`.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde::Serialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::api_caller::{ApiAuth, ApiCaller, resolve_api_caller};
use crate::api_json::{JSON_BODY_MAX, json_private, read_json_object};
use crate::api_token::{TokenCapability, TokenScope};
use crate::auth_helpers::Sessions;
use crate::db::types::JsDate;
use crate::error::{AppError, AppResult};
use crate::i18n::Arg;
use crate::shortlinks::{
    CreateShortLinkInput, CreateShortLinkResult, ShortLinkIssue, TARGET_MAX, create_short_link_for, short_link_url,
};
use crate::state::AppState;

/// Creations allowed per account, and the window they are counted over.
const CREATE_LIMIT: u32 = 60;
const CREATE_WINDOW_MS: i64 = 60_000;

/// Not upstream: links an account may create per day with `links` tokens, on
/// top of [`CREATE_LIMIT`]. That token sits in a plain text file, so what
/// somebody who found one can do with the owner's domain stays small; `write`
/// and `full` tokens and the panel have no such limit. Counted in memory, like
/// every rate limit here (a restart starts a new day).
pub const LINKS_SCOPE_DAILY_LIMIT: u32 = 500;
pub const LINKS_SCOPE_DAILY_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// The bucket [`LINKS_SCOPE_DAILY_LIMIT`] is counted in.
pub fn links_scope_daily_key(owner_id: &str) -> String {
    format!("shortlink-create-links:{owner_id}")
}

/// scrypt's first step is linear in the password: an unbounded one is CPU the
/// caller gets to spend for us.
const PASSWORD_MAX: usize = 1024;

/// Every field is bounded (4 KiB target, 256-char code, 1 KiB password).
const BODY_MAX: usize = JSON_BODY_MAX;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/shortlinks", get(list).post(create))
}

/// How each refusal reaches the wire. `no-tag` is 422, not 409: a client
/// reading 409 as "taken, try another" would loop, and no fresh code helps an
/// account that has no tag yet.
fn status_of(reason: ShortLinkIssue) -> StatusCode {
    match reason {
        ShortLinkIssue::InvalidUrl | ShortLinkIssue::InvalidCode | ShortLinkIssue::CodeTooLong => {
            StatusCode::BAD_REQUEST
        }
        ShortLinkIssue::CodeTaken => StatusCode::CONFLICT,
        ShortLinkIssue::RootNotAllowed => StatusCode::FORBIDDEN,
        ShortLinkIssue::NoTag => StatusCode::UNPROCESSABLE_ENTITY,
        ShortLinkIssue::Error => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `{ ok: false, reason, message? }`
///
/// Without a `message` of its own the refusal gets the panel's words for it.
fn refuse(
    state: &AppState,
    headers: &HeaderMap,
    reason: ShortLinkIssue,
    message: Option<&str>,
    status: Option<StatusCode>,
) -> Response {
    let locale = crate::i18n::request::request_locale(headers);
    let words = || state.messages.t(locale, "links", &format!("issue.{}", reason.as_str()), &[]);
    let message = message.filter(|m| !m.is_empty()).map(str::to_string).unwrap_or_else(words);
    let mut body = Map::new();
    body.insert("ok".into(), json!(false));
    body.insert("reason".into(), json!(reason.as_str()));
    body.insert("message".into(), json!(message));
    json_private(status.unwrap_or_else(|| status_of(reason)), &Value::Object(body))
}

/// The caller and its token's scope (`None`: a browser session), or
/// `{ ok: false, ...refusal }` with the refusal's status.
fn caller_or_refusal(auth: ApiAuth<ApiCaller>) -> AppResult<(ApiCaller, Option<TokenScope>)> {
    match auth {
        ApiAuth::Ok { caller, scope } => Ok((caller, scope)),
        ApiAuth::Refused { status, body } => {
            let mut out = Map::new();
            out.insert("ok".into(), json!(false));
            if let Value::Object(fields) = body {
                out.extend(fields);
            }
            Err(AppError::Response(Box::new(json_private(status, &Value::Object(out)))))
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkItem {
    id: Uuid,
    code: String,
    url: String,
    target: String,
    clicks: i32,
    has_password: bool,
    last_used_at: Option<String>,
    expires_at: Option<String>,
    created_at: String,
}

/// GET: the caller's own short links, newest first.
async fn list(State(state): State<AppState>, Sessions(session): Sessions, req: Request) -> AppResult<Response> {
    let (parts, _) = req.into_parts();
    let auth = resolve_api_caller(&state, &session, &parts.headers, TokenCapability::Read).await?;
    let (owner, _) = caller_or_refusal(auth)?;
    // `has_password` asked as a boolean in SQL so the hash never leaves
    // Postgres at all.
    type Row = (Uuid, String, String, i32, bool, Option<JsDate>, Option<JsDate>, JsDate);
    let rows: Vec<Row> = sqlx::query_as(
        r#"select "id", "code", "target", "clicks", "password_hash" is not null, "last_used_at", "expires_at", "created_at"
           from "short_links" where "short_links"."owner_id" = $1 order by "short_links"."created_at" desc"#,
    )
    .bind(&owner.id)
    .fetch_all(&state.db)
    .await?;
    let links: Vec<LinkItem> = rows
        .into_iter()
        .map(|(id, code, target, clicks, has_password, last_used_at, expires_at, created_at)| LinkItem {
            id,
            // Absolute, built the way the panel builds it: a client never has
            // to know whether there is a separate shortener domain.
            url: short_link_url(&state.config, &code),
            code,
            target,
            clicks,
            has_password,
            last_used_at: last_used_at.map(|d| d.to_iso_string()),
            expires_at: expires_at.map(|d| d.to_iso_string()),
            created_at: created_at.to_iso_string(),
        })
        .collect();
    Ok(json_private(StatusCode::OK, &json!({ "links": links })))
}

/// POST: mint a short link. Body `{ target, customCode?, expiresInDays?,
/// password?, useUserCode? }`.
async fn create(State(state): State<AppState>, Sessions(session): Sessions, req: Request) -> AppResult<Response> {
    let (parts, body) = req.into_parts();
    // Not upstream: `shorten`, which `write` and `full` grant and the `links`
    // scope is made of (ShareX's URL shortener); upstream asks for `write`.
    let auth = resolve_api_caller(&state, &session, &parts.headers, TokenCapability::Shorten).await?;
    let (owner, scope) = caller_or_refusal(auth)?;

    // Priced per call: a link may carry a password and hashing runs scrypt.
    // Keyed on the account (a token is an account; rotating IPs would sidestep
    // an address key).
    let gate =
        crate::password::check_rate_limit(&format!("shortlink-create:{}", owner.id), CREATE_LIMIT, CREATE_WINDOW_MS);
    if !gate.allowed {
        return Ok(rate_limited("Too many short links. Try again shortly.", gate.retry_after_ms));
    }

    // `readCreateInput`: the same Content-Type (CSRF control), size and shape
    // rules as `read_json_object`, each refusal as `reason: "error"`.
    let b = match read_json_object(&parts.headers, body, BODY_MAX).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(refuse(&state, &parts.headers, ShortLinkIssue::Error, Some(&e.message), Some(e.status)));
        }
    };
    let input = match read_create_input(&b) {
        Ok(input) => input,
        Err((reason, message)) => {
            return Ok(refuse(&state, &parts.headers, reason, Some(&message), Some(StatusCode::BAD_REQUEST)));
        }
    };

    // Not upstream: what a `links` token may not ask for, and its daily limit.
    if scope == Some(TokenScope::Links) {
        if let Some(refused) = links_scope_refusal(&input) {
            return Ok(json_private(StatusCode::FORBIDDEN, &refused));
        }
        let daily = crate::password::check_rate_limit(
            &links_scope_daily_key(&owner.id),
            LINKS_SCOPE_DAILY_LIMIT,
            LINKS_SCOPE_DAILY_WINDOW_MS,
        );
        if !daily.allowed {
            return Ok(rate_limited(
                &format!(
                    "Too many short links today: tokens with the \"links\" scope create at most {LINKS_SCOPE_DAILY_LIMIT} a day."
                ),
                daily.retry_after_ms,
            ));
        }
    }

    // Caught here rather than in the core: this endpoint's contract is that
    // EVERY answer is JSON with a `reason`.
    let result = match create_short_link_for(&state.db, &state.config, &owner.id, &input).await {
        Ok(r) => r,
        Err(err) => {
            tracing::error!(error = ?err, "short link creation failed");
            return Ok(refuse(&state, &parts.headers, ShortLinkIssue::Error, None, None));
        }
    };
    match result {
        CreateShortLinkResult::Refused(reason) => {
            // Not upstream: the core calls an address it will not even parse
            // "invalid"; the words for it say what is wrong.
            let too_long = reason == ShortLinkIssue::InvalidUrl
                && input.target.as_str().is_some_and(|t| t.encode_utf16().count() > TARGET_MAX);
            let words = too_long.then(|| {
                let locale = crate::i18n::request::request_locale(&parts.headers);
                state.messages.t(locale, "sharex", "addressTooLong", &[("max", Arg::Str(TARGET_MAX.to_string()))])
            });
            Ok(refuse(&state, &parts.headers, reason, words.as_deref(), None))
        }
        // No revalidation: there is no router cache behind a desktop client.
        ok @ CreateShortLinkResult::Ok { .. } => Ok(json_private(StatusCode::CREATED, &ok.to_json())),
    }
}

/// 429 with `Retry-After`.
fn rate_limited(message: &str, retry_after_ms: i64) -> Response {
    let mut res = json_private(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({ "ok": false, "reason": "rate-limited", "message": message }),
    );
    let secs = (retry_after_ms as f64 / 1000.0).ceil() as i64;
    if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
        res.headers_mut().insert("retry-after", v);
    }
    res
}

/// Not upstream (security review 2026-11-30, M5): a `links` token makes links
/// with a generated code under the account's tag, which is all ShareX's
/// shortener needs. A chosen code, or one at the root of the domain, reads
/// like a page of the site (`https://host/login`), so a token found in a
/// settings folder must not be able to ask for one.
fn links_scope_refusal(input: &CreateShortLinkInput) -> Option<Value> {
    let chosen = if input.custom_code.is_some() {
        "choose a code (\"customCode\")"
    } else if input.use_user_code == Some(Value::Bool(false)) {
        "leave out the account's tag (\"useUserCode\": false)"
    } else {
        return None;
    };
    Some(json!({
        "ok": false,
        "reason": "insufficient_scope",
        "message": format!(
            "This API token is scoped to \"links\" and may not {chosen}. Leave it out, or use a token with the \"write\" scope (or wider)."
        ),
        "scope": TokenScope::Links.as_str(),
        "required_scope": TokenScope::Write.as_str(),
    }))
}

/// `undefined` or `null`: the field was not supplied.
fn absent(v: Option<&Value>) -> bool {
    matches!(v, None | Some(Value::Null))
}

/// Validate the body into the core's input. Every optional field is absent or
/// exactly its type: a wrong type is refused, never coerced or ignored (an
/// ignored `customCode` would hand back a random link the client believes is
/// the name it asked for). Value rules stay in the core.
fn read_create_input(b: &Map<String, Value>) -> Result<CreateShortLinkInput, (ShortLinkIssue, String)> {
    let malformed = |m: &str| Err((ShortLinkIssue::Error, m.to_string()));
    let Some(Value::String(target)) = b.get("target") else {
        return Err((ShortLinkIssue::InvalidUrl, "`target` is required and must be a string.".into()));
    };
    if !absent(b.get("customCode")) && !b["customCode"].is_string() {
        return Err((ShortLinkIssue::InvalidCode, "`customCode` must be a string.".into()));
    }
    if !absent(b.get("expiresInDays")) && !crate::api_json::is_js_number(&b["expiresInDays"]) {
        return malformed("`expiresInDays` must be a number of days.");
    }
    if !absent(b.get("password")) && !b["password"].is_string() {
        return malformed("`password` must be a string.");
    }
    if b.get("password").and_then(Value::as_str).is_some_and(|p| p.encode_utf16().count() > PASSWORD_MAX) {
        return malformed(&format!("`password` must be at most {PASSWORD_MAX} characters."));
    }
    if !absent(b.get("useUserCode")) && !b["useUserCode"].is_boolean() {
        return malformed("`useUserCode` must be a boolean.");
    }
    let keep = |key: &str, ok: fn(&Value) -> bool| b.get(key).filter(|v| ok(v)).cloned();
    Ok(CreateShortLinkInput {
        target: Value::String(target.clone()),
        custom_code: keep("customCode", Value::is_string),
        expires_in_days: keep("expiresInDays", crate::api_json::is_js_number),
        password: keep("password", Value::is_string),
        // Left out when absent so the core's own default (prefixed) applies.
        use_user_code: keep("useUserCode", Value::is_boolean),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(v: Value) -> Result<CreateShortLinkInput, (ShortLinkIssue, String)> {
        read_create_input(v.as_object().unwrap())
    }

    #[test]
    fn create_input_refuses_wrong_types() {
        let e = input(json!({})).unwrap_err();
        assert_eq!(e, (ShortLinkIssue::InvalidUrl, "`target` is required and must be a string.".into()));
        let e = input(json!({ "target": "x", "customCode": 5 })).unwrap_err();
        assert_eq!(e.0, ShortLinkIssue::InvalidCode);
        let e = input(json!({ "target": "x", "expiresInDays": "5" })).unwrap_err();
        assert_eq!(e, (ShortLinkIssue::Error, "`expiresInDays` must be a number of days.".into()));
        let e = input(json!({ "target": "x", "password": "p".repeat(1025) })).unwrap_err();
        assert_eq!(e.1, "`password` must be at most 1024 characters.");
        let e = input(json!({ "target": "x", "useUserCode": "no" })).unwrap_err();
        assert_eq!(e.1, "`useUserCode` must be a boolean.");
        let ok = input(json!({ "target": "x", "customCode": null, "expiresInDays": 3, "useUserCode": false })).unwrap();
        assert!(ok.custom_code.is_none());
        assert_eq!(ok.expires_in_days, Some(json!(3)));
        assert_eq!(ok.use_user_code, Some(json!(false)));
        assert!(input(json!({ "target": "x", "password": "p".repeat(1024) })).is_ok());
    }

    #[test]
    fn a_links_token_chooses_neither_code_nor_place() {
        for (body, word) in [
            (json!({ "target": "x", "customCode": "login" }), "customCode"),
            (json!({ "target": "x", "customCode": "" }), "customCode"),
            (json!({ "target": "x", "useUserCode": false }), "useUserCode"),
            (json!({ "target": "x", "customCode": "login", "useUserCode": false }), "customCode"),
        ] {
            let refused = links_scope_refusal(&input(body).unwrap()).unwrap();
            assert_eq!((refused["ok"].clone(), refused["reason"].clone()), (json!(false), json!("insufficient_scope")));
            assert_eq!((refused["scope"].clone(), refused["required_scope"].clone()), (json!("links"), json!("write")));
            assert!(refused["message"].as_str().unwrap().contains(word), "{refused}");
        }
        for body in [
            json!({ "target": "x" }),
            json!({ "target": "x", "customCode": null, "useUserCode": null }),
            json!({ "target": "x", "useUserCode": true, "expiresInDays": 3, "password": "pw" }),
        ] {
            assert_eq!(links_scope_refusal(&input(body).unwrap()), None);
        }
    }

    #[test]
    fn statuses() {
        assert_eq!(status_of(ShortLinkIssue::NoTag), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(status_of(ShortLinkIssue::RootNotAllowed), StatusCode::FORBIDDEN);
        assert_eq!(status_of(ShortLinkIssue::CodeTaken), StatusCode::CONFLICT);
        assert_eq!(status_of(ShortLinkIssue::Error), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
