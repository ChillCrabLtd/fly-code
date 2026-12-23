use client::FLYCODE_URL_SCHEME;
use gpui::{AsyncApp, actions};

actions!(
    cli,
    [
        /// Registers the flycode:// URL scheme handler.
        RegisterUrlScheme
    ]
);

pub async fn register_url_scheme(cx: &AsyncApp) -> anyhow::Result<()> {
    cx.update(|cx| cx.register_url_scheme(FLYCODE_URL_SCHEME))
        .await
}
