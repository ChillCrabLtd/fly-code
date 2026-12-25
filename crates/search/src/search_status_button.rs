use editor::EditorSettings;
use settings::Settings as _;
use ui::{ButtonCommon, Clickable, Context, Render, Tooltip, Window, prelude::*};

pub const SEARCH_ICON: IconName = IconName::MagnifyingGlass;

/// Opens the project search.
pub struct SearchButton;

impl Render for SearchButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl ui::IntoElement {
        let button = div();

        if !EditorSettings::get_global(cx).search.button {
            return button.hidden();
        }

        button.child(
            IconButton::new("project-search-indicator", SEARCH_ICON)
                .icon_size(IconSize::Small)
                .tab_index(0isize)
                .aria_label("Project Search")
                .tooltip(|_, cx| {
                    Tooltip::for_action("Project Search", &workspace::DeploySearch::default(), cx)
                })
                .on_click(cx.listener(|_this, _, window, cx| {
                    window.dispatch_action(Box::new(workspace::DeploySearch::default()), cx);
                })),
        )
    }
}
