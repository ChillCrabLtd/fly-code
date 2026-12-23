//! The HTTP client of the app, the proxy settings and the facts about the operating system.

pub mod os;

use http_client::{HttpClient, read_proxy_from_env};
use serde::Deserialize;
use settings::{RegisterSetting, Settings};
use std::sync::Arc;
use url::Url;

pub use rpc::*;

#[derive(Deserialize, Default, RegisterSetting)]
pub struct ProxySettings {
    pub proxy: Option<String>,
}

impl ProxySettings {
    pub fn proxy_url(&self) -> Option<Url> {
        self.proxy
            .as_deref()
            .map(str::trim)
            .filter(|input| !input.is_empty())
            .and_then(|input| {
                input
                    .parse::<Url>()
                    .inspect_err(|e| log::error!("Error parsing proxy settings: {}", e))
                    .ok()
            })
            .or_else(read_proxy_from_env)
    }
}

impl Settings for ProxySettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self {
            proxy: content
                .proxy
                .as_deref()
                .map(str::trim)
                .filter(|proxy| !proxy.is_empty())
                .map(ToOwned::to_owned),
        }
    }
}

pub struct Client {
    http: Arc<dyn HttpClient>,
}

impl Client {
    pub fn new(http: Arc<dyn HttpClient>) -> Arc<Self> {
        Arc::new(Self { http })
    }

    pub fn http_client(&self) -> Arc<dyn HttpClient> {
        self.http.clone()
    }
}

/// The id of a project in the messages between this app and a remote server.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub struct ProjectId(pub u64);

impl ProjectId {
    pub fn to_proto(self) -> u64 {
        self.0
    }
}

/// The scheme of the URLs that this app opens itself.
pub const FLYCODE_URL_SCHEME: &str = "flycode";

/// Whether the app opens the URL itself instead of passing it to the browser.
pub fn is_app_url(url: &str) -> bool {
    url.strip_prefix(FLYCODE_URL_SCHEME)
        .is_some_and(|rest| rest.starts_with("://"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::SettingsContent;

    #[test]
    fn test_proxy_settings_trims_and_ignores_empty_proxy() {
        let mut content = SettingsContent::default();
        content.proxy = Some("   ".to_owned());
        assert_eq!(ProxySettings::from_settings(&content).proxy, None);

        content.proxy = Some("http://127.0.0.1:10809".to_owned());
        assert_eq!(
            ProxySettings::from_settings(&content).proxy.as_deref(),
            Some("http://127.0.0.1:10809")
        );
    }
}
