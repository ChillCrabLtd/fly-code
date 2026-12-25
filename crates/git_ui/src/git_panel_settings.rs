use gpui::Pixels;
use settings::{IntoGpui, RegisterSetting, Settings};

#[derive(Debug, Clone, PartialEq, RegisterSetting)]
pub struct GitPanelSettings {
    pub button: bool,
    pub default_width: Pixels,
    pub fallback_branch_name: String,
    pub collapse_untracked_diff: bool,
    pub show_count_badge: bool,
    pub starts_open: bool,
    pub commit_title_max_length: usize,
}

impl Settings for GitPanelSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let git_panel = content.git_panel.clone().unwrap();
        Self {
            button: git_panel.button.unwrap(),
            default_width: git_panel.default_width.unwrap().into_gpui(),
            fallback_branch_name: git_panel.fallback_branch_name.unwrap(),
            collapse_untracked_diff: git_panel.collapse_untracked_diff.unwrap(),
            show_count_badge: git_panel.show_count_badge.unwrap(),
            starts_open: git_panel.starts_open.unwrap(),
            commit_title_max_length: git_panel.commit_title_max_length.unwrap(),
        }
    }
}
