//! Port of `app/s/[code]/route.ts`: a root-level short link, `/s/{code}` ->
//! target. Kept for links created before per-user namespacing and for the
//! (privileged) root namespace; namespaced links live one segment deeper
//! ([`crate::routes::s_code_name`]). On a dedicated shortener host, proxy.ts
//! rewrites the bare path to this route.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use axum::routing::get;

use crate::error::AppResult;
use crate::http::cookies::parse_cookies_next;
use crate::shortlinks::{is_a_click, redirect_short_link};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/s/{code}", get(resolve))
}

async fn resolve(
    State(state): State<AppState>,
    Path(code): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> AppResult<Response> {
    let jar = parse_cookies_next(&headers);
    let click = is_a_click(&method, &headers);
    Ok(redirect_short_link(&state.db, &state.config, &code, click, |name| jar.get(name).cloned()).await?)
}
