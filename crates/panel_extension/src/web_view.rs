//! The platform's web view, limited to showing one directory of an extension.

use futures::channel::mpsc;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::WebView;

#[cfg(not(target_os = "macos"))]
mod unsupported;
#[cfg(not(target_os = "macos"))]
pub(crate) use unsupported::WebView;

/// The scheme that panel pages are loaded from.
const SCHEME: &str = "flycode-panel";

/// Keeps pages to their own files, so that what an agent or the project shows them can neither
/// load code from elsewhere nor be sent anywhere.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; \
    script-src flycode-panel:; \
    style-src flycode-panel: 'unsafe-inline'; \
    img-src flycode-panel: data: blob:; \
    font-src flycode-panel: data:; \
    connect-src flycode-panel:; \
    base-uri 'none'; \
    form-action 'none'";

pub(crate) enum WebViewEvent {
    /// The page posted this to the host.
    Message(String),
    /// The user followed a link that leads out of the panel.
    OpenUrl(String),
    /// The process that shows the page has crashed.
    Crashed,
}

/// What a web view shows, and whom it reports to.
pub(crate) struct WebViewOptions {
    /// The ID of the extension, which gives the page an origin of its own.
    pub extension_id: String,
    /// The directory that the page can load files from.
    pub root: PathBuf,
    /// The page, relative to `root`.
    pub entry: String,
    /// Runs before the scripts of the page.
    pub init_script: String,
    pub events: mpsc::UnboundedSender<WebViewEvent>,
}

/// Finds the file for the path of a URL, unless it is outside of `root`.
fn resolve_file(root: &Path, url_path: &str) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let path = root
        .join(url_path.trim_start_matches('/'))
        .canonicalize()
        .ok()?;
    (path.starts_with(&root) && path.is_file()).then_some(path)
}

fn mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_outside_of_the_panel_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("panel");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "").unwrap();
        std::fs::write(root.join("assets/main.js"), "").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "").unwrap();

        let canonical_root = root.canonicalize().unwrap();
        assert_eq!(
            resolve_file(&root, "/index.html"),
            Some(canonical_root.join("index.html"))
        );
        assert_eq!(
            resolve_file(&root, "/assets/main.js"),
            Some(canonical_root.join("assets/main.js"))
        );
        assert_eq!(resolve_file(&root, "/missing.js"), None);
        assert_eq!(resolve_file(&root, "/assets"), None);
        assert_eq!(resolve_file(&root, "/../secret.txt"), None);
        assert_eq!(resolve_file(&root, "//etc/passwd"), None);
        assert_eq!(
            resolve_file(
                &root,
                &format!("//{}", dir.path().join("secret.txt").display())
            ),
            None
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("link.txt"))
                .unwrap();
            assert_eq!(resolve_file(&root, "/link.txt"), None);
        }
    }
}
