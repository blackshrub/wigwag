//! The dashboard, served from the program itself.

use std::sync::LazyLock;

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use base64::Engine as _;
use sha2::{Digest, Sha256};

struct File {
    name: &'static str,
    plain: &'static [u8],
    br: Option<&'static [u8]>,
    gzip: Option<&'static [u8]>,
}

static FILES: &[File] = include!(concat!(env!("OUT_DIR"), "/web.rs"));

const MISSING: &str = "<!doctype html><meta charset=utf-8><title>Wigwag</title><body style='font:1rem/1.6 sans-serif;margin:3rem auto;max-width:34rem;padding:0 1rem'>
<h1>The dashboard is not in this build</h1><p>The API works. To add the dashboard, run this in the folder of the source and build again:</p><pre>cd web && pnpm install && pnpm build</pre>";

fn named(name: &str) -> Option<&'static File> {
    FILES.iter().find(|f| f.name == name)
}

/// The page may run its own files and the one script written into it, and nothing a message brings along.
static POLICY: LazyLock<String> = LazyLock::new(|| {
    let page = named("index.html").map(|f| String::from_utf8_lossy(f.plain)).unwrap_or_default();
    let inside = page.split_once("<script>").and_then(|(_, rest)| rest.split_once("</script>"));
    let sum = inside.map(|(script, _)| base64::prelude::BASE64_STANDARD.encode(Sha256::digest(script)));
    let script = sum.map(|s| format!(" 'sha256-{s}'")).unwrap_or_default();
    format!(
        "default-src 'none'; script-src 'self'{script}; style-src 'self'; font-src 'self'; img-src 'self' data: blob:; \
         media-src 'self' blob:; connect-src 'self'; manifest-src 'self'; form-action 'self'; base-uri 'self'; frame-ancestors 'none'"
    )
});

fn kind(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, end)| end) {
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        Some("png") => "image/png",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

fn page(base: &str, name: &str) -> Response {
    let Some(index) = named(name) else {
        return (StatusCode::NOT_FOUND, Html(MISSING)).into_response();
    };
    let text = String::from_utf8_lossy(index.plain);
    let text = text.replacen("<base href=\"/dashboard/\"", &format!("<base href=\"{base}/dashboard/\""), 1);
    let headers = [
        (header::CONTENT_SECURITY_POLICY, POLICY.as_str()),
        (header::CACHE_CONTROL, "no-cache"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    (headers, Html(text)).into_response()
}

/// Whether the browser can unpack this.
pub fn takes(asked: &HeaderMap, name: &str) -> bool {
    let all = asked.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).unwrap_or_default();
    all.split(',').any(|t| t.split(';').next().is_some_and(|t| t.trim() == name))
}

fn file(file: &File, asked: &HeaderMap) -> Response {
    let (bytes, packed) = match (file.br, file.gzip) {
        (Some(br), _) if takes(asked, "br") => (br, Some("br")),
        (_, Some(gzip)) if takes(asked, "gzip") => (gzip, Some("gzip")),
        _ => (file.plain, None),
    };
    // The names of these files change with their content.
    let keep = if file.name.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    let headers = [
        (header::CONTENT_TYPE, kind(file.name)),
        (header::CACHE_CONTROL, keep),
        (header::VARY, "accept-encoding"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    let mut answer = (headers, bytes).into_response();
    if let Some(packed) = packed {
        answer.headers_mut().insert(header::CONTENT_ENCODING, header::HeaderValue::from_static(packed));
    }
    answer
}

/// Every address below `/dashboard/` that is no file is a screen, and the page finds out which.
pub fn router(base: &str) -> Router {
    let (here, there, first, bare) = (base.to_owned(), base.to_owned(), base.to_owned(), base.to_owned());
    let guest = base.to_owned();
    Router::new()
        .route("/link", get(async move || page(&guest, "link.html")))
        .route("/", get(async move || Redirect::temporary(&format!("{first}/dashboard/"))))
        .route("/dashboard", get(async move || Redirect::permanent(&format!("{bare}/dashboard/"))))
        .route("/dashboard/", get(async move || page(&here, "index.html")))
        .route(
            "/dashboard/{*rest}",
            get(async move |Path(rest): Path<String>, headers: HeaderMap| match named(&rest) {
                Some(found) if !found.name.ends_with(".html") => file(found, &headers),
                None if rest.starts_with("assets/") => StatusCode::NOT_FOUND.into_response(),
                _ => page(&there, "index.html"),
            }),
        )
}
