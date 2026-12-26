//! Embedded SPA assets and the Content Security Policy derived from them.

use axum::Json;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rust_embed::Embed;
use sha2::{Digest, Sha256};

#[derive(Embed)]
#[folder = "web/.output/public"]
#[allow_missing = true]
pub struct WebAssets;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";
const NO_STORE: &str = "no-store";

/// Builds the CSP header, allowing each inline script of `index.html` by hash.
#[must_use]
pub fn compute_csp_header() -> String {
    let hashes = WebAssets::get("index.html")
        .map(|file| inline_script_hashes(&String::from_utf8_lossy(&file.data)))
        .unwrap_or_default();
    csp_from_hashes(&hashes)
}

fn csp_from_hashes(hashes: &[String]) -> String {
    let mut script_src = String::from("'self'");
    for hash in hashes {
        script_src.push_str(" 'sha256-");
        script_src.push_str(hash);
        script_src.push('\'');
    }
    format!(
        "default-src 'self'; script-src {script_src}; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; \
         base-uri 'self'; frame-ancestors 'none'; form-action 'self'"
    )
}

fn inline_script_hashes(html: &str) -> Vec<String> {
    // Browsers normalize newlines before hashing.
    let html = html.replace("\r\n", "\n").replace('\r', "\n");
    // ASCII lowercasing keeps byte offsets identical.
    let lower = html.to_ascii_lowercase();
    let mut hashes = Vec::new();
    let mut position = 0;

    while let Some(offset) = lower[position..].find('<') {
        let start = position + offset;
        if lower[start..].starts_with("<!--") {
            match lower[start + 4..].find("-->") {
                Some(end) => position = start + 4 + end + 3,
                None => break,
            }
            continue;
        }
        if !is_tag(&lower[start..], "<script") {
            position = start + 1;
            continue;
        }
        let Some((content_start, has_src)) = scan_tag(&lower, start + "<script".len()) else {
            break;
        };
        let Some(content_end) = find_script_end(&lower, content_start) else {
            break;
        };
        let content = &html[content_start..content_end];
        if !has_src && !content.is_empty() {
            hashes.push(STANDARD.encode(Sha256::digest(content.as_bytes())));
        }
        position = content_end + "</script".len();
    }
    hashes
}

fn is_tag(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .and_then(|rest| rest.bytes().next())
        .is_some_and(|byte| byte.is_ascii_whitespace() || byte == b'>' || byte == b'/')
}

fn find_script_end(lower: &str, from: usize) -> Option<usize> {
    lower[from..]
        .match_indices("</script")
        .map(|(offset, _)| from + offset)
        .find(|&index| is_tag(&lower[index..], "</script"))
}

/// Scans attributes; returns the offset after `>` and whether a `src` attribute exists.
fn scan_tag(lower: &str, mut index: usize) -> Option<(usize, bool)> {
    let bytes = lower.as_bytes();
    let mut has_src = false;
    loop {
        while bytes
            .get(index)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            index += 1;
        }
        if *bytes.get(index)? == b'>' {
            return Some((index + 1, has_src));
        }
        let name_start = index;
        index += 1;
        while bytes
            .get(index)
            .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/'))
        {
            index += 1;
        }
        has_src |= lower.get(name_start..index) == Some("src");
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if bytes.get(index) != Some(&b'=') {
            continue;
        }
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        match *bytes.get(index)? {
            quote @ (b'"' | b'\'') => {
                index += 1;
                while *bytes.get(index)? != quote {
                    index += 1;
                }
                index += 1;
            }
            _ => {
                while bytes
                    .get(index)
                    .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                {
                    index += 1;
                }
            }
        }
    }
}

fn is_reserved(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    matches!(
        first,
        "api" | "auth" | "events" | "metrics" | "healthz" | "readyz"
    )
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, NO_STORE)],
        Json(serde_json::json!({ "error": "not_found", "message": "resource not found" })),
    )
        .into_response()
}

fn serve(path: &str) -> Option<Response> {
    let file = WebAssets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("_nuxt/") && path != "_nuxt/builds/latest.json" {
        IMMUTABLE
    } else {
        NO_CACHE
    };
    let mut response = Response::new(Body::from(file.data.into_owned()));
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(mime.as_ref()) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    Some(response)
}

/// Serves an embedded asset, falling back to `index.html` for SPA routes.
pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if is_reserved(path) || path.split('/').any(|segment| segment.starts_with('.')) {
        return not_found();
    }
    if !path.is_empty() {
        if let Some(response) = serve(path) {
            return response;
        }
        let looks_like_file = path.starts_with("_nuxt/")
            || (!path.starts_with("pr/") && mime_guess::from_path(path).first().is_some());
        if looks_like_file {
            return not_found();
        }
    }
    serve("index.html").unwrap_or_else(not_found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_only_inline_scripts() {
        let html = "<!-- <script>no()</script> --><SCRIPT data-src=\"a>b\">x()</SCRIPT>\
                    <script src=/a.js></script><script\n src = 'b.js'></script>";
        let expected = STANDARD.encode(Sha256::digest(b"x()"));
        assert_eq!(inline_script_hashes(html), vec![expected]);
    }
}
