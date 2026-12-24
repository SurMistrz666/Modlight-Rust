//! Not upstream (SKELETON.md 9.68): the panel on the home screen of a phone, or in a window of
//! its own on a computer, and what other apps share with it.
//!
//! `GET /manifest.webmanifest` is what a browser reads before it offers that. The panel and the
//! sign-in pages name it ([`HEAD`]); a visitor of a file has nothing to install. Its
//! `share_target` puts Modlight among the apps a phone can share with (Android; no browser on an
//! iPhone knows it).
//!
//! What is shared is posted to [`SHARE`], but does not come here: the panel's own worker
//! (`public/share-target.js`) keeps it in the browser, and the panel shows it and sends it like
//! any other files, with their progress, their folder and the question about duplicates. The
//! request arrives only when there is no worker yet, because the app was never opened after it
//! was installed. The panel then says so, and the next one is taken.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::json;

use crate::state::AppState;

/// Where a phone posts what is shared with the panel, the whole scope of its worker.
pub const SHARE: &str = "/dashboard/share";

/// The tag of the pages that can be installed. The session goes along: the words are in the
/// language of the panel.
pub const HEAD: &str = r#"<link rel="manifest" href="/manifest.webmanifest" crossorigin="use-credentials"/>"#;

/// The panel's background in the dark (Graphite), until the page has said its own.
const DARK: &str = "#0a0a0a";

pub fn routes() -> Router<AppState> {
    Router::new().route("/manifest.webmanifest", get(manifest))
}

/// Beside the uploads, whose early answers are read on after (`http::linger`): a browser that is
/// still sending a film does not look for one.
pub fn share_routes() -> Router<AppState> {
    Router::new().route(SHARE, post(not_taken))
}

async fn manifest(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let locale = crate::i18n::request::request_locale(&headers);
    let name = &state.config.app_name;
    let icon = |src: &str, sizes: &str, purpose: &str| json!({ "src": src, "sizes": sizes, "type": "image/png", "purpose": purpose });
    let way = |key: &str, url: &str| json!({ "name": state.messages.t(locale, "nav", key, &[]), "url": url });
    let body = json!({
        "id": "/dashboard",
        "name": name,
        "short_name": name,
        "lang": locale.as_str(),
        "start_url": "/dashboard",
        "scope": "/",
        "display": "standalone",
        "background_color": DARK,
        "theme_color": DARK,
        "icons": [
            icon("/icon-192.png", "192x192", "any"),
            icon("/icon-512.png", "512x512", "any"),
            icon("/icon-maskable.png", "512x512", "maskable"),
        ],
        "shortcuts": [
            way("upload", "/dashboard/upload"),
            way("newPaste", "/dashboard/paste"),
            way("shortLinks", "/dashboard/links"),
        ],
        "share_target": {
            "action": SHARE,
            "method": "POST",
            "enctype": "multipart/form-data",
            "params": {
                "title": "title",
                "text": "text",
                "url": "url",
                "files": [{ "name": "files", "accept": ["*/*"] }],
            },
        },
    });
    let mut res = body.to_string().into_response();
    let set = [
        (header::CONTENT_TYPE, "application/manifest+json; charset=utf-8"),
        (header::CACHE_CONTROL, "private, no-cache"),
        (header::VARY, "Cookie, Accept-Language"),
    ];
    for (name, value) in set {
        res.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    res
}

async fn not_taken() -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, "/dashboard#share-again")]).into_response()
}
