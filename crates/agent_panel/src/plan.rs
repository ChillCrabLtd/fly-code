//! The agent's plan for the turn, which is in view while the agent works on it.

use crate::{prose::Tone, thread_view::ThreadView, tray::tray_card};
use acp_thread::{PlanContent, PlanEntry};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{AnyElement, Context, SharedString, Window};
use ui::{CircularProgress, prelude::*};

impl ThreadView {
    pub(crate) fn render_plan(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.is_running(cx) {
            return None;
        }
        let plan = self.thread.read(cx).plan()?;
        if plan.is_empty(cx) {
            return None;
        }
        let stats = plan.stats();
        let total = plan.entries().len();
        let finished = stats.completed + stats.cancelled;
        if total > 0 && finished as usize == total {
            return None;
        }
        let current = stats
            .in_progress_entry
            .or_else(|| {
                plan.entries()
                    .iter()
                    .find(|entry| entry.source.status == acp_v2::PlanEntryStatus::Pending)
            })
            .map(|entry| SharedString::from(entry.source.content.clone()));
        let is_open = self.is_plan_expanded;
        let colors = cx.theme().colors();
        let (hover, focused) = (colors.ghost_element_hover, colors.border_focused);
        let title = match current.filter(|_| !is_open) {
            Some(current) => Label::new(current).size(LabelSize::Small).truncate(),
            None => Label::new("Plan").size(LabelSize::Small),
        };
        let header = h_flex()
            .id("plan-header")
            .w_full()
            .h(rems_from_px(30_f32))
            .px_2p5()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .focus_visible(move |style| style.border_color(focused))
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_plan_expanded = !this.is_plan_expanded;
                cx.notify();
            }))
            .child(
                CircularProgress::new(finished as f32, total.max(1) as f32, px(14.), cx)
                    .stroke_width(px(2.)),
            )
            .child(div().flex_1().min_w_0().child(title))
            .when(total > 0, |this| {
                this.child(
                    Label::new(format!("{finished} of {total}"))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .child(self.fold_chevron(is_open));
        let body = match &plan.content {
            PlanContent::Markdown { markdown, .. } => self
                .render_markdown(markdown, Tone::Quiet, window, cx)
                .into_any_element(),
            PlanContent::Items(entries) => v_flex()
                .gap_1()
                .children(entries.iter().map(render_plan_entry))
                .into_any_element(),
        };
        Some(
            tray_card(cx)
                .child(header)
                .when(is_open, |this| {
                    this.child(
                        div()
                            .id("plan-entries")
                            .w_full()
                            .max_h(rems_from_px(200_f32))
                            .overflow_y_scroll()
                            .px_2p5()
                            .pt_0p5()
                            .pb_2()
                            .child(body),
                    )
                })
                .into_any_element(),
        )
    }
}

fn render_plan_entry(entry: &PlanEntry) -> impl IntoElement + use<> {
    let (icon, color) = match entry.source.status {
        acp_v2::PlanEntryStatus::Completed => (IconName::TodoComplete, Color::Muted),
        acp_v2::PlanEntryStatus::InProgress => (IconName::TodoProgress, Color::Accent),
        acp_v2::PlanEntryStatus::Cancelled => (IconName::XCircle, Color::Muted),
        _ => (IconName::TodoPending, Color::Muted),
    };
    let is_done = matches!(
        entry.source.status,
        acp_v2::PlanEntryStatus::Completed | acp_v2::PlanEntryStatus::Cancelled
    );
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .child(
            h_flex()
                .h_5()
                .flex_none()
                .child(Icon::new(icon).size(IconSize::Small).color(color)),
        )
        .child(
            div().flex_1().min_w_0().child(
                Label::new(entry.source.content.clone())
                    .size(LabelSize::Small)
                    .when(is_done, |label| label.color(Color::Muted)),
            ),
        )
}
