//! What the rows of the page are about, and how they look.

use extension_host::{CatalogExtension, ExtensionSource, ExtensionStatus};
use file_icons::FileIcons;
use gpui::{App, Hsla};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ui::prelude::*;
use util::paths::PathExt as _;

use crate::add_extension::shorten;

const TITLE_HEIGHT: Rems = Rems(1.375);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowId {
    Official(Arc<str>),
    /// An extension from outside.
    Own(Arc<str>),
}

impl RowId {
    pub fn extension_id(&self) -> &Arc<str> {
        match self {
            Self::Official(id) | Self::Own(id) => id,
        }
    }

    pub fn element_id(&self, prefix: &str) -> ElementId {
        ElementId::Name(format!("{prefix}-{self:?}").into())
    }
}

/// What the main button of a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowAction {
    Install,
    /// Installs the official extension in place of the one from outside.
    Replace,
    Update,
    Rebuild,
}

impl RowAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install | Self::Replace => "Install",
            Self::Update => "Update",
            Self::Rebuild => "Rebuild",
        }
    }
}

/// Everything that a row shows.
#[derive(Clone)]
pub(crate) struct Row {
    pub id: RowId,
    pub name: SharedString,
    pub description: SharedString,
    pub version: Option<SharedString>,
    pub icon: RowIcon,
    pub status: ExtensionStatus,
    pub action: Option<RowAction>,
    pub note: Option<SharedString>,
    pub failure: Option<SharedString>,
    /// Where an extension from outside comes from.
    pub source: ExtensionSource,
}

#[derive(Clone, Default)]
pub(crate) struct RowIcon {
    /// The id of the extension and the names of its languages, in lowercase.
    pub names: Vec<String>,
    pub suffixes: Vec<SharedString>,
    pub downloaded: Option<PathBuf>,
}

impl RowIcon {
    pub fn for_official(extension: &CatalogExtension, downloaded: Option<PathBuf>) -> Self {
        Self {
            names: std::iter::once(extension.id.as_ref())
                .chain(extension.languages.iter().map(|name| name.as_ref()))
                .map(str::to_lowercase)
                .collect(),
            suffixes: extension.suffixes.clone(),
            downloaded,
        }
    }

    /// The icon that files of the language have in Fly Code, or else the one of the server.
    pub fn render(&self, cx: &App) -> AnyElement {
        let file_icon = |name: &str| FileIcons::get_icon(Path::new(name), cx);
        let unknown = file_icon("");
        let icons = FileIcons::get(cx);
        let known = self
            .names
            .iter()
            .find_map(|name| icons.get_icon_for_type(name, cx))
            .or_else(|| {
                self.suffixes
                    .iter()
                    .filter_map(|suffix| file_icon(&format!("file.{suffix}")))
                    .find(|icon| Some(icon) != unknown.as_ref())
            });
        if let Some(icon) = known {
            return Icon::from(icon).size(IconSize::Small).into_any_element();
        }
        if let Some(path) = &self.downloaded {
            return gpui::img(path.clone())
                .size(IconSize::Small.rems())
                .into_any_element();
        }
        Icon::new(IconName::Blocks)
            .size(IconSize::Small)
            .color(Color::Muted)
            .into_any_element()
    }
}

impl Row {
    pub fn is_installed(&self) -> bool {
        matches!(self.status, ExtensionStatus::Installed(_))
    }

    /// What is happening to the extension.
    pub fn progress_label(&self) -> Option<&'static str> {
        match self.status {
            ExtensionStatus::Installing => Some("Installing…"),
            ExtensionStatus::Upgrading if self.action == Some(RowAction::Rebuild) => {
                Some("Rebuilding…")
            }
            ExtensionStatus::Upgrading => Some("Updating…"),
            ExtensionStatus::Removing => Some("Uninstalling…"),
            ExtensionStatus::NotInstalled | ExtensionStatus::Installed(_) => None,
        }
    }
}

/// Where an extension from outside comes from, in one line.
pub(crate) fn describe_source(source: &ExtensionSource) -> String {
    let path = |path: &Path| path.compact().to_string_lossy().into_owned();
    match source {
        ExtensionSource::Official => "The official extensions".to_string(),
        ExtensionSource::File { path: file, .. } => path(file),
        ExtensionSource::Folder { path: folder } => path(folder),
        ExtensionSource::Address { address, .. } => shorten(address),
        ExtensionSource::Unknown => {
            "Installed with an earlier version of Fly Code. It gets no updates.".to_string()
        }
    }
}

/// How well an extension fits the words that somebody searches for. Lower is better, and `None`
/// means that it does not fit.
pub(crate) fn search_rank<'a>(
    words: &[String],
    names: impl Iterator<Item = &'a str> + Clone,
    suffixes: impl Iterator<Item = &'a str> + Clone,
) -> Option<u8> {
    let mut rank = 0;
    for word in words {
        let suffix_word = word.strip_prefix('.');
        let is_exact = suffixes
            .clone()
            .any(|suffix| suffix.eq_ignore_ascii_case(suffix_word.unwrap_or(word)))
            || names.clone().any(|name| name.eq_ignore_ascii_case(word));
        let fits = || match suffix_word {
            Some(start) => suffixes
                .clone()
                .any(|suffix| suffix.to_lowercase().starts_with(start)),
            None => names.clone().any(|name| name.to_lowercase().contains(word)),
        };
        if !is_exact {
            if !fits() {
                return None;
            }
            rank = 1;
        }
    }
    Some(rank)
}

/// The icon, the name and the lines below it.
pub(crate) fn render_title(row: &Row, name: impl IntoElement, cx: &App) -> Div {
    let line = |text: SharedString, color: Color, lines: usize| {
        Label::new(text)
            .size(LabelSize::Small)
            .color(color)
            .line_clamp(lines)
    };
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_3()
        .items_start()
        .child(
            h_flex()
                .flex_none()
                .h(TITLE_HEIGHT)
                .w_4()
                .justify_center()
                .child(row.icon.render(cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .h(TITLE_HEIGHT)
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .child(name)
                        .children(row.version.clone().map(|version| {
                            Label::new(version)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .single_line()
                                .flex_none()
                        })),
                )
                .when(!row.description.is_empty(), |this| {
                    this.child(line(row.description.clone(), Color::Muted, 2))
                })
                .children(row.note.clone().map(|note| line(note, Color::Muted, 2)))
                .children(
                    row.failure
                        .clone()
                        .map(|failure| line(failure, Color::Warning, 4)),
                ),
        )
}

/// A group of rows with a title above it.
pub(crate) fn render_group(
    title: &'static str,
    end: Option<AnyElement>,
    rows: Vec<AnyElement>,
    cx: &App,
) -> Div {
    let colors = cx.theme().colors();
    let border: Hsla = colors.border_variant;
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1p5()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .h_5()
                .gap_2()
                .justify_between()
                .child(
                    Label::new(title)
                        .size(LabelSize::Small)
                        .weight(gpui::FontWeight::SEMIBOLD)
                        .flex_none(),
                )
                .children(end),
        )
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(colors.surface_background)
                .overflow_hidden()
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    div()
                        .w_full()
                        .min_w_0()
                        .when(index > 0, |this| this.border_t_1().border_color(border))
                        .child(row)
                })),
        )
}

/// A line in place of rows, or above them if something is wrong.
pub(crate) fn render_message_row(icon: Option<IconName>, text: SharedString) -> AnyElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .px_3()
        .py_2p5()
        .gap_3()
        .children(icon.map(|icon| {
            h_flex()
                .flex_none()
                .h_4()
                .w_4()
                .justify_center()
                .child(Icon::new(icon).size(IconSize::Small).color(Color::Warning))
        }))
        .child(
            div().flex_1().min_w_0().child(
                Label::new(text)
                    .size(LabelSize::Small)
                    .when(icon.is_none(), |this| this.color(Color::Muted)),
            ),
        )
        .into_any_element()
}

/// The suffixes of the files that an installed extension is for.
pub(crate) fn installed_suffixes<'a>(
    extension_id: &'a str,
    index: &'a extension_host::ExtensionIndex,
) -> impl Iterator<Item = &'a str> + Clone {
    index
        .languages
        .values()
        .filter(move |language| language.extension.as_ref() == extension_id && !language.hidden)
        .flat_map(|language| language.matcher.path_suffixes.iter())
        .map(|suffix| suffix.trim_start_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_search_rank() {
        let rank = |query: &str| {
            let words = query
                .to_lowercase()
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>();
            search_rank(
                &words,
                ["c-cpp", "C/C++", "C", "C++"].into_iter(),
                ["c", "h", "hpp"].into_iter(),
            )
        };
        assert_eq!(rank(""), Some(0));
        assert_eq!(rank("c"), Some(0));
        assert_eq!(rank("c++"), Some(0));
        assert_eq!(rank("cpp"), Some(1));
        assert_eq!(rank(".hpp"), Some(0));
        assert_eq!(rank("hpp"), Some(0));
        assert_eq!(rank(".hp"), Some(1));
        assert_eq!(rank("hp"), None, "a part of a suffix needs a dot");
        assert_eq!(rank(".cpp"), None);
        assert_eq!(rank("c rust"), None);
    }
}
