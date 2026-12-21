//! Embedded single-binary static asset serving (`web/dist/`).

use axum::{
    http::{HeaderValue, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "web/dist"]
struct WebAssets;

pub fn has_embedded_ui() -> bool {
    WebAssets::get("index.html").is_some()
}

pub async fn static_handler(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path.starts_with("api/") || raw_path == "ws" {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    if !raw_path.is_empty() {
        if let Some(file) = WebAssets::get(raw_path) {
            return asset_response(raw_path, file.data.into_owned());
        }
        // Requests for missing hashed assets / explicit file extensions should 404 rather than return index.html.
        if raw_path.starts_with("assets/") {
            return (StatusCode::NOT_FOUND, "asset not found").into_response();
        }
    }

    if let Some(index) = WebAssets::get("index.html") {
        return (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            index.data.into_owned(),
        )
            .into_response();
    }

    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html(
            "<!doctype html><meta charset=utf-8><title>Praxis Web</title>\
            <body style='font-family:system-ui,sans-serif;max-width:560px;margin:64px auto;padding:0 20px;line-height:1.6'>\
            <h1>Praxis Web UI is not embedded yet</h1>\
            <p>Build the frontend assets first, then rebuild <code>praxis</code>:</p>\
            <pre>bun --cwd web install &amp;&amp; bun --cwd web run build\ncargo build</pre>\
            <p>Or start the Vite dev server with <code>bun --cwd web run dev</code> while running \
            <code>praxis web --dev-origin http://localhost:5173</code>.</p></body>",
        ),
    )
        .into_response()
}

fn asset_response(path: &str, data: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();
    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let cache = if path.starts_with("assets/") {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-cache")
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        data,
    )
        .into_response()
}
