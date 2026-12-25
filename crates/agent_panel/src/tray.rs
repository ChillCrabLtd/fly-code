//! What stands between the transcript and the composer.
//!
//! The parts are stacked, each with the width of the composer and a limited height, so they never
//! cover each other. From top to bottom they go from what may be read later to what the agent
//! waits for: notices, then a line about the changed files, the plan, queued messages and the
//! permission request.

use crate::{prose::MAX_CONTENT_WIDTH, thread_view::ThreadView};
use gpui::{AnyElement, App, Context, Window};
use ui::prelude::*;

impl ThreadView {
    pub(crate) fn render_tray(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut parts: Vec<AnyElement> = Vec::new();
        parts.extend(self.render_notices(cx));
        parts.extend(self.render_changes(cx));
        parts.extend(self.render_plan(window, cx));
        parts.extend(self.render_queue(cx));
        parts.extend(self.render_restore(window, cx));
        parts.extend(self.render_permission(window, cx));
        parts.extend(self.render_question(cx));
        h_flex()
            .w_full()
            .flex_none()
            .justify_center()
            .px_2p5()
            .pt_1p5()
            .when(!parts.is_empty(), |this| this.pb_2())
            .child(
                v_flex()
                    .w_full()
                    .max_w(MAX_CONTENT_WIDTH)
                    .min_w_0()
                    .gap_2()
                    .children(parts),
            )
    }
}

/// The frame of a part of the tray.
pub(crate) fn tray_card(cx: &App) -> Div {
    let colors = cx.theme().colors();
    v_flex()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded_lg()
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.elevated_surface_background)
}
