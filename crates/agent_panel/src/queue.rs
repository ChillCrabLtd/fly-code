//! Messages that were written while the agent worked and wait for their turn.

use crate::{thread_view::ThreadView, tray::tray_card};
use gpui::{AnyElement, Context, Focusable as _};
use ui::{Tooltip, prelude::*};

impl ThreadView {
    pub(crate) fn render_queue(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.queue.is_empty() {
            return None;
        }
        let colors = cx.theme().colors();
        let (border, hover) = (colors.border_variant, colors.ghost_element_hover);
        let caption = if self.is_running(cx) {
            "Sent when the agent is done"
        } else {
            "Waiting to be sent"
        };
        Some(
            tray_card(cx)
                .child(
                    h_flex()
                        .w_full()
                        .h(rems_from_px(28_f32))
                        .px_2p5()
                        .gap_2()
                        .child(
                            Icon::new(IconName::QueueMessage)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(
                            div().min_w_0().child(
                                Label::new(caption)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                        ),
                )
                .child(
                    v_flex()
                        .id("queued-messages")
                        .w_full()
                        .max_h(rems_from_px(132_f32))
                        .overflow_y_scroll()
                        .children(self.queue.iter().enumerate().map(|(index, draft)| {
                            let text = draft.text.split_whitespace().collect::<Vec<_>>().join(" ");
                            let files = match draft.attachments.len() {
                                0 => None,
                                1 => Some("1 attachment".to_string()),
                                count => Some(format!("{count} attachments")),
                            };
                            h_flex()
                                .id(("queued-message", index))
                                .group("queued-message")
                                .w_full()
                                .h(rems_from_px(30_f32))
                                .flex_none()
                                .pl_2p5()
                                .pr_1p5()
                                .gap_2()
                                .border_t_1()
                                .border_color(border)
                                .hover(move |style| style.bg(hover))
                                .when(!text.is_empty(), |this| {
                                    this.child(
                                        div().min_w_0().child(
                                            Label::new(text).size(LabelSize::Small).truncate(),
                                        ),
                                    )
                                })
                                .children(files.map(|files| {
                                    div().flex_none().child(
                                        Label::new(files)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    )
                                }))
                                .child(div().flex_1())
                                .child(self.render_queue_buttons(index, cx))
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_queue_buttons(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let is_running = self.is_running(cx);
        let button = |id: &'static str, icon: IconName, label: &'static str| {
            IconButton::new((id, index), icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .aria_label(label)
                .tooltip(Tooltip::text(label))
        };
        h_flex()
            .flex_none()
            .child(
                button(
                    "send-queued",
                    IconName::ArrowUp,
                    if is_running {
                        "Stop the Agent and Send Now"
                    } else {
                        "Send Now"
                    },
                )
                .disabled(self.is_disconnected())
                .on_click(
                    cx.listener(move |this, _, window, cx| this.send_queued_now(index, window, cx)),
                ),
            )
            .child(
                button("edit-queued", IconName::Pencil, "Edit").on_click(cx.listener(
                    move |this, _, window, cx| {
                        if index < this.queue.len() {
                            let draft = this.queue.remove(index);
                            let written = this
                                .composer
                                .update(cx, |composer, cx| composer.take(window, cx));
                            if !written.is_empty() {
                                this.queue.insert(index, written);
                            }
                            this.composer.update(cx, |composer, cx| {
                                composer.set_draft(draft, window, cx);
                                composer.focus_handle(cx).focus(window, cx);
                            });
                        }
                        cx.notify();
                    },
                )),
            )
            .child(
                button("remove-queued", IconName::Close, "Remove").on_click(cx.listener(
                    move |this, _, _, cx| {
                        if index < this.queue.len() {
                            this.queue.remove(index);
                        }
                        cx.notify();
                    },
                )),
            )
    }
}
