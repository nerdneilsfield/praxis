//! Embedded single-binary static asset serving (`web/dist/`).

use axum::{
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
};
use flate2::{Compression, write::GzEncoder};
use rust_embed::Embed;
use std::{
    collections::HashMap,
    io::Write,
    path::Path,
    sync::{LazyLock, Mutex},
};

const GZIP_MIN_BYTES: usize = 512;

static GZIP_CACHE: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Embed)]
#[folder = "../../web/dist"]
struct WebAssets;

pub fn has_embedded_ui() -> bool {
    WebAssets::get("index.html").is_some()
}

pub async fn static_handler(uri: Uri, headers: HeaderMap) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path.starts_with("api/") || raw_path == "ws" {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    if !raw_path.is_empty() {
        if let Some(file) = WebAssets::get(raw_path) {
            return asset_response(raw_path, file.data.into_owned(), &headers);
        }
        // Requests for missing hashed assets or explicit static file extensions should 404 rather than return index.html.
        if is_static_asset_path(raw_path) {
            return (StatusCode::NOT_FOUND, "asset not found").into_response();
        }
    }

    if let Some(index) = WebAssets::get("index.html") {
        return asset_response("index.html", index.data.into_owned(), &headers);
    }

    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html(
            "<!doctype html><meta charset=utf-8><title>Praxis Web</title>\
            <body style='font-family:system-ui,sans-serif;max-width:560px;margin:64px auto;padding:0 20px;line-height:1.6'>\
            <h1>Praxis Web UI is not embedded yet</h1>\
            <p>Build the frontend assets first, then rebuild <code>praxis</code>:</p>\
            <pre>cd web &amp;&amp; bun install &amp;&amp; bun run build\ncd .. &amp;&amp; cargo build</pre>\
            <p>Or start the Vite dev server with <code>cd web &amp;&amp; bun run dev</code> while running \
            <code>praxis web --dev-origin http://localhost:5173</code>.</p></body>",
        ),
    )
        .into_response()
}

fn asset_response(path: &str, data: Vec<u8>, headers: &HeaderMap) -> Response {
    let content_type = if Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html"))
    {
        HeaderValue::from_static("text/html; charset=utf-8")
    } else {
        let mime = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        HeaderValue::from_str(&mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
    };
    let cache = if path.starts_with("assets/") {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-cache")
    };

    let compressible = is_compressible_path(path);
    let (body, is_gzip) = if compressible
        && data.len() >= GZIP_MIN_BYTES
        && accepts_gzip(headers)
        && let Some(compressed) = cached_gzip(path, &data)
    {
        (compressed, true)
    } else {
        (data, false)
    };

    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        body,
    )
        .into_response();

    if compressible {
        resp.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if is_gzip {
        resp.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    resp
}

fn is_static_asset_path(raw_path: &str) -> bool {
    if raw_path.starts_with("assets/") {
        return true;
    }
    let Some(ext) = Path::new(raw_path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "css"
            | "map"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "ico"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
            | "json"
            | "webmanifest"
            | "txt"
            | "xml"
            | "wasm"
    )
}

fn is_compressible_path(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "html"
            | "js"
            | "mjs"
            | "css"
            | "svg"
            | "json"
            | "webmanifest"
            | "txt"
            | "xml"
            | "map"
            | "wasm"
    )
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|item| {
            let mut parts = item.split(';');
            let Some(enc) = parts.next().map(str::trim) else {
                return false;
            };
            if !enc.eq_ignore_ascii_case("gzip") {
                return false;
            }
            for param in parts {
                if let Some((k, v)) = param.trim().split_once('=')
                    && k.trim().eq_ignore_ascii_case("q")
                    && let Ok(q) = v.trim().parse::<f32>()
                {
                    return q > 0.0;
                }
            }
            true
        })
}

fn compress_gzip(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}

fn cached_gzip(path: &str, data: &[u8]) -> Option<Vec<u8>> {
    // A running debug gateway reads a new index after each Vite build.
    if cfg!(debug_assertions) && !path.starts_with("assets/") {
        return compress_gzip(data);
    }
    if let Some(cached) = GZIP_CACHE.lock().unwrap().get(path).cloned() {
        return Some(cached);
    }
    let compressed = compress_gzip(data)?;
    let mut cache = GZIP_CACHE.lock().unwrap();
    let entry = cache.entry(path.to_owned()).or_insert(compressed);
    Some(entry.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use flate2::read::GzDecoder;
    use std::io::Read;

    #[test]
    fn compress_gzip_round_trips() {
        let payload = b"console.log('hello praxis');".repeat(64);
        let compressed = compress_gzip(&payload).expect("gzip compression succeeds");
        assert!(compressed.len() < payload.len());
        let mut decoder = GzDecoder::new(compressed.as_slice());
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn static_handler_returns_404_for_missing_static_assets() {
        for path in [
            "/favicon.ico",
            "/apple-touch-icon.png",
            "/assets/missing-1234.js",
            "/missing.webmanifest",
            "/robots.txt",
        ] {
            let resp = static_handler(path.parse().unwrap(), HeaderMap::new()).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for {path}"
            );
        }
    }

    #[tokio::test]
    async fn asset_response_applies_gzip_and_vary_headers() {
        let payload = vec![b'a'; 1024];
        let mut gzip_headers = HeaderMap::new();
        gzip_headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip"),
        );

        let gz_resp = asset_response("assets/unit-test-gzip.js", payload.clone(), &gzip_headers);
        assert_eq!(gz_resp.status(), StatusCode::OK);
        assert_eq!(
            gz_resp.headers().get(header::CONTENT_ENCODING).unwrap(),
            "gzip"
        );
        assert_eq!(
            gz_resp.headers().get(header::VARY).unwrap(),
            "Accept-Encoding"
        );
        let gz_bytes = to_bytes(gz_resp.into_body(), usize::MAX).await.unwrap();
        let mut decoder = GzDecoder::new(gz_bytes.as_ref());
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload);

        // Uncompressed response for a compressible path still carries Vary: Accept-Encoding.
        let plain_resp = asset_response(
            "assets/unit-test-gzip.js",
            payload.clone(),
            &HeaderMap::new(),
        );
        assert!(plain_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            plain_resp.headers().get(header::VARY).unwrap(),
            "Accept-Encoding"
        );

        // Payloads below 512 bytes are not gzip-compressed.
        let small_resp =
            asset_response("assets/unit-test-small.js", vec![b'a'; 128], &gzip_headers);
        assert!(small_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            small_resp.headers().get(header::VARY).unwrap(),
            "Accept-Encoding"
        );

        // Already-compressed binary formats (e.g. woff2) are not gzip-compressed.
        let font_resp = asset_response("assets/unit-test-font.woff2", payload, &gzip_headers);
        assert!(font_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(font_resp.headers().get(header::VARY).is_none());
    }

    #[tokio::test]
    async fn static_handler_gzips_embedded_index_when_present() {
        if !has_embedded_ui() {
            return;
        }
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        let resp = static_handler("/".parse().unwrap(), headers).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::VARY).unwrap(), "Accept-Encoding");
        assert_eq!(
            resp.headers().get(header::CONTENT_ENCODING).unwrap(),
            "gzip"
        );
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let mut decoder = GzDecoder::new(body.as_ref());
        let mut html = String::new();
        decoder.read_to_string(&mut html).unwrap();
        assert!(html.contains("Praxis"));
    }
}
