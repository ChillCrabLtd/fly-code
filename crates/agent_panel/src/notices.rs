//! Tells the user about errors, retries and what else the agent reports about the session.

use crate::{
    thread_view::{ThreadView, ThreadViewEvent},
    tray::tray_card,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{AnyElement, App, Context, SharedString};
use ui::{Tooltip, prelude::*};

/// The text of a notice is not made narrower than this. The buttons go below it instead.
const MIN_TEXT_WIDTH: Rems = Rems(11.5);

/// How severe a notice is, which decides its icon and its colors.
#[derive(Clone, Copy)]
enum Level {
    Info,
    Warning,
    Error,
}

struct Notice {
    level: Level,
    title: SharedString,
    description: Option<SharedString>,
    action: Option<AnyElement>,
    dismiss: Option<AnyElement>,
}

impl Notice {
    fn new(level: Level, title: impl Into<SharedString>) -> Self {
        Self {
            level,
            title: title.into(),
            description: None,
            action: None,
            dismiss: None,
        }
    }

    fn render(self, index: usize, cx: &App) -> AnyElement {
        let status = cx.theme().status();
        let (icon, color, border) = match self.level {
            Level::Info => (IconName::Info, Color::Muted, None),
            Level::Warning => (IconName::Warning, Color::Warning, Some(status.warning)),
            Level::Error => (IconName::XCircle, Color::Error, Some(status.error)),
        };
        tray_card(cx)
            .when_some(border, |this, border| {
                this.border_color(border.opacity(0.4))
            })
            .child(
                h_flex()
                    .w_full()
                    .py_1p5()
                    .pl_2p5()
                    .pr_1p5()
                    .gap_2()
                    .items_start()
                    .child(
                        h_flex()
                            .h(rems_from_px(22_f32))
                            .flex_none()
                            .child(Icon::new(icon).size(IconSize::Small).color(color)),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .items_start()
                            .gap_x_2()
                            .gap_y_1()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(MIN_TEXT_WIDTH)
                                    .py_0p5()
                                    .child(Label::new(self.title).size(LabelSize::Small))
                                    .children(self.description.map(|description| {
                                        div()
                                            .id(("notice-description", index))
                                            .max_h(rems_from_px(120_f32))
                                            .overflow_y_scroll()
                                            .child(
                                                Label::new(description)
                                                    .size(LabelSize::Small)
                                                    .color(Color::Muted),
                                            )
                                    })),
                            )
                            .children(self.action.map(|action| div().flex_none().child(action))),
                    )
                    .children(self.dismiss.map(|dismiss| div().flex_none().child(dismiss))),
            )
            .into_any_element()
    }
}

impl ThreadView {
    pub(crate) fn render_notices(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let thread = self.thread.read(cx);
        let mut notices = thread
            .notices()
            .iter()
            .map(|(id, notice)| {
                let id = *id;
                let level = match notice.severity {
                    acp_v2::NoticeSeverity::Warning => Level::Warning,
                    acp_v2::NoticeSeverity::Error => Level::Error,
                    _ => Level::Info,
                };
                Notice {
                    description: notice.description.clone().map(Into::into),
                    dismiss: Some(
                        dismiss_button(("dismiss-notice", id))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.thread
                                    .update(cx, |thread, cx| thread.dismiss_notice(id, cx));
                            }))
                            .into_any_element(),
                    ),
                    ..Notice::new(level, notice.title.clone())
                }
            })
            .collect::<Vec<_>>();

        if let Some(overlap) = self.current_overlap(cx) {
            let title = format!("“{}” is working in this folder too", overlap.title);
            notices.push(Notice {
                description: Some("Both agents can change the same files.".into()),
                action: self.can_use_worktree(cx).then(|| {
                    Button::new("move-to-worktree", "Use a Worktree…")
                        .label_size(LabelSize::Small)
                        .style(ButtonStyle::Outlined)
                        .tooltip(Tooltip::text(
                            "Stops this session and starts it again in its own window and branch",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.move_to_worktree(cx)))
                        .into_any_element()
                }),
                dismiss: Some(
                    dismiss_button("dismiss-overlap")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.overlap = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                ..Notice::new(Level::Info, title)
            });
        }
        if let Some(retry) = &self.retry {
            let title = format!("Trying again ({} of {})", retry.attempt, retry.max_attempts);
            notices.push(Notice {
                description: Some(retry.last_error.clone()),
                ..Notice::new(Level::Warning, title)
            });
        }
        if self.is_disconnected() {
            notices.push(Notice {
                description: self.error.clone(),
                action: Some(
                    h_flex()
                        .gap_1()
                        .child(self.render_log_button(cx))
                        .child(
                            Button::new("reconnect", "Restart")
                                .label_size(LabelSize::Small)
                                .style(ButtonStyle::Outlined)
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(ThreadViewEvent::Reconnect)),
                                ),
                        )
                        .into_any_element(),
                ),
                ..Notice::new(Level::Error, format!("{} has stopped", self.agent_name))
            });
        } else if let Some(error) = self.error.clone() {
            let can_retry = !self.is_running(cx) && thread.can_retry(cx);
            notices.push(Notice {
                description: Some(error),
                action: Some(
                    h_flex()
                        .gap_1()
                        .child(self.render_log_button(cx))
                        .when(can_retry, |this| {
                            this.child(
                                Button::new("retry-turn", "Try Again")
                                    .label_size(LabelSize::Small)
                                    .style(ButtonStyle::Outlined)
                                    .on_click(cx.listener(|this, _, _, cx| this.retry_turn(cx))),
                            )
                        })
                        .into_any_element(),
                ),
                dismiss: Some(
                    dismiss_button("dismiss-error")
                        .on_click(cx.listener(|this, _, _, cx| this.set_error(None, cx)))
                        .into_any_element(),
                ),
                ..Notice::new(Level::Error, "The agent could not finish")
            });
        }
        if let Some((title, description)) = self.problem.clone() {
            notices.push(Notice {
                description: Some(description),
                dismiss: Some(
                    dismiss_button("dismiss-problem")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                ..Notice::new(Level::Warning, title)
            });
        }
        notices
            .into_iter()
            .enumerate()
            .map(|(index, notice)| notice.render(index, cx))
            .collect()
    }
}

impl ThreadView {
    fn render_log_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        Button::new("show-log", "Show Log")
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .tooltip(Tooltip::text("Messages Between Fly Code and the Agent"))
            .on_click(cx.listener(|this, _, window, cx| this.show_protocol_log(window, cx)))
    }
}

fn dismiss_button(id: impl Into<ElementId>) -> IconButton {
    IconButton::new(id, IconName::Close)
        .icon_size(IconSize::Small)
        .icon_color(Color::Muted)
        .aria_label("Dismiss")
        .tooltip(Tooltip::text("Dismiss"))
}
