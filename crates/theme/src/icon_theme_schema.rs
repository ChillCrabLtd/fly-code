#![allow(missing_docs)]

use gpui::{Rgba, SharedString};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::{AppearanceContent, IconColor};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IconThemeFamilyContent {
    pub name: String,
    pub author: String,
    pub themes: Vec<IconThemeContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IconThemeContent {
    pub name: String,
    pub appearance: AppearanceContent,
    #[serde(default)]
    pub directory_icons: DirectoryIconsContent,
    #[serde(default)]
    pub named_directory_icons: HashMap<String, DirectoryIconsContent>,
    #[serde(default)]
    pub chevron_icons: ChevronIconsContent,
    #[serde(default)]
    pub file_stems: HashMap<String, String>,
    #[serde(default)]
    pub file_suffixes: HashMap<String, String>,
    #[serde(default)]
    pub file_icons: HashMap<String, IconDefinitionContent>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DirectoryIconsContent {
    pub collapsed: Option<SharedString>,
    pub expanded: Option<SharedString>,
    /// The color both icons are painted in. Without it they keep their own colors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<IconColorContent>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ChevronIconsContent {
    pub collapsed: Option<SharedString>,
    pub expanded: Option<SharedString>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IconDefinitionContent {
    pub path: SharedString,
    /// The color the icon is painted in. Without it the icon keeps its own colors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<IconColorContent>,
}

/// The color of an icon as `#rrggbb`, on dark and on light themes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct IconColorContent {
    pub dark: String,
    pub light: String,
}

impl IconColorContent {
    /// Returns `None` for colors that cannot be parsed, which leaves the icon usable.
    pub fn parse(&self) -> Option<IconColor> {
        let parse = |color: &str| match Rgba::try_from(color) {
            Ok(color) => Some(color.into()),
            Err(error) => {
                log::warn!("ignoring invalid icon color {color:?}: {error:#}");
                None
            }
        };
        Some(IconColor {
            dark: parse(&self.dark)?,
            light: parse(&self.light)?,
        })
    }
}
