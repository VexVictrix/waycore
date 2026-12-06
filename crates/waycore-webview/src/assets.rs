//! Serve a project's built frontend under a dedicated local origin.
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use percent_encoding::percent_decode_str;
use url::Url;
use wry::http::{Request, Response, StatusCode};

const CSP: &str = "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'self'; form-action 'none'";

#[derive(Clone)]
pub(crate) struct Assets {
    root: PathBuf,
    entry: PathBuf,
}

impl Assets {
    pub fn new(entry: &Path) -> Result<Self> {
        let entry = entry
            .canonicalize()
            .with_context(|| format!("cannot open {}", entry.display()))?;
        if !entry.is_file() {
            bail!("{} must be an HTML file", entry.display());
        }
        Ok(Self {
            root: entry
                .parent()
                .context("entry has no parent directory")?
                .to_path_buf(),
            entry,
        })
    }

    fn resolve(&self, uri: &str) -> Result<PathBuf> {
        let url = Url::parse(uri)?;
        if !local_origin(&url) {
            bail!("not a shell asset URL");
        }
        let decoded = percent_decode_str(url.path()).decode_utf8()?;
        if decoded.contains('\0') || decoded.contains('\\') {
            bail!("invalid asset path");
        }
        let path = if decoded == "/" {
            self.entry.clone()
        } else {
            self.root.join(decoded.trim_start_matches('/'))
        };
        let path = path.canonicalize()?;
        if !path.starts_with(&self.root) || !path.is_file() {
            bail!("asset outside frontend directory");
        }
        Ok(path)
    }

    pub fn response(&self, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let result = (|| -> Result<_> {
            if request.method() != "GET" {
                bail!("unsupported method");
            }
            let path = self.resolve(&request.uri().to_string())?;
            let body = std::fs::read(&path)?;
            Ok((mime(&path), body))
        })();
        let (status, content_type, body) = match result {
            Ok((mime, body)) => (StatusCode::OK, mime, body),
            Err(_) => (StatusCode::NOT_FOUND, "text/plain", b"Asset not found".to_vec()),
        };
        Response::builder()
            .status(status)
            .header("Content-Type", content_type)
            .header("Content-Security-Policy", CSP)
            .header("X-Content-Type-Options", "nosniff")
            .body(Cow::Owned(body))
            .expect("static response headers are valid")
    }
}

fn local_origin(url: &Url) -> bool {
    url.scheme() == "waycore"
        && url.host_str() == Some("shell")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn allowed_navigation(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| local_origin(&url))
}

fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asset_origin_and_directory_are_confined() {
        let root = std::env::temp_dir().join(format!("waycore-web-assets-{}", std::process::id()));
        std::fs::create_dir_all(root.join("site")).unwrap();
        std::fs::write(root.join("site/index.html"), "<h1>shell</h1>").unwrap();
        std::fs::write(root.join("secret"), "private").unwrap();
        std::os::unix::fs::symlink(root.join("secret"), root.join("site/escape")).unwrap();
        let assets = Assets::new(&root.join("site/index.html")).unwrap();
        assert!(assets.resolve("waycore://shell/").is_ok());
        for uri in [
            "https://shell/",
            "waycore://other/",
            "waycore://shell/%2e%2e%2fsecret",
            "waycore://shell/escape",
        ] {
            assert!(assets.resolve(uri).is_err(), "{uri}");
        }
        assert!(!allowed_navigation("https://example.com"));
        assert!(!allowed_navigation("file:///etc/passwd"));
        assert!(allowed_navigation("waycore://shell/#tasks"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
