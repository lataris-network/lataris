//! Serving a built single-page web app (the explorer's and the web wallet's) with the security
//! headers both use.

use std::path::{Component, Path, PathBuf};

use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// The content type of a file name.
pub fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// Windows device names, which name a device in any directory and with any extension
/// (`NUL.txt`, `con`).
const DEVICE_NAMES: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "CLOCK$",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// Whether `seg`, one segment of a request's path, may name a file under the web root on every
/// system: a single plain name, not hidden, without a drive or stream separator (`:`), either
/// path separator, a NUL, a trailing dot or space (which Windows drops), or a Windows device
/// name.
pub fn safe_segment(seg: &str) -> bool {
    if seg.is_empty()
        || seg.starts_with('.')
        || seg.ends_with(['.', ' '])
        || seg.contains(['/', '\\', ':', '\0'])
    {
        return false;
    }
    let mut parts = Path::new(seg).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return false;
    }
    let stem = seg
        .split('.')
        .next()
        .unwrap_or(seg)
        .trim_end_matches(' ')
        .to_uppercase();
    !DEVICE_NAMES.contains(&stem.as_str())
}

/// `path` if it exists and, with every link resolved, lies under the web root `dir`.
async fn inside(dir: &Path, path: &Path) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(dir).await.ok()?;
    let real = tokio::fs::canonicalize(path).await.ok()?;
    (real.starts_with(&root) && real != root).then_some(real)
}

/// A file of the app, or `index.html` for client-side routes (paths without an extension).
/// Every segment must pass [`safe_segment`], and the file found, links resolved, must lie under
/// `dir`.
pub async fn serve(dir: &Path, uri: &Uri) -> Response {
    let rel = uri.path().trim_start_matches('/');
    let mut path = dir.to_path_buf();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        if !safe_segment(seg) {
            return not_found();
        }
        path.push(seg);
    }
    let last = rel.rsplit('/').next().unwrap_or("");
    let (path, name, immutable) = if last.contains('.') {
        (path, last, rel.starts_with("assets/"))
    } else {
        (dir.join("index.html"), "index.html", false)
    };
    let Some(real) = inside(dir, &path).await else {
        return not_found();
    };
    match tokio::fs::read(&real).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type(name)),
                (
                    header::CACHE_CONTROL,
                    if immutable {
                        "public, max-age=31536000, immutable"
                    } else {
                        "no-cache"
                    },
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

/// The Content-Security-Policy of the web apps: only their own scripts, styles and API, never
/// framed.
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
     connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; \
     frame-ancestors 'none'";

/// Add the security headers every response of a web app carries.
#[allow(clippy::unused_async)] // `axum::middleware::map_response` takes an async function
pub async fn security_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    r
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    /// A segment that Windows would read as a drive, a stream, a device or another path is
    /// refused, on every system.
    #[test]
    fn only_plain_names_are_path_segments() {
        for bad in [
            "D:",
            "C:secret",
            "a:b",
            "file.txt:stream",
            "a\\b",
            "..",
            ".",
            ".env",
            "",
            "CON",
            "con",
            "nul.txt",
            "Com1.js",
            "LPT9",
            "com\u{b9}",
            "AUX.tar.gz",
            "prn ",
            "x.",
            "x ",
            "a\0b",
            "CONIN$",
            "conout$.log",
        ] {
            assert!(!safe_segment(bad), "{bad:?}");
        }
        for good in [
            "index.html",
            "assets",
            "main-4f2a.js",
            "console.js",
            "com10.js",
            "lpt.css",
            "auxiliary.svg",
            "nullable.json",
        ] {
            assert!(safe_segment(good), "{good:?}");
        }
    }

    #[tokio::test]
    async fn only_files_under_the_web_root_are_served() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "<html>").unwrap();
        std::fs::write(root.join("assets/app.js"), "app").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let get = |path: &str| {
            let uri: Uri = path.parse().unwrap();
            let root = root.clone();
            async move { serve(&root, &uri).await }
        };
        let r = get("/assets/app.js").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(get("/a/route").await.status(), StatusCode::OK, "index.html");
        for bad in [
            "/../secret.txt",
            "/assets/../../secret.txt",
            "/D:/secret.txt",
            "/assets/CON.js",
            "/.hidden",
        ] {
            assert_eq!(get(bad).await.status(), StatusCode::NOT_FOUND, "{bad}");
        }
        // A link inside the root to a file outside it is not followed.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("assets/leak.txt"))
                .unwrap();
            assert_eq!(
                get("/assets/leak.txt").await.status(),
                StatusCode::NOT_FOUND
            );
        }
    }

    /// Other sites may neither embed the app's responses nor keep a handle on its window.
    #[tokio::test]
    async fn responses_carry_the_cross_origin_policies() {
        let r = security_headers(StatusCode::OK.into_response()).await;
        let h = r.headers();
        assert_eq!(h["cross-origin-resource-policy"], "same-origin");
        assert_eq!(h["cross-origin-opener-policy"], "same-origin");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
    }
}
