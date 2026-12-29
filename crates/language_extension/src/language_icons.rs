use std::sync::Arc;

use extension::{ExtensionLanguageIcon, ExtensionLanguageIconProxy};
use gpui::App;
use theme::{GlobalTheme, IconColorContent, IconDefinition, ThemeRegistry};

/// Hands the icons that extensions give to their languages to the theme registry.
pub(crate) struct LanguageIconProxy {
    pub(crate) theme_registry: Arc<ThemeRegistry>,
}

impl ExtensionLanguageIconProxy for LanguageIconProxy {
    fn set_language_icons(&self, language_icons: Vec<ExtensionLanguageIcon>, cx: &mut App) {
        let language_icons = language_icons
            .into_iter()
            .flat_map(|icon| {
                let definition = IconDefinition {
                    path: icon.path.to_string_lossy().into_owned().into(),
                    dark_path: None,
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

        if cx.has_global::<GlobalTheme>() {
            let icon_theme = GlobalTheme::icon_theme(cx).clone();
            GlobalTheme::update_icon_theme(cx, icon_theme);
            cx.refresh_windows();
        }
    }
}
