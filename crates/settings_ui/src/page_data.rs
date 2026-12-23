use gpui::{Action as _, App};
use settings::{LanguageSettingsContent, SettingsContent};
use std::sync::Arc;
use strum::IntoDiscriminant as _;
use theme::SystemAppearance;
use ui::IntoElement;

use crate::{
    ActionLink, DynamicItem, PROJECT, SettingField, SettingItem, SettingsFieldMetadata,
    SettingsPage, SettingsPageItem, SubPageLink, USER, active_language, all_language_names,
    pages::{render_external_agents_page, render_mcp_servers_page},
};

/// The pages of the settings window, in the order of the sidebar.
///
/// The window only offers the settings most people look for. Every other key
/// keeps working in settings.json, which each page links to.
pub(crate) fn settings_data(cx: &App) -> Vec<SettingsPage> {
    vec![
        general_page(),
        appearance_page(),
        editor_page(),
        files_and_search_page(),
        languages_page(cx),
        terminal_page(),
        git_page(),
        keymap_page(),
        agents_page(),
    ]
}

fn general_page() -> SettingsPage {
    SettingsPage {
        title: "General",
        description: "What happens when Fly Code starts, saves and connects.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Startup & Projects"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Restore On Startup",
                description: "What to open when Fly Code starts.",
                field: Box::new(SettingField {
                    json_path: Some("restore_on_startup"),
                    pick: |settings_content| settings_content.workspace.restore_on_startup.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.workspace.restore_on_startup = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Restore Unsaved Buffers",
                description: "Bring back changes you had not saved the next time Fly Code starts.",
                field: Box::new(SettingField {
                    json_path: Some("session.restore_unsaved_buffers"),
                    pick: |settings_content| {
                        settings_content
                            .session
                            .as_ref()
                            .and_then(|session| session.restore_unsaved_buffers.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .session
                            .get_or_insert_default()
                            .restore_unsaved_buffers = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "On Last Window Closed",
                description: "Keep running or quit when you close the last window.",
                field: Box::new(SettingField {
                    json_path: Some("on_last_window_closed"),
                    pick: |settings_content| {
                        settings_content.workspace.on_last_window_closed.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.workspace.on_last_window_closed = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Trust All Projects By Default",
                description: "Let every project use all features without asking. Less safe.",
                field: Box::new(SettingField {
                    json_path: Some("session.trust_all_projects"),
                    pick: |settings_content| {
                        settings_content
                            .session
                            .as_ref()
                            .and_then(|session| session.trust_all_worktrees.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .session
                            .get_or_insert_default()
                            .trust_all_worktrees = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Saving"),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER,
                    title: "Auto Save",
                    description: "When to save your changes automatically.",
                    field: Box::new(SettingField {
                        json_path: Some("autosave$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::AutosaveSetting>()[settings_content
                                    .workspace
                                    .autosave
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, _| {
                            let Some(value) = value else {
                                settings_content.workspace.autosave = None;
                                return;
                            };
                            let settings_value = settings_content
                                .workspace
                                .autosave
                                .get_or_insert_with(|| settings::AutosaveSetting::Off);
                            *settings_value = match value {
                                settings::AutosaveSettingDiscriminants::Off => {
                                    settings::AutosaveSetting::Off
                                }
                                settings::AutosaveSettingDiscriminants::AfterDelay => {
                                    let milliseconds = match settings_value {
                                        settings::AutosaveSetting::AfterDelay { milliseconds } => {
                                            *milliseconds
                                        }
                                        _ => settings::DelayMs(1000),
                                    };
                                    settings::AutosaveSetting::AfterDelay { milliseconds }
                                }
                                settings::AutosaveSettingDiscriminants::OnFocusChange => {
                                    settings::AutosaveSetting::OnFocusChange
                                }
                                settings::AutosaveSettingDiscriminants::OnWindowChange => {
                                    settings::AutosaveSetting::OnWindowChange
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(settings_content.workspace.autosave.as_ref()?.discriminant() as usize)
                },
                fields: dynamic_variants::<settings::AutosaveSetting>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::AutosaveSettingDiscriminants::Off => vec![],
                        settings::AutosaveSettingDiscriminants::AfterDelay => vec![SettingItem {
                            files: USER,
                            title: "Delay (milliseconds)",
                            description: "How long to wait after your last change before saving.",
                            field: Box::new(SettingField {
                                json_path: Some("autosave.after_delay.milliseconds"),
                                pick: |settings_content| match settings_content
                                    .workspace
                                    .autosave
                                    .as_ref()
                                {
                                    Some(settings::AutosaveSetting::AfterDelay {
                                        milliseconds,
                                    }) => Some(milliseconds),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        settings_content.workspace.autosave = None;
                                        return;
                                    };
                                    match settings_content.workspace.autosave.as_mut() {
                                        Some(settings::AutosaveSetting::AfterDelay {
                                            milliseconds,
                                        }) => *milliseconds = value,
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                        settings::AutosaveSettingDiscriminants::OnFocusChange => vec![],
                        settings::AutosaveSettingDiscriminants::OnWindowChange => vec![],
                    })
                    .collect(),
            }),
            SettingsPageItem::SectionHeader("Network"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Proxy",
                description: "Proxy server for network requests, if your network needs one.",
                field: Box::new(SettingField {
                    json_path: Some("proxy"),
                    pick: |settings_content| settings_content.proxy.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.proxy = value;
                    },
                }),
                metadata: Some(Box::new(SettingsFieldMetadata {
                    placeholder: Some("socks5h://localhost:10808"),
                })),
                files: USER,
            }),
        ]),
    }
}

fn appearance_page() -> SettingsPage {
    SettingsPage {
        title: "Appearance",
        description: "Colors, icons, fonts and the cursor.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Theme"),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER,
                    title: "Theme",
                    description: "One theme (static), or one each for light and dark (dynamic).",
                    field: Box::new(SettingField {
                        json_path: Some("theme$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::ThemeSelection>()[settings_content
                                    .theme
                                    .theme
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, app: &App| {
                            let Some(value) = value else {
                                settings_content.theme.theme = None;
                                return;
                            };
                            let settings_value =
                                settings_content.theme.theme.get_or_insert_default();
                            *settings_value = match value {
                                settings::ThemeSelectionDiscriminants::Static => {
                                    let name = match settings_value {
                                        settings::ThemeSelection::Static(_) => return,
                                        settings::ThemeSelection::Dynamic { mode, light, dark } => {
                                            match mode {
                                                theme_settings::ThemeAppearanceMode::Light => {
                                                    light.clone()
                                                }
                                                theme_settings::ThemeAppearanceMode::Dark => {
                                                    dark.clone()
                                                }
                                                theme_settings::ThemeAppearanceMode::System => {
                                                    if SystemAppearance::global(app).is_light() {
                                                        light.clone()
                                                    } else {
                                                        dark.clone()
                                                    }
                                                }
                                            }
                                        }
                                    };
                                    settings::ThemeSelection::Static(name)
                                }
                                settings::ThemeSelectionDiscriminants::Dynamic => {
                                    let static_name = match settings_value {
                                        settings::ThemeSelection::Static(theme_name) => {
                                            theme_name.clone()
                                        }
                                        settings::ThemeSelection::Dynamic { .. } => return,
                                    };

                                    settings::ThemeSelection::Dynamic {
                                        mode: settings::ThemeAppearanceMode::System,
                                        light: static_name.clone(),
                                        dark: static_name,
                                    }
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(settings_content.theme.theme.as_ref()?.discriminant() as usize)
                },
                fields: dynamic_variants::<settings::ThemeSelection>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::ThemeSelectionDiscriminants::Static => vec![SettingItem {
                            files: USER,
                            title: "Theme Name",
                            description: "The theme to use.",
                            field: Box::new(SettingField {
                                json_path: Some("theme"),
                                pick: |settings_content| match settings_content.theme.theme.as_ref()
                                {
                                    Some(settings::ThemeSelection::Static(name)) => Some(name),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        return;
                                    };
                                    match settings_content.theme.theme.get_or_insert_default() {
                                        settings::ThemeSelection::Static(theme_name) => {
                                            *theme_name = value
                                        }
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                        settings::ThemeSelectionDiscriminants::Dynamic => vec![
                            SettingItem {
                                files: USER,
                                title: "Mode",
                                description: "Follow the system, or always be light or dark.",
                                field: Box::new(SettingField {
                                    json_path: Some("theme.mode"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .theme
                                        .as_ref()
                                    {
                                        Some(settings::ThemeSelection::Dynamic {
                                            mode, ..
                                        }) => Some(mode),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.theme.get_or_insert_default() {
                                            settings::ThemeSelection::Dynamic { mode, .. } => {
                                                *mode = value
                                            }
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                            SettingItem {
                                files: USER,
                                title: "Light Theme",
                                description: "The theme for light mode.",
                                field: Box::new(SettingField {
                                    json_path: Some("theme.light"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .theme
                                        .as_ref()
                                    {
                                        Some(settings::ThemeSelection::Dynamic {
                                            light, ..
                                        }) => Some(light),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.theme.get_or_insert_default() {
                                            settings::ThemeSelection::Dynamic { light, .. } => {
                                                *light = value
                                            }
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                            SettingItem {
                                files: USER,
                                title: "Dark Theme",
                                description: "The theme for dark mode.",
                                field: Box::new(SettingField {
                                    json_path: Some("theme.dark"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .theme
                                        .as_ref()
                                    {
                                        Some(settings::ThemeSelection::Dynamic {
                                            dark, ..
                                        }) => Some(dark),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.theme.get_or_insert_default() {
                                            settings::ThemeSelection::Dynamic { dark, .. } => {
                                                *dark = value
                                            }
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                        ],
                    })
                    .collect(),
            }),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER,
                    title: "Icon Theme",
                    description: "Icons for files: one set, or one each for light and dark.",
                    field: Box::new(SettingField {
                        json_path: Some("icon_theme$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::IconThemeSelection>()[settings_content
                                    .theme
                                    .icon_theme
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, app| {
                            let Some(value) = value else {
                                settings_content.theme.icon_theme = None;
                                return;
                            };
                            let settings_value =
                                settings_content.theme.icon_theme.get_or_insert_with(|| {
                                    settings::IconThemeSelection::Static(settings::IconThemeName(
                                        theme::default_icon_theme().name.clone().into(),
                                    ))
                                });
                            *settings_value = match value {
                                settings::IconThemeSelectionDiscriminants::Static => {
                                    let name = match settings_value {
                                        settings::IconThemeSelection::Static(_) => return,
                                        settings::IconThemeSelection::Dynamic {
                                            mode,
                                            light,
                                            dark,
                                        } => match mode {
                                            theme_settings::ThemeAppearanceMode::Light => {
                                                light.clone()
                                            }
                                            theme_settings::ThemeAppearanceMode::Dark => {
                                                dark.clone()
                                            }
                                            theme_settings::ThemeAppearanceMode::System => {
                                                if SystemAppearance::global(app).is_light() {
                                                    light.clone()
                                                } else {
                                                    dark.clone()
                                                }
                                            }
                                        },
                                    };
                                    settings::IconThemeSelection::Static(name)
                                }
                                settings::IconThemeSelectionDiscriminants::Dynamic => {
                                    let static_name = match settings_value {
                                        settings::IconThemeSelection::Static(theme_name) => {
                                            theme_name.clone()
                                        }
                                        settings::IconThemeSelection::Dynamic { .. } => return,
                                    };

                                    settings::IconThemeSelection::Dynamic {
                                        mode: settings::ThemeAppearanceMode::System,
                                        light: static_name.clone(),
                                        dark: static_name,
                                    }
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(settings_content.theme.icon_theme.as_ref()?.discriminant() as usize)
                },
                fields: dynamic_variants::<settings::IconThemeSelection>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::IconThemeSelectionDiscriminants::Static => vec![SettingItem {
                            files: USER,
                            title: "Icon Theme Name",
                            description: "The icon theme to use.",
                            field: Box::new(SettingField {
                                json_path: Some("icon_theme$string"),
                                pick: |settings_content| match settings_content
                                    .theme
                                    .icon_theme
                                    .as_ref()
                                {
                                    Some(settings::IconThemeSelection::Static(name)) => Some(name),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        return;
                                    };
                                    match settings_content.theme.icon_theme.as_mut() {
                                        Some(settings::IconThemeSelection::Static(theme_name)) => {
                                            *theme_name = value
                                        }
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                        settings::IconThemeSelectionDiscriminants::Dynamic => vec![
                            SettingItem {
                                files: USER,
                                title: "Mode",
                                description: "Follow the system, or always be light or dark.",
                                field: Box::new(SettingField {
                                    json_path: Some("icon_theme"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .icon_theme
                                        .as_ref()
                                    {
                                        Some(settings::IconThemeSelection::Dynamic {
                                            mode,
                                            ..
                                        }) => Some(mode),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.icon_theme.as_mut() {
                                            Some(settings::IconThemeSelection::Dynamic {
                                                mode,
                                                ..
                                            }) => *mode = value,
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                            SettingItem {
                                files: USER,
                                title: "Light Icon Theme",
                                description: "The icon theme for light mode.",
                                field: Box::new(SettingField {
                                    json_path: Some("icon_theme.light"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .icon_theme
                                        .as_ref()
                                    {
                                        Some(settings::IconThemeSelection::Dynamic {
                                            light,
                                            ..
                                        }) => Some(light),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.icon_theme.as_mut() {
                                            Some(settings::IconThemeSelection::Dynamic {
                                                light,
                                                ..
                                            }) => *light = value,
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                            SettingItem {
                                files: USER,
                                title: "Dark Icon Theme",
                                description: "The icon theme for dark mode.",
                                field: Box::new(SettingField {
                                    json_path: Some("icon_theme.dark"),
                                    pick: |settings_content| match settings_content
                                        .theme
                                        .icon_theme
                                        .as_ref()
                                    {
                                        Some(settings::IconThemeSelection::Dynamic {
                                            dark,
                                            ..
                                        }) => Some(dark),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content.theme.icon_theme.as_mut() {
                                            Some(settings::IconThemeSelection::Dynamic {
                                                dark,
                                                ..
                                            }) => *dark = value,
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                        ],
                    })
                    .collect(),
            }),
            SettingsPageItem::SectionHeader("Fonts"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Editor Font Family",
                description: "The font for code.",
                field: Box::new(SettingField {
                    json_path: Some("buffer_font_family"),
                    pick: |settings_content| settings_content.theme.buffer_font_family.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.theme.buffer_font_family = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Editor Font Size",
                description: "The size of the text in the editor.",
                field: Box::new(SettingField {
                    json_path: Some("buffer_font_size"),
                    pick: |settings_content| settings_content.theme.buffer_font_size.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.theme.buffer_font_size = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER,
                    title: "Editor Line Height",
                    description: "How much space to leave between lines of code.",
                    field: Box::new(SettingField {
                        json_path: Some("buffer_line_height$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::BufferLineHeight>()[settings_content
                                    .theme
                                    .buffer_line_height
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, _| {
                            let Some(value) = value else {
                                settings_content.theme.buffer_line_height = None;
                                return;
                            };
                            let settings_value = settings_content
                                .theme
                                .buffer_line_height
                                .get_or_insert_with(|| settings::BufferLineHeight::default());
                            *settings_value = match value {
                                settings::BufferLineHeightDiscriminants::Comfortable => {
                                    settings::BufferLineHeight::Comfortable
                                }
                                settings::BufferLineHeightDiscriminants::Standard => {
                                    settings::BufferLineHeight::Standard
                                }
                                settings::BufferLineHeightDiscriminants::Custom => {
                                    let custom_value =
                                        theme_settings::buffer_line_height_from_settings(
                                            *settings_value,
                                        )
                                        .value();
                                    settings::BufferLineHeight::Custom(custom_value)
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(
                        settings_content
                            .theme
                            .buffer_line_height
                            .as_ref()?
                            .discriminant() as usize,
                    )
                },
                fields: dynamic_variants::<settings::BufferLineHeight>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::BufferLineHeightDiscriminants::Comfortable => vec![],
                        settings::BufferLineHeightDiscriminants::Standard => vec![],
                        settings::BufferLineHeightDiscriminants::Custom => vec![SettingItem {
                            files: USER,
                            title: "Custom Line Height",
                            description: "A multiple of the font size (at least 1.0).",
                            field: Box::new(SettingField {
                                json_path: Some("buffer_line_height"),
                                pick: |settings_content| match settings_content
                                    .theme
                                    .buffer_line_height
                                    .as_ref()
                                {
                                    Some(settings::BufferLineHeight::Custom(value)) => Some(value),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        return;
                                    };
                                    match settings_content.theme.buffer_line_height.as_mut() {
                                        Some(settings::BufferLineHeight::Custom(line_height)) => {
                                            *line_height = f32::max(value, 1.0)
                                        }
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                    })
                    .collect(),
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "UI Font Family",
                description: "The font for menus, panels and tabs.",
                field: Box::new(SettingField {
                    json_path: Some("ui_font_family"),
                    pick: |settings_content| settings_content.theme.ui_font_family.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.theme.ui_font_family = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "UI Font Size",
                description: "The size of the text in menus, panels and tabs.",
                field: Box::new(SettingField {
                    json_path: Some("ui_font_size"),
                    pick: |settings_content| settings_content.theme.ui_font_size.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.theme.ui_font_size = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Cursor & Motion"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Cursor Shape",
                description: "The shape of the text cursor in the editor.",
                field: Box::new(SettingField {
                    json_path: Some("cursor_shape"),
                    pick: |settings_content| settings_content.editor.cursor_shape.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.cursor_shape = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Cursor Blink",
                description: "Make the text cursor in the editor blink.",
                field: Box::new(SettingField {
                    json_path: Some("cursor_blink"),
                    pick: |settings_content| settings_content.editor.cursor_blink.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.cursor_blink = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Reduce Motion",
                description: "Show fewer animations, such as loading spinners.",
                field: Box::new(SettingField {
                    json_path: Some("reduce_motion"),
                    pick: |settings_content| settings_content.reduce_motion.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.reduce_motion = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]),
    }
}

fn editor_page() -> SettingsPage {
    SettingsPage {
        title: "Editor",
        description: "How code looks and behaves while you edit it.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Text & Formatting"),
            tab_size_item(),
            hard_tabs_item(),
            soft_wrap_item(),
            format_on_save_item(),
            show_whitespaces_item(),
            remove_trailing_whitespace_item(),
            SettingsPageItem::SectionHeader("Display"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Line Numbers",
                description: "Show line numbers to the left of the code.",
                field: Box::new(SettingField {
                    json_path: Some("gutter.line_numbers"),
                    pick: |settings_content| {
                        settings_content
                            .editor
                            .gutter
                            .as_ref()
                            .and_then(|gutter| gutter.line_numbers.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .editor
                            .gutter
                            .get_or_insert_default()
                            .line_numbers = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Relative Line Numbers",
                description: "Count lines from the cursor. Wrapped also counts wrapped lines.",
                field: Box::new(SettingField {
                    json_path: Some("relative_line_numbers"),
                    pick: |settings_content| settings_content.editor.relative_line_numbers.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.relative_line_numbers = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Current Line Highlight",
                description: "Which part of the line with the cursor to highlight.",
                field: Box::new(SettingField {
                    json_path: Some("current_line_highlight"),
                    pick: |settings_content| {
                        settings_content.editor.current_line_highlight.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.editor.current_line_highlight = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Indent Guides",
                description: "Draw vertical lines that show how deep code is indented.",
                field: Box::new(SettingField {
                    json_path: Some("indent_guides.enabled"),
                    pick: |settings_content| {
                        language_settings_field(settings_content, |language| {
                            language
                                .indent_guides
                                .as_ref()
                                .and_then(|indent_guides| indent_guides.enabled.as_ref())
                        })
                    },
                    write: |settings_content, value, _| {
                        language_settings_field_mut(settings_content, value, |language, value| {
                            language.indent_guides.get_or_insert_default().enabled = value;
                        })
                    },
                }),
                metadata: None,
                files: USER | PROJECT,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Sticky Scroll",
                description: "Keep the function or class you are in visible at the top.",
                field: Box::new(SettingField {
                    json_path: Some("sticky_scroll.enabled"),
                    pick: |settings_content| {
                        settings_content
                            .editor
                            .sticky_scroll
                            .as_ref()
                            .and_then(|sticky_scroll| sticky_scroll.enabled.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .editor
                            .sticky_scroll
                            .get_or_insert_default()
                            .enabled = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Minimap",
                description: "When to show a small overview of the file next to the code.",
                field: Box::new(SettingField {
                    json_path: Some("minimap.show"),
                    pick: |settings_content| {
                        settings_content.editor.minimap.as_ref()?.show.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.editor.minimap.get_or_insert_default().show = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Scrollbar",
                description: "When to show the scrollbar in the editor.",
                field: Box::new(SettingField {
                    json_path: Some("scrollbar"),
                    pick: |settings_content| {
                        settings_content.editor.scrollbar.as_ref()?.show.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .editor
                            .scrollbar
                            .get_or_insert_default()
                            .show = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Scroll Beyond Last Line",
                description: "How far you can scroll past the end of a file.",
                field: Box::new(SettingField {
                    json_path: Some("scroll_beyond_last_line"),
                    pick: |settings_content| {
                        settings_content.editor.scroll_beyond_last_line.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.editor.scroll_beyond_last_line = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Breadcrumbs",
                description: "Show the file path and the current symbol above the code.",
                field: Box::new(SettingField {
                    json_path: Some("toolbar.breadcrumbs"),
                    pick: |settings_content| {
                        settings_content
                            .editor
                            .toolbar
                            .as_ref()?
                            .breadcrumbs
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .editor
                            .toolbar
                            .get_or_insert_default()
                            .breadcrumbs = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Typing & Hints"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Completions On Input",
                description: "Suggest completions while you type.",
                field: Box::new(SettingField {
                    json_path: Some("show_completions_on_input"),
                    pick: |settings_content| {
                        language_settings_field(settings_content, |language| {
                            language.show_completions_on_input.as_ref()
                        })
                    },
                    write: |settings_content, value, _| {
                        language_settings_field_mut(settings_content, value, |language, value| {
                            language.show_completions_on_input = value;
                        })
                    },
                }),
                metadata: None,
                files: USER | PROJECT,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Hover Popover",
                description: "Show types and documentation when you point at code.",
                field: Box::new(SettingField {
                    json_path: Some("hover_popover_enabled"),
                    pick: |settings_content| settings_content.editor.hover_popover_enabled.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.hover_popover_enabled = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            inlay_hints_item(),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Multi Cursor Modifier",
                description: "The key to hold while you click to add another cursor.",
                field: Box::new(SettingField {
                    json_path: Some("multi_cursor_modifier"),
                    pick: |settings_content| settings_content.editor.multi_cursor_modifier.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.multi_cursor_modifier = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]),
    }
}

fn files_and_search_page() -> SettingsPage {
    SettingsPage {
        title: "Files & Search",
        description: "Opening files, the project panel and search.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Files"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Preview Tabs",
                description: "Reuse one tab for files you only look at.",
                field: Box::new(SettingField {
                    json_path: Some("preview_tabs.enabled"),
                    pick: |settings_content| {
                        settings_content.preview_tabs.as_ref()?.enabled.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .preview_tabs
                            .get_or_insert_default()
                            .enabled = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Close On File Delete",
                description: "Close the tab of a file that was deleted.",
                field: Box::new(SettingField {
                    json_path: Some("close_on_file_delete"),
                    pick: |settings_content| {
                        settings_content.workspace.close_on_file_delete.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.workspace.close_on_file_delete = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "File Scan Exclusions",
                description: "Files and folders to leave out of the project panel and search.",
                field: Box::new(
                    SettingField {
                        json_path: Some("file_scan_exclusions"),
                        pick: |settings_content| {
                            settings_content
                                .project
                                .worktree
                                .file_scan_exclusions
                                .as_ref()
                        },
                        write: |settings_content, value, _| {
                            settings_content.project.worktree.file_scan_exclusions = value;
                        },
                    }
                    .unimplemented(),
                ),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Project Panel"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Auto Reveal Entries",
                description: "Select the current file in the project panel when you switch tabs.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.auto_reveal_entries"),
                    pick: |settings_content| {
                        settings_content
                            .project_panel
                            .as_ref()?
                            .auto_reveal_entries
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .auto_reveal_entries = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Hide Git Ignored Files",
                description: "Hide files and folders that Git ignores.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.hide_gitignore"),
                    pick: |settings_content| {
                        settings_content
                            .project_panel
                            .as_ref()?
                            .hide_gitignore
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .hide_gitignore = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Hide Hidden Files",
                description: "Hide hidden files, such as those whose name starts with a dot.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.hide_hidden"),
                    pick: |settings_content| {
                        settings_content
                            .project_panel
                            .as_ref()?
                            .hide_hidden
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .hide_hidden = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Sort Mode",
                description: "Show folders first, files first, or both mixed together.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.sort_mode"),
                    pick: |settings_content| {
                        settings_content.project_panel.as_ref()?.sort_mode.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .sort_mode = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Git Status",
                description: "Show which files are new or changed in Git.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.git_status"),
                    pick: |settings_content| {
                        settings_content.project_panel.as_ref()?.git_status.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .git_status = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Diagnostics",
                description: "Mark files that contain errors, or errors and warnings.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.show_diagnostics"),
                    pick: |settings_content| {
                        settings_content
                            .project_panel
                            .as_ref()?
                            .show_diagnostics
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .show_diagnostics = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Auto Fold Directories",
                description: "Show nested folders on one line when each holds only the next.",
                field: Box::new(SettingField {
                    json_path: Some("project_panel.auto_fold_dirs"),
                    pick: |settings_content| {
                        settings_content
                            .project_panel
                            .as_ref()?
                            .auto_fold_dirs
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .project_panel
                            .get_or_insert_default()
                            .auto_fold_dirs = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Search"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Use Smartcase Search",
                description: "Match case only when the search text contains a capital letter.",
                field: Box::new(SettingField {
                    json_path: Some("use_smartcase_search"),
                    pick: |settings_content| settings_content.editor.use_smartcase_search.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.use_smartcase_search = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Include Ignored Files",
                description: "Also search files that Git ignores.",
                field: Box::new(SettingField {
                    json_path: Some("search.include_ignored"),
                    pick: |settings_content| {
                        settings_content
                            .editor
                            .search
                            .as_ref()?
                            .include_ignored
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .editor
                            .search
                            .get_or_insert_default()
                            .include_ignored = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]),
    }
}

fn languages_page(cx: &App) -> SettingsPage {
    let all_languages = [
        SettingsPageItem::SectionHeader("All Languages"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "File Type Associations",
            description: "Choose the language for certain file names and extensions.",
            field: Box::new(
                SettingField {
                    json_path: Some("file_type_associations"),
                    pick: |settings_content| {
                        settings_content.project.all_languages.file_types.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content.project.all_languages.file_types = value;
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER | PROJECT,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Diagnostics Max Severity",
            description: "Which problems to mark in the editor. Warning includes errors.",
            field: Box::new(SettingField {
                json_path: Some("diagnostics_max_severity"),
                pick: |settings_content| settings_content.editor.diagnostics_max_severity.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.diagnostics_max_severity = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Inline Diagnostics",
            description: "Show the message of a problem at the end of its line.",
            field: Box::new(SettingField {
                json_path: Some("diagnostics.inline.enabled"),
                pick: |settings_content| {
                    settings_content
                        .diagnostics
                        .as_ref()?
                        .inline
                        .as_ref()?
                        .enabled
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .diagnostics
                        .get_or_insert_default()
                        .inline
                        .get_or_insert_default()
                        .enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SectionHeader("Per Language"),
    ];

    let per_language = all_language_names(cx).into_iter().map(|language_name| {
        let link = format!("languages.{language_name}");
        SettingsPageItem::SubPageLink(SubPageLink {
            title: language_name,
            r#type: crate::SubPageType::Language,
            description: None,
            search_aliases: &[],
            json_path: Some(link.leak()),
            files: USER | PROJECT,
            render: |this, scroll_handle, window, cx| {
                this.render_sub_page_items(
                    language_settings_data().iter().enumerate(),
                    scroll_handle,
                    window,
                    cx,
                )
                .into_any_element()
            },
        })
    });

    SettingsPage {
        title: "Languages",
        description: "Problems, file types and the settings of each language.",
        items: all_languages.into_iter().chain(per_language).collect(),
    }
}

/// The settings on the page of a single language.
fn language_settings_data() -> Box<[SettingsPageItem]> {
    Box::new([
        SettingsPageItem::SectionHeader("Indentation & Wrapping"),
        tab_size_item(),
        hard_tabs_item(),
        soft_wrap_item(),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Preferred Line Length",
            description: "The column where lines wrap when Soft Wrap is Bounded.",
            field: Box::new(SettingField {
                json_path: Some("preferred_line_length"),
                pick: |settings_content| {
                    language_settings_field(settings_content, |language| {
                        language.preferred_line_length.as_ref()
                    })
                },
                write: |settings_content, value, _| {
                    language_settings_field_mut(settings_content, value, |language, value| {
                        language.preferred_line_length = value;
                    })
                },
            }),
            metadata: None,
            files: USER | PROJECT,
        }),
        SettingsPageItem::SectionHeader("Formatting"),
        format_on_save_item(),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Formatter",
            description: "The tool that formats the code.",
            field: Box::new(
                SettingField {
                    json_path: Some("formatter"),
                    pick: |settings_content| {
                        language_settings_field(settings_content, |language| {
                            language.formatter.as_ref()
                        })
                    },
                    write: |settings_content, value, _| {
                        language_settings_field_mut(settings_content, value, |language, value| {
                            language.formatter = value;
                        })
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER | PROJECT,
        }),
        show_whitespaces_item(),
        remove_trailing_whitespace_item(),
        SettingsPageItem::SectionHeader("Language Tools"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Language Servers",
            description: "The tools that provide completions, errors and navigation.",
            field: Box::new(
                SettingField {
                    json_path: Some("language_servers"),
                    pick: |settings_content| {
                        language_settings_field(settings_content, |language| {
                            language.language_servers.as_ref()
                        })
                    },
                    write: |settings_content, value, _| {
                        language_settings_field_mut(settings_content, value, |language, value| {
                            language.language_servers = value;
                        })
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER | PROJECT,
        }),
        inlay_hints_item(),
    ])
}

fn terminal_page() -> SettingsPage {
    SettingsPage {
        title: "Terminal",
        description: "The terminal inside Fly Code.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Shell"),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER | PROJECT,
                    title: "Shell",
                    description: "The program that runs when you open a terminal.",
                    field: Box::new(SettingField {
                        json_path: Some("terminal.shell$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::Shell>()[settings_content
                                    .terminal
                                    .as_ref()?
                                    .project
                                    .shell
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, _| {
                            let Some(value) = value else {
                                if let Some(terminal) = settings_content.terminal.as_mut() {
                                    terminal.project.shell = None;
                                }
                                return;
                            };
                            let settings_value = settings_content
                                .terminal
                                .get_or_insert_default()
                                .project
                                .shell
                                .get_or_insert_with(|| settings::Shell::default());
                            let default_shell = if cfg!(target_os = "windows") {
                                "powershell.exe"
                            } else {
                                "sh"
                            };
                            *settings_value = match value {
                                settings::ShellDiscriminants::System => settings::Shell::System,
                                settings::ShellDiscriminants::Program => {
                                    let program = match settings_value {
                                        settings::Shell::Program(program) => program.clone(),
                                        settings::Shell::WithArguments { program, .. } => {
                                            program.clone()
                                        }
                                        _ => String::from(default_shell),
                                    };
                                    settings::Shell::Program(program)
                                }
                                settings::ShellDiscriminants::WithArguments => {
                                    let (program, args, title_override) = match settings_value {
                                        settings::Shell::Program(program) => {
                                            (program.clone(), vec![], None)
                                        }
                                        settings::Shell::WithArguments {
                                            program,
                                            args,
                                            title_override,
                                        } => {
                                            (program.clone(), args.clone(), title_override.clone())
                                        }
                                        _ => (String::from(default_shell), vec![], None),
                                    };
                                    settings::Shell::WithArguments {
                                        program,
                                        args,
                                        title_override,
                                    }
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(
                        settings_content
                            .terminal
                            .as_ref()?
                            .project
                            .shell
                            .as_ref()?
                            .discriminant() as usize,
                    )
                },
                fields: dynamic_variants::<settings::Shell>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::ShellDiscriminants::System => vec![],
                        settings::ShellDiscriminants::Program => vec![SettingItem {
                            files: USER | PROJECT,
                            title: "Program",
                            description: "The name or path of the shell.",
                            field: Box::new(SettingField {
                                json_path: Some("terminal.shell"),
                                pick: |settings_content| match settings_content
                                    .terminal
                                    .as_ref()?
                                    .project
                                    .shell
                                    .as_ref()
                                {
                                    Some(settings::Shell::Program(program)) => Some(program),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        return;
                                    };
                                    match settings_content
                                        .terminal
                                        .get_or_insert_default()
                                        .project
                                        .shell
                                        .as_mut()
                                    {
                                        Some(settings::Shell::Program(program)) => *program = value,
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                        settings::ShellDiscriminants::WithArguments => vec![
                            SettingItem {
                                files: USER | PROJECT,
                                title: "Program",
                                description: "The name or path of the shell.",
                                field: Box::new(SettingField {
                                    json_path: Some("terminal.shell.program"),
                                    pick: |settings_content| match settings_content
                                        .terminal
                                        .as_ref()?
                                        .project
                                        .shell
                                        .as_ref()
                                    {
                                        Some(settings::Shell::WithArguments {
                                            program, ..
                                        }) => Some(program),
                                        _ => None,
                                    },
                                    write: |settings_content, value, _| {
                                        let Some(value) = value else {
                                            return;
                                        };
                                        match settings_content
                                            .terminal
                                            .get_or_insert_default()
                                            .project
                                            .shell
                                            .as_mut()
                                        {
                                            Some(settings::Shell::WithArguments {
                                                program,
                                                ..
                                            }) => *program = value,
                                            _ => return,
                                        }
                                    },
                                }),
                                metadata: None,
                            },
                            SettingItem {
                                files: USER | PROJECT,
                                title: "Arguments",
                                description: "The arguments to start the shell with.",
                                field: Box::new(
                                    SettingField {
                                        json_path: Some("terminal.shell.args"),
                                        pick: |settings_content| match settings_content
                                            .terminal
                                            .as_ref()?
                                            .project
                                            .shell
                                            .as_ref()
                                        {
                                            Some(settings::Shell::WithArguments {
                                                args, ..
                                            }) => Some(args),
                                            _ => None,
                                        },
                                        write: |settings_content, value, _| {
                                            let Some(value) = value else {
                                                return;
                                            };
                                            match settings_content
                                                .terminal
                                                .get_or_insert_default()
                                                .project
                                                .shell
                                                .as_mut()
                                            {
                                                Some(settings::Shell::WithArguments {
                                                    args,
                                                    ..
                                                }) => *args = value,
                                                _ => return,
                                            }
                                        },
                                    }
                                    .unimplemented(),
                                ),
                                metadata: None,
                            },
                        ],
                    })
                    .collect(),
            }),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER | PROJECT,
                    title: "Working Directory",
                    description: "The folder a new terminal starts in.",
                    field: Box::new(SettingField {
                        json_path: Some("terminal.working_directory$"),
                        pick: |settings_content| {
                            Some(
                                &dynamic_variants::<settings::WorkingDirectory>()[settings_content
                                    .terminal
                                    .as_ref()?
                                    .project
                                    .working_directory
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                            )
                        },
                        write: |settings_content, value, _| {
                            let Some(value) = value else {
                                if let Some(terminal) = settings_content.terminal.as_mut() {
                                    terminal.project.working_directory = None;
                                }
                                return;
                            };
                            let settings_value = settings_content
                                .terminal
                                .get_or_insert_default()
                                .project
                                .working_directory
                                .get_or_insert_with(|| {
                                    settings::WorkingDirectory::CurrentProjectDirectory
                                });
                            *settings_value = match value {
                                settings::WorkingDirectoryDiscriminants::CurrentFileDirectory => {
                                    settings::WorkingDirectory::CurrentFileDirectory
                                },
                                settings::WorkingDirectoryDiscriminants::CurrentProjectDirectory => {
                                    settings::WorkingDirectory::CurrentProjectDirectory
                                }
                                settings::WorkingDirectoryDiscriminants::FirstProjectDirectory => {
                                    settings::WorkingDirectory::FirstProjectDirectory
                                }
                                settings::WorkingDirectoryDiscriminants::AlwaysHome => {
                                    settings::WorkingDirectory::AlwaysHome
                                }
                                settings::WorkingDirectoryDiscriminants::Always => {
                                    let directory = match settings_value {
                                        settings::WorkingDirectory::Always { .. } => return,
                                        _ => String::new(),
                                    };
                                    settings::WorkingDirectory::Always { directory }
                                }
                            };
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(
                        settings_content
                            .terminal
                            .as_ref()?
                            .project
                            .working_directory
                            .as_ref()?
                            .discriminant() as usize,
                    )
                },
                fields: dynamic_variants::<settings::WorkingDirectory>()
                    .into_iter()
                    .map(|variant| match variant {
                        settings::WorkingDirectoryDiscriminants::CurrentFileDirectory => vec![],
                        settings::WorkingDirectoryDiscriminants::CurrentProjectDirectory => vec![],
                        settings::WorkingDirectoryDiscriminants::FirstProjectDirectory => vec![],
                        settings::WorkingDirectoryDiscriminants::AlwaysHome => vec![],
                        settings::WorkingDirectoryDiscriminants::Always => vec![SettingItem {
                            files: USER | PROJECT,
                            title: "Directory",
                            description: "The path of the folder. ~ and $VARIABLES work.",
                            field: Box::new(SettingField {
                                json_path: Some("terminal.working_directory.always"),
                                pick: |settings_content| match settings_content
                                    .terminal
                                    .as_ref()?
                                    .project
                                    .working_directory
                                    .as_ref()
                                {
                                    Some(settings::WorkingDirectory::Always { directory }) => {
                                        Some(directory)
                                    }
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let value = value.unwrap_or_default();
                                    match settings_content
                                        .terminal
                                        .get_or_insert_default()
                                        .project
                                        .working_directory
                                        .as_mut()
                                    {
                                        Some(settings::WorkingDirectory::Always { directory }) => {
                                            *directory = value
                                        }
                                        _ => return,
                                    }
                                },
                            }),
                            metadata: None,
                        }],
                    })
                    .collect(),
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Environment Variables",
                description: "Extra environment variables for the terminal.",
                field: Box::new(
                    SettingField {
                        json_path: Some("terminal.env"),
                        pick: |settings_content| {
                            settings_content.terminal.as_ref()?.project.env.as_ref()
                        },
                        write: |settings_content, value, _| {
                            settings_content
                                .terminal
                                .get_or_insert_default()
                                .project
                                .env = value;
                        },
                    }
                    .unimplemented(),
                ),
                metadata: None,
                files: USER | PROJECT,
            }),
            SettingsPageItem::SectionHeader("Display"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Font Family",
                description: "The font for the terminal. The editor font if you set none.",
                field: Box::new(SettingField {
                    json_path: Some("terminal.font_family"),
                    pick: |settings_content| {
                        settings_content
                            .terminal
                            .as_ref()
                            .and_then(|terminal| terminal.font_family.as_ref())
                            .or(settings_content.theme.buffer_font_family.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .font_family = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Font Size",
                description: "The text size in the terminal. The editor size if you set none.",
                field: Box::new(SettingField {
                    json_path: Some("terminal.font_size"),
                    pick: |settings_content| {
                        settings_content
                            .terminal
                            .as_ref()
                            .and_then(|terminal| terminal.font_size.as_ref())
                            .or(settings_content.theme.buffer_font_size.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content.terminal.get_or_insert_default().font_size = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Cursor Shape",
                description: "The shape of the cursor in the terminal.",
                field: Box::new(SettingField {
                    json_path: Some("terminal.cursor_shape"),
                    pick: |settings_content| {
                        settings_content.terminal.as_ref()?.cursor_shape.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .cursor_shape = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SectionHeader("Behavior"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Copy On Select",
                description: "Copy text to the clipboard as soon as you select it.",
                field: Box::new(SettingField {
                    json_path: Some("terminal.copy_on_select"),
                    pick: |settings_content| {
                        settings_content.terminal.as_ref()?.copy_on_select.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .copy_on_select = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Option As Meta",
                description: "Let the Option key act as the Meta key in the terminal.",
                field: Box::new(SettingField {
                    json_path: Some("terminal.option_as_meta"),
                    pick: |settings_content| {
                        settings_content.terminal.as_ref()?.option_as_meta.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .option_as_meta = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Max Scroll History Lines",
                description: "How many lines of output to keep (0 to 100,000).",
                field: Box::new(SettingField {
                    json_path: Some("terminal.max_scroll_history_lines"),
                    pick: |settings_content| {
                        settings_content
                            .terminal
                            .as_ref()?
                            .max_scroll_history_lines
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .max_scroll_history_lines = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]),
    }
}

fn git_page() -> SettingsPage {
    SettingsPage {
        title: "Git",
        description: "Fetching, changed lines and history.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Repository"),
            SettingsPageItem::SettingItem(SettingItem {
                files: USER,
                title: "Disable Git Integration",
                description: "Turn off all Git features.",
                field: Box::new(SettingField::<bool> {
                    json_path: Some("git.disable_git"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .enabled
                            .as_ref()?
                            .disable_git
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .enabled
                            .get_or_insert_default()
                            .disable_git = value;
                    },
                }),
                metadata: None,
            }),
            SettingsPageItem::DynamicItem(DynamicItem {
                discriminant: SettingItem {
                    files: USER,
                    title: "Auto Fetch",
                    description: "Look for new commits on the remote now and then.",
                    field: Box::new(SettingField::<bool> {
                        json_path: Some("git.auto_fetch.enabled"),
                        pick: |settings_content| {
                            settings_content
                                .git
                                .as_ref()?
                                .auto_fetch
                                .as_ref()?
                                .enabled
                                .as_ref()
                        },
                        write: |settings_content, value, _| {
                            settings_content
                                .git
                                .get_or_insert_default()
                                .auto_fetch
                                .get_or_insert_default()
                                .enabled = value;
                        },
                    }),
                    metadata: None,
                },
                pick_discriminant: |settings_content| {
                    Some(
                        *settings_content
                            .git
                            .as_ref()?
                            .auto_fetch
                            .as_ref()?
                            .enabled
                            .as_ref()? as usize,
                    )
                },
                fields: vec![
                    vec![],
                    vec![SettingItem {
                        files: USER,
                        title: "Auto Fetch Interval",
                        description: "Seconds between two fetches (at least 15).",
                        field: Box::new(SettingField::<u64> {
                            json_path: Some("git.auto_fetch.interval_secs"),
                            pick: |settings_content| {
                                settings_content
                                    .git
                                    .as_ref()?
                                    .auto_fetch
                                    .as_ref()?
                                    .interval_secs
                                    .as_ref()
                            },
                            write: |settings_content, value, _| {
                                settings_content
                                    .git
                                    .get_or_insert_default()
                                    .auto_fetch
                                    .get_or_insert_default()
                                    .interval_secs = value;
                            },
                        }),
                        metadata: None,
                    }],
                ],
            }),
            SettingsPageItem::SectionHeader("Changes & History"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Diff View Style",
                description: "Show changes side by side (split) or in one column (unified).",
                field: Box::new(SettingField {
                    json_path: Some("diff_view_style"),
                    pick: |settings_content| settings_content.editor.diff_view_style.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.editor.diff_view_style = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Git Gutter",
                description: "Mark changed lines next to the line numbers.",
                field: Box::new(SettingField {
                    json_path: Some("git.git_gutter"),
                    pick: |settings_content| settings_content.git.as_ref()?.git_gutter.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.git.get_or_insert_default().git_gutter = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Inline Blame",
                description: "Show who last changed the current line, and when.",
                field: Box::new(SettingField {
                    json_path: Some("git.inline_blame.enabled"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .inline_blame
                            .as_ref()?
                            .enabled
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .inline_blame
                            .get_or_insert_default()
                            .enabled = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Date Format",
                description: "How to write dates: locale, iso, or a pattern such as %Y-%m-%d.",
                field: Box::new(SettingField {
                    json_path: Some("git.date_format"),
                    pick: |content| content.git.as_ref()?.date_format.as_ref(),
                    write: |content, value, _| {
                        content.git.get_or_insert_default().date_format = value
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]),
    }
}

fn keymap_page() -> SettingsPage {
    SettingsPage {
        title: "Keymap",
        description: "See and change keyboard shortcuts.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Keybindings"),
            SettingsPageItem::ActionLink(ActionLink {
                title: "Edit Keybindings".into(),
                description: Some("Customize keybindings in the keymap editor.".into()),
                button_text: "Open Keymap".into(),
                on_click: Arc::new(|settings_window, window, cx| {
                    let Some(original_window) = settings_window.original_window else {
                        return;
                    };
                    original_window
                        .update(cx, |_workspace, original_window, cx| {
                            original_window
                                .dispatch_action(flycode_actions::OpenKeymap.boxed_clone(), cx);
                            original_window.activate_window();
                        })
                        .ok();
                    window.remove_window();
                }),
                files: USER,
            }),
        ]),
    }
}

fn agents_page() -> SettingsPage {
    SettingsPage {
        title: "Agents",
        description: "Connect AI agents and MCP servers.",
        items: Box::new([
            SettingsPageItem::SectionHeader("Agent Client Protocol"),
            SettingsPageItem::SubPageLink(SubPageLink {
                title: "External Agents".into(),
                r#type: Default::default(),
                json_path: Some("agent_servers"),
                description: Some(
                    "View, add, and remove agents connected through the Agent Client Protocol."
                        .into(),
                ),
                search_aliases: &[
                    "acp",
                    "agent client protocol",
                    "amp",
                    "claude agent",
                    "claude code",
                    "codex",
                    "copilot cli",
                    "cursor",
                    "external agent",
                    "factory droid",
                    "github copilot",
                    "grok build",
                    "junie",
                    "opencode",
                ],
                files: USER,
                render: render_external_agents_page,
            }),
            SettingsPageItem::SubPageLink(SubPageLink {
                title: "MCP Servers".into(),
                r#type: Default::default(),
                json_path: Some("context_servers"),
                description: Some(
                    "View, add, configure, and remove Model Context Protocol servers.".into(),
                ),
                search_aliases: &["context server", "mcp", "model context protocol"],
                files: USER,
                render: render_mcp_servers_page,
            }),
        ]),
    }
}

fn language_settings_field<T>(
    settings_content: &SettingsContent,
    get_language_setting_field: fn(&LanguageSettingsContent) -> Option<&T>,
) -> Option<&T> {
    let all_languages = &settings_content.project.all_languages;

    active_language()
        .and_then(|current_language_name| {
            all_languages
                .languages
                .0
                .get(current_language_name.as_ref())
        })
        .and_then(get_language_setting_field)
        .or_else(|| get_language_setting_field(&all_languages.defaults))
}

fn language_settings_field_mut<T>(
    settings_content: &mut SettingsContent,
    value: Option<T>,
    write: fn(&mut LanguageSettingsContent, Option<T>),
) {
    let all_languages = &mut settings_content.project.all_languages;
    let language_content = if let Some(current_language) = active_language() {
        all_languages
            .languages
            .0
            .entry(current_language.to_string())
            .or_default()
    } else {
        &mut all_languages.defaults
    };
    write(language_content, value);
}

fn tab_size_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Tab Size",
        description: "How many columns wide a tab is.",
        field: Box::new(SettingField {
            json_path: Some("tab_size"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| language.tab_size.as_ref())
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.tab_size = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn hard_tabs_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Hard Tabs",
        description: "Indent with tab characters instead of spaces.",
        field: Box::new(SettingField {
            json_path: Some("hard_tabs"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| language.hard_tabs.as_ref())
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.hard_tabs = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn soft_wrap_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Soft Wrap",
        description: "Where to wrap long lines on screen. The file itself does not change.",
        field: Box::new(SettingField {
            json_path: Some("soft_wrap"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| language.soft_wrap.as_ref())
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.soft_wrap = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn format_on_save_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Format On Save",
        description: "Tidy up the code when you save: all of it, or only the lines you changed.",
        field: Box::new(SettingField {
            json_path: Some("format_on_save"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| {
                    language.format_on_save.as_ref()
                })
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.format_on_save = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn show_whitespaces_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Show Whitespaces",
        description: "Where to draw spaces and tabs as visible marks.",
        field: Box::new(SettingField {
            json_path: Some("show_whitespaces"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| {
                    language.show_whitespaces.as_ref()
                })
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.show_whitespaces = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn remove_trailing_whitespace_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Remove Trailing Whitespace On Save",
        description: "Delete spaces at the end of lines when you save.",
        field: Box::new(SettingField {
            json_path: Some("remove_trailing_whitespace_on_save"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| {
                    language.remove_trailing_whitespace_on_save.as_ref()
                })
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.remove_trailing_whitespace_on_save = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn inlay_hints_item() -> SettingsPageItem {
    SettingsPageItem::SettingItem(SettingItem {
        title: "Inlay Hints",
        description: "Show types and parameter names between the code.",
        field: Box::new(SettingField {
            json_path: Some("inlay_hints.enabled"),
            pick: |settings_content| {
                language_settings_field(settings_content, |language| {
                    language.inlay_hints.as_ref()?.enabled.as_ref()
                })
            },
            write: |settings_content, value, _| {
                language_settings_field_mut(settings_content, value, |language, value| {
                    language.inlay_hints.get_or_insert_default().enabled = value;
                })
            },
        }),
        metadata: None,
        files: USER | PROJECT,
    })
}

fn dynamic_variants<T>() -> &'static [T::Discriminant]
where
    T: strum::IntoDiscriminant,
    T::Discriminant: strum::VariantArray,
{
    <<T as strum::IntoDiscriminant>::Discriminant as strum::VariantArray>::VARIANTS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnySettingField, SettingFieldRenderer, SettingsUiFile, init_renderers};
    use std::{any::TypeId, collections::HashSet};
    use workspace::AppState;

    fn init(cx: &mut App) -> Vec<SettingsPage> {
        let app_state = AppState::test(cx);
        AppState::set_global(app_state, cx);
        settings_data(cx)
    }

    /// The rows of a page or sub page, without the fields nested in them.
    fn rows(items: &[SettingsPageItem]) -> impl Iterator<Item = &SettingItem> {
        items.iter().filter_map(|item| match item {
            SettingsPageItem::SettingItem(item) => Some(item),
            SettingsPageItem::DynamicItem(item) => Some(&item.discriminant),
            SettingsPageItem::SectionHeader(_)
            | SettingsPageItem::SubPageLink(_)
            | SettingsPageItem::ActionLink(_) => None,
        })
    }

    fn nested_fields(items: &[SettingsPageItem]) -> impl Iterator<Item = &SettingItem> {
        items.iter().flat_map(|item| match item {
            SettingsPageItem::DynamicItem(item) => item.fields.iter().flatten().collect(),
            _ => Vec::new(),
        })
    }

    fn texts(items: &[SettingsPageItem]) -> Vec<String> {
        let mut texts = Vec::new();
        for item in rows(items).chain(nested_fields(items)) {
            assert!(!item.description.is_empty(), "{} says nothing", item.title);
            texts.extend([item.title.to_string(), item.description.to_string()]);
            if let Some(placeholder) = item.metadata.as_ref().and_then(|data| data.placeholder) {
                texts.push(placeholder.to_string());
            }
        }
        for item in items {
            match item {
                SettingsPageItem::SectionHeader(header) => texts.push(header.to_string()),
                SettingsPageItem::SubPageLink(link) => {
                    texts.push(link.title.to_string());
                    texts.extend(link.description.as_ref().map(ToString::to_string));
                }
                SettingsPageItem::ActionLink(link) => {
                    texts.extend([link.title.to_string(), link.button_text.to_string()]);
                    texts.extend(link.description.as_ref().map(ToString::to_string));
                }
                SettingsPageItem::SettingItem(_) | SettingsPageItem::DynamicItem(_) => {}
            }
        }
        texts
    }

    #[gpui::test]
    fn pages_are_complete_and_in_order(cx: &mut App) {
        let pages = init(cx);
        assert_eq!(
            pages.iter().map(|page| page.title).collect::<Vec<_>>(),
            [
                "General",
                "Appearance",
                "Editor",
                "Files & Search",
                "Languages",
                "Terminal",
                "Git",
                "Keymap",
                "Agents",
            ]
        );
        for page in &pages {
            assert!(!page.description.is_empty());
            assert!(
                matches!(page.items[0], SettingsPageItem::SectionHeader(_)),
                "{} must start with a section header",
                page.title
            );
        }
        assert!(
            pages[4]
                .items
                .iter()
                .any(|item| matches!(item, SettingsPageItem::SubPageLink(_))),
            "each language has a page of its own"
        );
    }

    #[gpui::test]
    fn no_text_names_zed(cx: &mut App) {
        let pages = init(cx);
        let mut all_texts = texts(&language_settings_data());
        all_texts.extend(texts(&[crate::pages::mcp_server_timeout_item()]));
        for page in &pages {
            all_texts.extend([page.title.to_string(), page.description.to_string()]);
            all_texts.extend(texts(&page.items));
        }
        for text in all_texts {
            assert!(!text.contains("Zed"), "{text:?} names Zed");
        }
    }

    #[gpui::test]
    fn every_setting_can_be_shown(cx: &mut App) {
        let mut item_lists = init(cx)
            .into_iter()
            .map(|page| page.items)
            .collect::<Vec<_>>();
        item_lists.push(language_settings_data());
        item_lists.push(Box::new([crate::pages::mcp_server_timeout_item()]));

        init_renderers(cx);
        let renderers = cx.default_global::<SettingFieldRenderer>().clone();
        let mut unused_renderers = renderers
            .renderers
            .borrow()
            .keys()
            .copied()
            .collect::<HashSet<TypeId>>();

        for items in &item_lists {
            for item in rows(items).chain(nested_fields(items)) {
                let type_id = AnySettingField::type_id(item.field.as_ref());
                assert!(
                    renderers.renderers.borrow().contains_key(&type_id),
                    "{} needs a renderer for {}",
                    item.title,
                    item.field.type_name()
                );
                unused_renderers.remove(&type_id);
            }
            for item in rows(items) {
                let (_, has_value) = item.field.file_set_in(SettingsUiFile::User, cx);
                assert!(has_value, "{} has no default value", item.title);
            }
        }
        assert!(
            unused_renderers.is_empty(),
            "{} renderers belong to no setting",
            unused_renderers.len()
        );
    }

    #[gpui::test]
    fn links_name_one_setting(cx: &mut App) {
        let pages = init(cx);
        let mut paths = HashSet::new();
        for page in &pages {
            for item in rows(&page.items) {
                let path = item.field.json_path().expect("every setting has a path");
                assert!(paths.insert(path), "{path} is on two pages");
                assert!(!path.contains("$("), "{path} is not a real path");
            }
        }
    }
}
