//! Serves the Drix DB single-page app embedded in the binary.

use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../studio/dist"]
#[exclude = ".gitkeep"]
#[allow_missing = true]
struct Assets;

const NOT_BUILT: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Drix DB</title>
<style>body{font:15px/1.5 system-ui;background:#0c0d0f;color:#d6d8dc;display:grid;place-items:center;height:100vh;margin:0}
code{background:#1b1d21;padding:2px 6px;border-radius:4px}</style></head>
<body><div><h2>Drix DB is not built yet</h2><p>Run <code>cd studio &amp;&amp; npm install &amp;&amp; npm run build</code>, then rebuild <code>drixd</code>.</p>
<p>The API is available at <code>/v1</code>.</p></div></body></html>"#;

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("v1/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let candidate = if path.is_empty() { "index.html" } else { path };
    if let Some(file) = Assets::get(candidate) {
        let mime = mime_guess::from_path(candidate).first_or_octet_stream();
        let cache = if candidate.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return Response::builder()
            .header(header::CONTENT_TYPE, mime.as_ref())
            .header(header::CACHE_CONTROL, cache)
            .body(Body::from(file.data.into_owned()))
            .unwrap();
    }
    // SPA fallback
    match Assets::get("index.html") {
        Some(index) => Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from(index.data.into_owned()))
            .unwrap(),
        None => Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(NOT_BUILT))
            .unwrap(),
    }
}
