use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use extension::{ExtensionHostProxy, ExtensionLanguageIcon, ExtensionThemeProxy};
use fs::Fs;
use gpui::{App, BackgroundExecutor, SharedString, Task};
use theme::{IconColorContent, IconDefinition, ThemeRegistry};

pub fn init(
    extension_host_proxy: Arc<ExtensionHostProxy>,
    theme_registry: Arc<ThemeRegistry>,
    executor: BackgroundExecutor,
) {
    extension_host_proxy.register_theme_proxy(ThemeRegistryProxy {
        theme_registry,
        executor,
    });
}

struct ThemeRegistryProxy {
    theme_registry: Arc<ThemeRegistry>,
    executor: BackgroundExecutor,
}

impl ExtensionThemeProxy for ThemeRegistryProxy {
    fn set_extensions_loaded(&self) {
        self.theme_registry.set_extensions_loaded();
    }

    fn list_theme_names(
        &self,
        _theme_path: PathBuf,
        _fs: Arc<dyn Fs>,
    ) -> Task<Result<Vec<String>>> {
        Task::ready(Ok(Vec::new()))
    }

    fn remove_user_themes(&self, _themes: Vec<SharedString>) {}

    fn load_user_theme(&self, _theme_path: PathBuf, _fs: Arc<dyn Fs>) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn reload_current_theme(&self, cx: &mut App) {
        theme_settings::reload_theme(cx)
    }

    fn list_icon_theme_names(
        &self,
        icon_theme_path: PathBuf,
        fs: Arc<dyn Fs>,
    ) -> Task<Result<Vec<String>>> {
        self.executor.spawn(async move {
            let contents = fs
                .load_bytes(&icon_theme_path)
                .await
                .with_context(|| format!("loading icon bytes from {icon_theme_path:?}"))?;
            let icon_theme_family = theme::deserialize_icon_theme(&contents)?;
            Ok(icon_theme_family
                .themes
                .into_iter()
                .map(|theme| theme.name)
                .collect())
        })
    }

    fn remove_icon_themes(&self, icon_themes: Vec<SharedString>) {
        self.theme_registry.remove_icon_themes(&icon_themes);
    }

    fn load_icon_theme(
        &self,
        icon_theme_path: PathBuf,
        icons_root_dir: PathBuf,
        fs: Arc<dyn Fs>,
    ) -> Task<Result<()>> {
        let theme_registry = self.theme_registry.clone();
        self.executor.spawn(async move {
            let contents = fs
                .load_bytes(&icon_theme_path)
                .await
                .with_context(|| format!("loading icon bytes from {icon_theme_path:?}"))?;
            theme_registry.load_icon_theme(&icon_theme_path, &icons_root_dir, contents)
        })
    }

    fn reload_current_icon_theme(&self, cx: &mut App) {
        theme_settings::reload_icon_theme(cx)
    }

    fn set_language_icons(&self, language_icons: Vec<ExtensionLanguageIcon>) {
        let language_icons = language_icons
            .into_iter()
            .flat_map(|icon| {
                let definition = IconDefinition {
                    path: icon.path.to_string_lossy().into_owned().into(),
                    color: icon.color.and_then(|color| {
                        IconColorContent {
                            dark: color.dark,
                            light: color.light,
                        }
                        .parse()
                    }),
                };
                icon.path_suffixes
                    .into_iter()
                    .map(move |suffix| (suffix, definition.clone()))
            })
            .collect();
        self.theme_registry.set_language_icons(language_icons);
    }
}
