use std::sync::Arc;
use std::{
    fmt::Debug,
    path::{Path, PathBuf},
};

use anyhow::Result;
use collections::HashMap;
use gpui::{App, AssetSource, Global, SharedString};
use parking_lot::RwLock;
use thiserror::Error;

use crate::{
    Appearance, AppearanceContent, ChevronIcons, DEFAULT_ICON_THEME_NAME, DirectoryIcons,
    IconDefinition, IconTheme, Theme, ThemeFamily, default_icon_theme, deserialize_icon_theme,
};

/// The metadata for a theme.
#[derive(Debug, Clone)]
pub struct ThemeMeta {
    /// The name of the theme.
    pub name: SharedString,
    /// The appearance of the theme.
    pub appearance: Appearance,
}

/// An error indicating that the theme with the given name was not found.
#[derive(Debug, Error, Clone)]
#[error("theme not found: {0}")]
pub struct ThemeNotFoundError(pub SharedString);

/// An error indicating that the icon theme with the given name was not found.
#[derive(Debug, Error, Clone)]
#[error("icon theme not found: {0}")]
pub struct IconThemeNotFoundError(pub SharedString);

/// The global [`ThemeRegistry`].
///
/// This newtype exists for obtaining a unique [`TypeId`](std::any::TypeId) when
/// inserting the [`ThemeRegistry`] into the context as a global.
///
/// This should not be exposed outside of this module.
#[derive(Default)]
struct GlobalThemeRegistry(Arc<ThemeRegistry>);

impl std::ops::DerefMut for GlobalThemeRegistry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl std::ops::Deref for GlobalThemeRegistry {
    type Target = Arc<ThemeRegistry>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Global for GlobalThemeRegistry {}

struct ThemeRegistryState {
    themes: HashMap<SharedString, Arc<Theme>>,
    icon_themes: HashMap<SharedString, Arc<IconTheme>>,
    loaded_icon_theme: Option<LoadedIconTheme>,
    /// The icons that extensions give to their languages, by path suffix.
    language_icons: HashMap<SharedString, IconDefinition>,
    /// Whether the extensions have been loaded yet.
    extensions_loaded: bool,
}

/// The registry for themes.
pub struct ThemeRegistry {
    state: RwLock<ThemeRegistryState>,
    assets: Box<dyn AssetSource>,
}

struct LoadedIconTheme {
    path: PathBuf,
    icons_root_dir: PathBuf,
    contents: Vec<u8>,
}

impl ThemeRegistry {
    /// Returns the global [`ThemeRegistry`].
    pub fn global(cx: &App) -> Arc<Self> {
        cx.global::<GlobalThemeRegistry>().0.clone()
    }

    /// Returns the global [`ThemeRegistry`].
    ///
    /// Inserts a default [`ThemeRegistry`] if one does not yet exist.
    pub fn default_global(cx: &mut App) -> Arc<Self> {
        cx.default_global::<GlobalThemeRegistry>().0.clone()
    }

    /// Returns the global [`ThemeRegistry`] if it exists.
    pub fn try_global(cx: &mut App) -> Option<Arc<Self>> {
        cx.try_global::<GlobalThemeRegistry>().map(|t| t.0.clone())
    }

    /// Sets the global [`ThemeRegistry`].
    pub(crate) fn set_global(assets: Box<dyn AssetSource>, cx: &mut App) {
        cx.set_global(GlobalThemeRegistry(Arc::new(ThemeRegistry::new(assets))));
    }

    /// Returns the asset source used by this registry.
    pub fn assets(&self) -> &dyn AssetSource {
        self.assets.as_ref()
    }

    /// Creates a new [`ThemeRegistry`] with the given [`AssetSource`].
    pub fn new(assets: Box<dyn AssetSource>) -> Self {
        let registry = Self {
            state: RwLock::new(ThemeRegistryState {
                themes: HashMap::default(),
                icon_themes: HashMap::default(),
                loaded_icon_theme: None,
                language_icons: HashMap::default(),
                extensions_loaded: false,
            }),
            assets,
        };

        registry.insert_theme_families([crate::fallback_themes::default_themes()]);

        let default_icon_theme = crate::default_icon_theme();
        registry
            .state
            .write()
            .icon_themes
            .insert(default_icon_theme.name.clone(), default_icon_theme);

        registry
    }

    /// Returns whether the extensions have been loaded.
    pub fn extensions_loaded(&self) -> bool {
        self.state.read().extensions_loaded
    }

    /// Sets the flag indicating that the extensions have loaded.
    pub fn set_extensions_loaded(&self) {
        let mut state = self.state.write();
        state.extensions_loaded = true;
        state.loaded_icon_theme = None;
    }

    /// Inserts the given theme families into the registry.
    pub fn insert_theme_families(&self, families: impl IntoIterator<Item = ThemeFamily>) {
        for family in families.into_iter() {
            self.insert_themes(family.themes);
        }
    }

    /// Registers theme families for use in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn register_test_themes(&self, families: impl IntoIterator<Item = ThemeFamily>) {
        self.insert_theme_families(families);
    }

    /// Registers icon themes for use in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn register_test_icon_themes(&self, icon_themes: impl IntoIterator<Item = IconTheme>) {
        let mut state = self.state.write();
        state.loaded_icon_theme = None;
        for icon_theme in icon_themes {
            state
                .icon_themes
                .insert(icon_theme.name.clone(), Arc::new(icon_theme));
        }
    }

    /// Inserts the given themes into the registry.
    pub fn insert_themes(&self, themes: impl IntoIterator<Item = Theme>) {
        let mut state = self.state.write();
        for theme in themes.into_iter() {
            state.themes.insert(theme.name.clone(), Arc::new(theme));
        }
    }

    /// Removes the themes with the given names from the registry.
    pub fn remove_user_themes(&self, themes_to_remove: &[SharedString]) {
        self.state
            .write()
            .themes
            .retain(|name, _| !themes_to_remove.contains(name))
    }

    /// Removes all themes from the registry.
    pub fn clear(&self) {
        self.state.write().themes.clear();
    }

    /// Returns the names of all themes in the registry.
    pub fn list_names(&self) -> Vec<SharedString> {
        let mut names = self.state.read().themes.keys().cloned().collect::<Vec<_>>();
        names.sort();
        names
    }

    /// Returns the metadata of all themes in the registry.
    pub fn list(&self) -> Vec<ThemeMeta> {
        self.state
            .read()
            .themes
            .values()
            .map(|theme| ThemeMeta {
                name: theme.name.clone(),
                appearance: theme.appearance(),
            })
            .collect()
    }

    /// Returns the theme with the given name.
    pub fn get(&self, name: &str) -> Result<Arc<Theme>, ThemeNotFoundError> {
        self.state
            .read()
            .themes
            .get(name)
            .ok_or_else(|| ThemeNotFoundError(name.to_string().into()))
            .cloned()
    }

    /// Returns the default icon theme.
    pub fn default_icon_theme(&self) -> Result<Arc<IconTheme>, IconThemeNotFoundError> {
        self.get_icon_theme(DEFAULT_ICON_THEME_NAME)
    }

    /// Returns the metadata of all icon themes in the registry.
    pub fn list_icon_themes(&self) -> Vec<ThemeMeta> {
        self.state
            .read()
            .icon_themes
            .values()
            .map(|theme| ThemeMeta {
                name: theme.name.clone(),
                appearance: theme.appearance,
            })
            .collect()
    }

    /// Returns the icon theme with the specified name.
    pub fn get_icon_theme(&self, name: &str) -> Result<Arc<IconTheme>, IconThemeNotFoundError> {
        self.state
            .read()
            .icon_themes
            .get(name)
            .ok_or_else(|| IconThemeNotFoundError(name.to_string().into()))
            .cloned()
    }

    /// Removes the icon themes with the given names from the registry.
    pub fn remove_icon_themes(&self, icon_themes_to_remove: &[SharedString]) {
        let mut state = self.state.write();
        if !icon_themes_to_remove.is_empty() {
            state.loaded_icon_theme = None;
        }
        state
            .icon_themes
            .retain(|name, _| !icon_themes_to_remove.contains(name))
    }

    /// Replaces the icons that extensions give to their languages, by path suffix.
    pub fn set_language_icons(&self, language_icons: HashMap<SharedString, IconDefinition>) {
        self.state.write().language_icons = language_icons;
    }

    /// Returns the icon of the language that a file belongs to according to its name.
    ///
    /// Like for the language itself, the longest path suffix wins.
    pub fn language_icon(&self, file_name: &str) -> Option<IconDefinition> {
        let state = self.state.read();
        std::iter::successors(Some(file_name), |suffix| {
            suffix.split_once('.').map(|(_, rest)| rest)
        })
        .find_map(|suffix| state.language_icons.get(suffix).cloned())
    }

    /// Loads the icon theme from the icon theme family and adds it to the registry.
    ///
    /// The `icons_root_dir` parameter indicates the root directory from which
    /// the relative paths to icons in the theme should be resolved against.
    pub fn load_icon_theme(
        &self,
        path: &Path,
        icons_root_dir: &Path,
        contents: Vec<u8>,
    ) -> Result<()> {
        if self
            .state
            .read()
            .loaded_icon_theme
            .as_ref()
            .is_some_and(|loaded| {
                loaded.path == path
                    && loaded.icons_root_dir == icons_root_dir
                    && loaded.contents == contents
            })
        {
            return Ok(());
        }

        let icon_theme_family = deserialize_icon_theme(&contents)?;
        let resolve_icon_path = |path: SharedString| {
            icons_root_dir
                .join(path.as_ref())
                .to_string_lossy()
                .to_string()
                .into()
        };

        let default_icon_theme = default_icon_theme();

        let mut state = self.state.write();
        for icon_theme in icon_theme_family.themes {
            let mut file_stems = default_icon_theme.file_stems.clone();
            file_stems.extend(icon_theme.file_stems);

            let mut file_suffixes = default_icon_theme.file_suffixes.clone();
            file_suffixes.extend(icon_theme.file_suffixes);

            let mut named_directory_icons = default_icon_theme.named_directory_icons.clone();
            named_directory_icons.extend(icon_theme.named_directory_icons.into_iter().map(
                |(key, value)| {
                    (
                        key,
                        DirectoryIcons {
                            collapsed: value.collapsed.map(resolve_icon_path),
                            expanded: value.expanded.map(resolve_icon_path),
                            color: value.color.and_then(|color| color.parse()),
                        },
                    )
                },
            ));

            let icon_theme = IconTheme {
                id: uuid::Uuid::new_v4().to_string(),
                name: icon_theme.name.into(),
                appearance: match icon_theme.appearance {
                    AppearanceContent::Light => Appearance::Light,
                    AppearanceContent::Dark => Appearance::Dark,
                },
                directory_icons: DirectoryIcons {
                    collapsed: icon_theme.directory_icons.collapsed.map(resolve_icon_path),
                    expanded: icon_theme.directory_icons.expanded.map(resolve_icon_path),
                    color: icon_theme
                        .directory_icons
                        .color
                        .and_then(|color| color.parse()),
                },
                named_directory_icons,
                chevron_icons: ChevronIcons {
                    collapsed: icon_theme.chevron_icons.collapsed.map(resolve_icon_path),
                    expanded: icon_theme.chevron_icons.expanded.map(resolve_icon_path),
                },
                file_stems,
                file_suffixes,
                file_icons: icon_theme
                    .file_icons
                    .into_iter()
                    .map(|(key, icon)| {
                        (
                            key,
                            IconDefinition {
                                path: resolve_icon_path(icon.path),
                                color: icon.color.and_then(|color| color.parse()),
                            },
                        )
                    })
                    .collect(),
            };

            state
                .icon_themes
                .insert(icon_theme.name.clone(), Arc::new(icon_theme));
        }
        state.loaded_icon_theme = (!state.extensions_loaded).then(|| LoadedIconTheme {
            path: path.to_path_buf(),
            icons_root_dir: icons_root_dir.to_path_buf(),
            contents,
        });

        Ok(())
    }
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self::new(Box::new(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IconColor;
    use gpui::rgb;

    #[test]
    fn test_icon_colors_of_icon_themes() {
        let registry = ThemeRegistry::new(Box::new(()));
        registry
            .load_icon_theme(
                Path::new("/icons/icon_theme.json"),
                Path::new("/icons"),
                br##"{
                    "name": "Test",
                    "author": "Test",
                    "themes": [{
                        "name": "Test",
                        "appearance": "dark",
                        "directory_icons": {
                            "collapsed": "folder.svg",
                            "expanded": "folder_open.svg",
                            "color": { "dark": "#ffffff", "light": "#000000" }
                        },
                        "file_icons": {
                            "plain": { "path": "plain.svg" },
                            "colored": {
                                "path": "colored.svg",
                                "color": { "dark": "#ffffff", "light": "#000000" }
                            },
                            "invalid": {
                                "path": "invalid.svg",
                                "color": { "dark": "white", "light": "#000000" }
                            }
                        }
                    }]
                }"##
                .to_vec(),
            )
            .unwrap();

        let icon_theme = registry.get_icon_theme("Test").unwrap();
        let color = Some(IconColor {
            dark: rgb(0xffffff).into(),
            light: rgb(0x000000).into(),
        });
        assert_eq!(icon_theme.directory_icons.color, color);
        assert_eq!(icon_theme.file_icons["plain"].color, None);
        assert_eq!(icon_theme.file_icons["colored"].color, color);
        assert_eq!(icon_theme.file_icons["invalid"].color, None);
    }

    #[test]
    fn test_longest_suffix_wins_for_language_icons() {
        let registry = ThemeRegistry::new(Box::new(()));
        let icon = |path: &str| IconDefinition {
            path: path.to_string().into(),
            color: None,
        };
        registry.set_language_icons(HashMap::from_iter([
            ("js".into(), icon("javascript.svg")),
            ("test.js".into(), icon("test.svg")),
            ("Makefile".into(), icon("make.svg")),
        ]));

        let path = |file_name| registry.language_icon(file_name).map(|icon| icon.path);
        assert_eq!(path("main.js"), Some("javascript.svg".into()));
        assert_eq!(path("main.test.js"), Some("test.svg".into()));
        assert_eq!(path("Makefile"), Some("make.svg".into()));
        assert_eq!(path("Makefile.txt"), None);
        assert_eq!(path("js.txt"), None);
    }
}
