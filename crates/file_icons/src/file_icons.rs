use std::path::Path;
use std::sync::Arc;

use gpui::{App, Hsla, SharedString};
use settings_content::FolderIndicator;
use theme::{
    ActiveTheme as _, DirectoryIcons, GlobalTheme, IconColor, IconDefinition, IconTheme,
    ThemeRegistry,
};
use ui::{Color, Icon, IconName};

/// Looks up icons in the active icon theme, with the default icon theme as a fallback.
#[derive(Debug)]
pub struct FileIcons {
    icon_theme: Arc<IconTheme>,
    default_icon_theme: Arc<IconTheme>,
}

/// The icon of a file or directory. Convert it into an [`Icon`] to draw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIcon {
    pub path: SharedString,
    /// The color of the icon on the active theme. Icons without one are drawn in the color
    /// that the place showing them chooses.
    pub color: Option<Hsla>,
    is_dimmed: bool,
}

/// How much of an icon is left when it is dimmed.
const DIMMED_OPACITY: f32 = 0.5;

impl FileIcon {
    fn new(path: SharedString, color: Option<IconColor>, cx: &App) -> Self {
        Self {
            path,
            color: color.map(|color| color.for_appearance(cx.theme().appearance())),
            is_dimmed: false,
        }
    }

    fn from_definition(definition: &IconDefinition, cx: &App) -> Self {
        let path = definition.path_for_appearance(cx.theme().appearance());
        Self::new(path.clone(), definition.color, cx)
    }

    /// Fades the icon if `dimmed` is set, such as for gitignored files.
    pub fn dimmed(mut self, dimmed: bool) -> Self {
        if dimmed {
            self.color = self.color.map(|color| color.opacity(DIMMED_OPACITY));
            self.is_dimmed = true;
        }
        self
    }
}

impl From<FileIcon> for Icon {
    fn from(icon: FileIcon) -> Self {
        let is_external_svg = !icon.path.starts_with("icons/") && icon.path.ends_with(".svg");
        match icon.color {
            Some(color) if is_external_svg => {
                Icon::from_external_svg(icon.path).tint(Color::Custom(color))
            }
            color => Icon::from_path(icon.path).tint(color.map(Color::Custom)),
        }
        .color(Color::Muted)
        .image_opacity(if icon.is_dimmed { DIMMED_OPACITY } else { 1. })
    }
}

/// What a panel draws ahead of a directory's name, in render order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FolderIndicators {
    pub chevron: Option<SharedString>,
    pub icon: Option<FileIcon>,
}

impl FileIcons {
    pub fn get(cx: &App) -> Self {
        Self {
            icon_theme: GlobalTheme::icon_theme(cx).clone(),
            default_icon_theme: theme::default_icon_theme(),
        }
    }

    /// Returns the icon for a file, which is the first of:
    ///
    /// 1. the icon that an icon theme chosen by the user has for the file,
    /// 2. the icon that an extension gives to the language of the file,
    /// 3. the icon that the default icon theme has for the file,
    /// 4. the icon for files of unknown type.
    pub fn get_icon(path: &Path, cx: &App) -> Option<FileIcon> {
        let this = Self::get(cx);
        let file_name = path.file_name().and_then(|name| name.to_str());

        let matched = file_name.and_then(|file_name| this.find_by_file_name(file_name));
        if let Some((definition, true)) = matched {
            return Some(FileIcon::from_definition(definition, cx));
        }

        file_name
            .and_then(|file_name| ThemeRegistry::global(cx).language_icon(file_name))
            .or_else(|| matched.map(|(definition, _)| definition.clone()))
            .map(|definition| FileIcon::from_definition(&definition, cx))
            .or_else(|| this.get_icon_for_type("default", cx))
    }

    /// Finds the icon for the longest part of the file name that has one, and whether it comes
    /// from an icon theme other than the default one.
    fn find_by_file_name(&self, file_name: &str) -> Option<(&IconDefinition, bool)> {
        let suffixes = std::iter::successors(Some(file_name), |suffix| {
            suffix.split_once('.').map(|(_, rest)| rest)
        });
        let stem = file_name.split_once('.').map(|(stem, _)| stem);

        suffixes.chain(stem).find_map(|name| {
            let icon_key = self
                .icon_theme
                .file_stems
                .get(name)
                .or_else(|| self.icon_theme.file_suffixes.get(name))?;
            self.find_by_type(icon_key)
        })
    }

    fn find_by_type(&self, icon_key: &str) -> Option<(&IconDefinition, bool)> {
        let is_default = Arc::ptr_eq(&self.icon_theme, &self.default_icon_theme);
        if let Some(definition) = self.icon_theme.file_icons.get(icon_key) {
            return Some((definition, !is_default));
        }
        let definition = self.default_icon_theme.file_icons.get(icon_key)?;
        Some((definition, false))
    }

    pub fn get_icon_for_type(&self, icon_key: &str, cx: &App) -> Option<FileIcon> {
        self.find_by_type(icon_key)
            .map(|(definition, _)| FileIcon::from_definition(definition, cx))
    }

    pub fn get_folder_icon(expanded: bool, path: &Path, cx: &App) -> Option<FileIcon> {
        let this = Self::get(cx);
        let icon_themes = [&this.icon_theme, &this.default_icon_theme];
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::trim);

        let icon = |directory_icons: &DirectoryIcons| {
            let path = if expanded {
                &directory_icons.expanded
            } else {
                &directory_icons.collapsed
            };
            Some(FileIcon::new(path.clone()?, directory_icons.color, cx))
        };

        icon_themes
            .iter()
            .find_map(|icon_theme| icon(icon_theme.named_directory_icons.get(name?)?))
            .or_else(|| {
                icon_themes
                    .iter()
                    .find_map(|icon_theme| icon(&icon_theme.directory_icons))
            })
    }

    /// The icon of a folder that has no path of its own, like a group of branches.
    pub fn folder(expanded: bool, cx: &App) -> Icon {
        let embedded = if expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        Self::get_folder_icon(expanded, Path::new(""), cx)
            .map_or_else(|| Icon::new(embedded), Icon::from)
    }

    pub fn get_chevron_icon(expanded: bool, cx: &App) -> Option<SharedString> {
        let this = Self::get(cx);
        [&this.icon_theme, &this.default_icon_theme]
            .iter()
            .find_map(|icon_theme| {
                if expanded {
                    icon_theme.chevron_icons.expanded.clone()
                } else {
                    icon_theme.chevron_icons.collapsed.clone()
                }
            })
    }

    /// Resolves what a panel should draw ahead of a directory's name. Shared by every
    /// panel that exposes a `folder_indicator` setting so they stay in agreement.
    pub fn get_folder_indicators(
        indicator: FolderIndicator,
        expanded: bool,
        path: &Path,
        cx: &App,
    ) -> FolderIndicators {
        let chevron = indicator
            .shows_chevron()
            .then(|| Self::get_chevron_icon(expanded, cx))
            .flatten();
        let icon = indicator
            .shows_icon()
            .then(|| Self::get_folder_icon(expanded, path, cx))
            .flatten();

        FolderIndicators { chevron, icon }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collections::HashMap;
    use gpui::rgb;
    use std::path::PathBuf;
    use theme::{Appearance, ChevronIcons};

    fn icon_path(icon: Option<FileIcon>) -> Option<SharedString> {
        icon.map(|icon| icon.path)
    }

    #[gpui::test]
    fn test_folder_indicators_per_setting(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);
        });

        let path = PathBuf::from("src");

        cx.update(|cx| {
            let icon_only =
                FileIcons::get_folder_indicators(FolderIndicator::Icon, false, &path, cx);
            assert_eq!(icon_only.chevron, None);
            assert_eq!(
                icon_path(icon_only.icon),
                Some("icons/file_icons/folder.svg".into()),
                "`icon` should draw the folder icon and no chevron"
            );

            let chevron_only =
                FileIcons::get_folder_indicators(FolderIndicator::Chevron, false, &path, cx);
            assert_eq!(
                chevron_only.chevron,
                Some("icons/file_icons/chevron_right.svg".into())
            );
            assert_eq!(
                chevron_only.icon, None,
                "`chevron` should draw the chevron and no folder icon"
            );

            let both = FileIcons::get_folder_indicators(FolderIndicator::Both, false, &path, cx);
            assert_eq!(
                both.chevron,
                Some("icons/file_icons/chevron_right.svg".into())
            );
            assert_eq!(
                icon_path(both.icon),
                Some("icons/file_icons/folder.svg".into())
            );
        });
    }

    #[gpui::test]
    fn test_folder_indicators_reflect_expanded_state(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);
        });

        let path = PathBuf::from("src");

        cx.update(|cx| {
            let collapsed =
                FileIcons::get_folder_indicators(FolderIndicator::Both, false, &path, cx);
            assert_eq!(
                collapsed.chevron,
                Some("icons/file_icons/chevron_right.svg".into())
            );
            assert_eq!(
                icon_path(collapsed.icon),
                Some("icons/file_icons/folder.svg".into())
            );

            let expanded = FileIcons::get_folder_indicators(FolderIndicator::Both, true, &path, cx);
            assert_eq!(
                expanded.chevron,
                Some("icons/file_icons/chevron_down.svg".into())
            );
            assert_eq!(
                icon_path(expanded.icon),
                Some("icons/file_icons/folder_open.svg".into())
            );
        });
    }

    #[gpui::test]
    fn test_folder_indicator_default_is_icon(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);
        });

        let path = PathBuf::from("src");

        cx.update(|cx| {
            let default =
                FileIcons::get_folder_indicators(FolderIndicator::default(), false, &path, cx);
            assert_eq!(
                default,
                FileIcons::get_folder_indicators(FolderIndicator::Icon, false, &path, cx),
                "the default must stay `icon` so existing users see no change"
            );
        });
    }

    #[gpui::test]
    fn test_suffix_matches_take_precedence_over_prefixes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);
        });

        cx.update(|cx| {
            assert_eq!(
                icon_path(FileIcons::get_icon("mod.rs".as_ref(), cx)),
                Some("icons/logos/rust-dark.svg".into())
            );
            assert_eq!(
                icon_path(FileIcons::get_icon("Dockerfile.rs".as_ref(), cx)),
                Some("icons/logos/rust-dark.svg".into())
            );
            assert_eq!(
                icon_path(FileIcons::get_icon("go.mod".as_ref(), cx)),
                Some("icons/logos/go.svg".into())
            );
        });
    }
    #[gpui::test]
    fn test_special_file_names(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);

            for (file_name, icon) in [
                ("eslint.config.js", "logos/eslint"),
                (".eslintrc.json", "logos/eslint"),
                (".gitignore", "logos/git"),
                ("Dockerfile.prod", "logos/docker"),
                (".data.json", "logos/json-dark"),
                ("Component.stories.tsx", "logos/react"),
                ("no_extension", "file_icons/file"),
                ("file.unknown", "file_icons/file"),
            ] {
                assert_eq!(
                    icon_path(FileIcons::get_icon(file_name.as_ref(), cx)),
                    Some(format!("icons/{icon}.svg").into()),
                    "{file_name}"
                );
            }
        });
    }

    #[gpui::test]
    fn test_icon_colors_follow_the_appearance(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);

            let image = theme::default_icon_theme().file_icons["image"]
                .color
                .expect("images are colored");
            assert_ne!(image.dark, image.light);
            for (appearance, color, rust_logo) in [
                (Appearance::Dark, image.dark, "icons/logos/rust-dark.svg"),
                (Appearance::Light, image.light, "icons/logos/rust.svg"),
            ] {
                let mut theme = GlobalTheme::theme(cx).as_ref().clone();
                theme.appearance = appearance;
                GlobalTheme::update_theme(cx, Arc::new(theme));
                let icon = FileIcons::get_icon("photo.png".as_ref(), cx).unwrap();
                assert_eq!(icon.color, Some(color));
                assert_eq!(
                    icon_path(FileIcons::get_icon("main.rs".as_ref(), cx)),
                    Some(rust_logo.into())
                );
                assert_eq!(icon.dimmed(false).color, Some(color));
            }

            let folder = FileIcons::get_folder_icon(false, "src".as_ref(), cx).unwrap();
            let dimmed = folder.clone().dimmed(true);
            assert!(dimmed.color.unwrap().a < folder.color.unwrap().a);

            let unknown = FileIcons::get_icon("file.unknown".as_ref(), cx).unwrap();
            assert_eq!(unknown.color, None);
        });
    }

    #[gpui::test]
    fn test_icon_precedence(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::LoadThemes::JustBase, cx);
            let icon =
                |file_name: &str, cx: &App| icon_path(FileIcons::get_icon(file_name.as_ref(), cx));

            let color = IconColor {
                dark: rgb(0xffffff).into(),
                light: rgb(0x000000).into(),
            };
            ThemeRegistry::global(cx).set_language_icons(HashMap::from_iter(
                ["go", "js", "new"].map(|suffix| {
                    (
                        suffix.into(),
                        IconDefinition {
                            path: format!("/extension/{suffix}.svg").into(),
                            dark_path: None,
                            color: Some(color),
                        },
                    )
                }),
            ));

            assert_eq!(icon("main.go", cx), Some("/extension/go.svg".into()));
            assert_eq!(icon("main.new", cx), Some("/extension/new.svg".into()));
            assert_eq!(
                icon("eslint.config.js", cx),
                Some("/extension/js.svg".into())
            );
            assert_eq!(
                icon("main.rs", cx),
                Some("icons/logos/rust-dark.svg".into())
            );
            assert_eq!(
                FileIcons::get_icon("main.go".as_ref(), cx).unwrap().color,
                Some(color.dark)
            );

            let default = theme::default_icon_theme();
            let definition = |path: &str| IconDefinition {
                path: path.to_string().into(),
                dark_path: None,
                color: None,
            };
            GlobalTheme::update_icon_theme(
                cx,
                Arc::new(IconTheme {
                    id: "chosen".into(),
                    name: "Chosen".into(),
                    appearance: Appearance::Dark,
                    directory_icons: DirectoryIcons {
                        collapsed: None,
                        expanded: None,
                        color: None,
                    },
                    named_directory_icons: HashMap::default(),
                    chevron_icons: ChevronIcons {
                        collapsed: None,
                        expanded: None,
                    },
                    file_stems: default.file_stems.clone(),
                    file_suffixes: default.file_suffixes.clone(),
                    file_icons: HashMap::from_iter([
                        ("go".into(), definition("/theme/go.svg")),
                        ("default".into(), definition("/theme/default.svg")),
                    ]),
                }),
            );
            assert_eq!(icon("main.go", cx), Some("/theme/go.svg".into()));
            assert_eq!(icon("main.js", cx), Some("/extension/js.svg".into()));
            assert_eq!(icon("main.new", cx), Some("/extension/new.svg".into()));
            assert_eq!(
                icon("main.rs", cx),
                Some("icons/logos/rust-dark.svg".into())
            );
            assert_eq!(icon("file.unknown", cx), Some("/theme/default.svg".into()));
            assert_eq!(
                FileIcons::get_folder_icon(false, "src".as_ref(), cx),
                Some(FileIcon {
                    path: "icons/file_icons/folder.svg".into(),
                    color: default.directory_icons.color.map(|color| color.dark),
                    is_dimmed: false,
                })
            );
        });
    }
}
