use super::WebViewOptions;
use gpui::{App, NativeView, Window};

/// GPUI can only show native views on macOS so far.
pub(crate) struct WebView {
    native_view: NativeView,
}

impl WebView {
    pub(crate) fn new(
        _options: WebViewOptions,
        _window: &mut Window,
        _cx: &mut App,
    ) -> anyhow::Result<Self> {
        anyhow::bail!("Extension panels are only available on macOS")
    }

    pub(crate) fn native_view(&self) -> &NativeView {
        &self.native_view
    }

    pub(crate) fn evaluate(&self, _script: &str) {}

    pub(crate) fn load(&self) {}
}
