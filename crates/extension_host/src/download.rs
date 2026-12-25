//! Downloads files from servers that are not trusted to behave.

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use futures::AsyncReadExt as _;
use gpui::{BackgroundExecutor, FutureExt as _};
use http_client::{
    AsyncBody, Host, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, Response,
    StatusCode, Url, http::header,
};
use std::{sync::Arc, time::Duration};

/// How long a server may stay silent.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
/// Servers learn nothing else about the computer or the version of Fly Code.
const USER_AGENT: &str = "FlyCode";

/// A file, or the news that it has not changed.
pub(crate) enum Download {
    NotModified,
    File {
        content: Vec<u8>,
        etag: Option<String>,
    },
}

pub(crate) struct Downloader {
    pub http_client: Arc<dyn HttpClient>,
    pub executor: BackgroundExecutor,
}

/// Fails unless the address is encrypted, or on this computer, where that makes no difference.
pub(crate) fn ensure_safe_address(url: &Url) -> Result<()> {
    let is_safe = match url.scheme() {
        "https" => true,
        "http" => is_this_computer(url),
        _ => false,
    };
    ensure!(is_safe, "The address has to start with https://.");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "The address must not have a user name or a password."
    );
    Ok(())
}

fn is_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(domain)) => domain == "localhost",
        None => false,
    }
}

impl Downloader {
    /// Downloads a file of at most `max_bytes`.
    pub async fn get(&self, url: &Url, max_bytes: u64) -> Result<Vec<u8>> {
        match self.get_if_changed(url, max_bytes, None).await? {
            Download::File { content, .. } => Ok(content),
            Download::NotModified => Err(anyhow!("The server sent an unexpected answer.")),
        }
    }

    /// Downloads a file unless it still has the given `ETag`.
    pub async fn get_if_changed(
        &self,
        url: &Url,
        max_bytes: u64,
        etag: Option<&str>,
    ) -> Result<Download> {
        let mut response = self.send(url, etag).await?;
        let status = response.status();
        if status == StatusCode::NOT_MODIFIED && etag.is_some() {
            return Ok(Download::NotModified);
        }
        match status.as_u16() {
            200 => {}
            404 | 410 => bail!("The server does not have this file ({}).", status.as_u16()),
            500.. => bail!(
                "The server has a problem ({}). Try again later.",
                status.as_u16()
            ),
            _ => bail!("The server refused the download ({}).", status.as_u16()),
        }

        let text_header = |name| {
            let value = response.headers().get(name)?;
            value.to_str().ok().map(str::to_string)
        };
        let etag = text_header(header::ETAG);
        let announced = text_header(header::CONTENT_LENGTH)
            .filter(|_| !response.headers().contains_key(header::CONTENT_ENCODING))
            .and_then(|length| length.parse::<u64>().ok());
        let too_large = || {
            anyhow!(
                "The file is larger than {} MB.",
                max_bytes.div_ceil(1024 * 1024)
            )
        };
        if announced.is_some_and(|announced| announced > max_bytes) {
            return Err(too_large());
        }

        let body = response.body_mut();
        let mut content = Vec::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = body
                .read(&mut buffer)
                .with_timeout(SILENCE_TIMEOUT, &self.executor)
                .await
                .map_err(|_| anyhow!("The server stopped answering."))?
                .context("The connection was lost during the download.")?;
            if read == 0 {
                break;
            }
            content.extend_from_slice(&buffer[..read]);
            if content.len() as u64 > max_bytes {
                return Err(too_large());
            }
        }
        ensure!(
            announced.is_none_or(|announced| announced == content.len() as u64),
            "The download is not complete."
        );
        Ok(Download::File { content, etag })
    }

    /// Follows redirects itself, so that none of them leaves the encrypted connection.
    async fn send(&self, url: &Url, etag: Option<&str>) -> Result<Response<AsyncBody>> {
        ensure_safe_address(url)?;
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let mut request = Request::get(url.as_str())
                .header(header::USER_AGENT, USER_AGENT)
                .follow_redirects(RedirectPolicy::NoFollow);
            if let Some(etag) = etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            let response = self
                .http_client
                .send(request.body(AsyncBody::empty())?)
                .with_timeout(SILENCE_TIMEOUT, &self.executor)
                .await
                .map_err(|_| anyhow!("The server does not answer."))?
                .context("The server cannot be reached. Check your connection.")?;
            if !response.status().is_redirection() || response.status() == StatusCode::NOT_MODIFIED
            {
                return Ok(response);
            }
            let next = response
                .headers()
                .get(header::LOCATION)
                .and_then(|location| url.join(location.to_str().ok()?).ok())
                .context("The server sent an unexpected answer.")?;
            ensure_safe_address(&next)
                .ok()
                .filter(|_| is_this_computer(&url) || !is_this_computer(&next))
                .context("The server points to an address that is not safe.")?;
            url = next;
        }
        bail!("The server redirects too often.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::FakeHttpClient;

    fn url(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn test_only_safe_addresses_are_used() {
        for address in [
            "https://example.com/a.tar.gz",
            "http://127.0.0.1:8000/a.tar.gz",
            "http://[::1]/a.tar.gz",
            "http://localhost/a.tar.gz",
        ] {
            assert!(ensure_safe_address(&url(address)).is_ok(), "{address}");
        }
        for address in [
            "http://example.com/a.tar.gz",
            "http://localhost.example.com/a.tar.gz",
            "http://192.168.0.1/a.tar.gz",
            "file:///a.tar.gz",
            "ftp://example.com/a.tar.gz",
            "https://user:secret@example.com/a.tar.gz",
        ] {
            assert!(ensure_safe_address(&url(address)).is_err(), "{address}");
        }
    }

    #[gpui::test]
    async fn test_get(cx: &mut gpui::TestAppContext) {
        let http_client = FakeHttpClient::create(|request| async move {
            let redirect = |to: &str| Response::builder().status(302).header("Location", to);
            let response = match request.uri().to_string().as_str() {
                "https://example.com/file" => {
                    let is_known = request
                        .headers()
                        .get("If-None-Match")
                        .is_some_and(|etag| etag == "\"1\"");
                    Response::builder()
                        .status(if is_known { 304 } else { 200 })
                        .header("ETag", "\"1\"")
                }
                "https://example.com/moved" => redirect("/file"),
                "https://example.com/http" => redirect("http://example.com/file"),
                "https://example.com/local" => redirect("http://127.0.0.1/file"),
                "https://example.com/loop" => redirect("/loop"),
                "https://example.com/short" => Response::builder()
                    .status(200)
                    .header("Content-Length", "9"),
                "https://example.com/huge" => Response::builder()
                    .status(200)
                    .header("Content-Length", "99999"),
                "https://example.com/broken" => Response::builder().status(503),
                _ => Response::builder().status(404),
            };
            Ok(response.body("content".into())?)
        });
        let downloader = Downloader {
            http_client,
            executor: cx.executor(),
        };
        let get = async |path: &str, max_bytes| {
            downloader
                .get(&url(&format!("https://example.com/{path}")), max_bytes)
                .await
                .map_err(|error| error.to_string())
        };

        assert_eq!(get("file", 7).await.unwrap(), b"content");
        assert_eq!(get("moved", 7).await.unwrap(), b"content");
        for (path, max_bytes, expected) in [
            ("file", 6, "larger than"),
            ("huge", 7, "larger than"),
            ("short", 100, "not complete"),
            ("http", 7, "not safe"),
            ("local", 7, "not safe"),
            ("loop", 7, "too often"),
            ("broken", 7, "(503)"),
            ("missing", 7, "(404)"),
        ] {
            let error = get(path, max_bytes).await.unwrap_err();
            assert!(error.contains(expected), "{path}: {error}");
        }

        let unchanged = downloader
            .get_if_changed(&url("https://example.com/file"), 7, Some("\"1\""))
            .await
            .unwrap();
        assert!(matches!(unchanged, Download::NotModified));
    }

    #[gpui::test]
    async fn test_silent_server(cx: &mut gpui::TestAppContext) {
        let http_client = FakeHttpClient::create(|_| futures::future::pending());
        let downloader = Downloader {
            http_client,
            executor: cx.executor(),
        };
        let download = cx.executor().spawn(async move {
            downloader
                .get(&url("https://example.com/file"), 7)
                .await
                .unwrap_err()
                .to_string()
        });
        cx.executor()
            .advance_clock(SILENCE_TIMEOUT + Duration::from_secs(1));
        assert!(download.await.contains("does not answer"));
    }
}
