//! Goes back to the state before a message: the files, and the conversation if the agent can.

use crate::{
    attachments::path_icon,
    changes::{OwnerEdits, RestorePlan, RestoredFile},
    review_bar::split_path,
    thread_view::ThreadView,
    tray::tray_card,
};
use acp_thread::CursorUse;
use gpui::{AnyElement, Context, Focusable as _, SharedString, Task, Window};
use ui::{KeyBinding, TintColor, Tooltip, prelude::*};

/// A restore that the user has asked for and did not confirm yet.
pub(crate) struct PendingRestore {
    /// The entry of the message to go back to.
    entry: usize,
    state: PendingState,
}

enum PendingState {
    Planning { _task: Task<()> },
    Asking(RestorePlan),
    Restoring,
}

impl ThreadView {
    /// The button at a message of the user that starts to go back to it.
    pub(crate) fn render_restore_button(
        &self,
        entry: usize,
        cx: &Context<Self>,
    ) -> Option<IconButton> {
        let turn = self.turns.get(&entry)?.files?;
        if self.is_running(cx) || self.is_disconnected() {
            return None;
        }
        let can_restore = self.changes.read(cx).can_restore(turn);
        let tooltip: SharedString = match &can_restore {
            Ok(()) => "Restore Files to Before This Message…".into(),
            Err(reason) => format!("Files Cannot Be Restored: {reason}").into(),
        };
        Some(
            IconButton::new(("restore", entry), IconName::RotateCcw)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .disabled(can_restore.is_err())
                .aria_label("Restore Files to Before This Message")
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.plan_restore(entry, window, cx);
                })),
        )
    }

    fn plan_restore(&mut self, entry: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(turn) = self.turns.get(&entry).and_then(|turn| turn.files) else {
            return;
        };
        self.problem = None;
        let plan = self
            .changes
            .update(cx, |changes, cx| changes.plan_restore(turn, cx));
        let task = cx.spawn(async move |this, cx| {
            let plan = plan.await;
            this.update(cx, |this, cx| {
                this.pending_restore = match plan {
                    Ok(plan) => Some(PendingRestore {
                        entry,
                        state: PendingState::Asking(plan),
                    }),
                    Err(error) => {
                        this.restore_failed(&error);
                        None
                    }
                };
                cx.notify();
            })
            .ok();
        });
        self.pending_restore = Some(PendingRestore {
            entry,
            state: PendingState::Planning { _task: task },
        });
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn restore_failed(&mut self, error: &anyhow::Error) {
        self.problem = Some((
            "The files were not restored".into(),
            format!("{error:#}").into(),
        ));
    }

    /// Whether the agent can go back to the point before a message.
    fn can_rewind(&self, entry: usize, cx: &gpui::App) -> bool {
        self.thread
            .read(cx)
            .cursor_at(entry, CursorUse::Rewind)
            .is_some()
    }

    pub(crate) fn is_asking_to_restore(&self) -> bool {
        matches!(
            &self.pending_restore,
            Some(PendingRestore {
                state: PendingState::Asking(_),
                ..
            })
        )
    }

    pub(crate) fn cancel_restore(&mut self, cx: &mut Context<Self>) {
        self.pending_restore = None;
        cx.notify();
    }

    fn confirm_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(PendingRestore {
            entry,
            state: PendingState::Asking(plan),
        }) = self.pending_restore.take()
        else {
            return;
        };
        let has_files = !plan.files.is_empty();
        let rewinds = self.can_rewind(entry, cx);
        let text = self
            .messages
            .get(&entry)
            .map(|message| message.text.clone());
        let restore = self
            .changes
            .update(cx, |changes, cx| changes.restore(plan, cx));
        self.pending_restore = Some(PendingRestore {
            entry,
            state: PendingState::Restoring,
        });
        cx.spawn_in(window, async move |this, cx| {
            let restored = restore.await;
            let rewind = this.update(cx, |this, cx| {
                this.pending_restore = None;
                cx.notify();
                if let Err(error) = &restored {
                    this.restore_failed(error);
                    return None;
                }
                rewinds.then(|| {
                    this.thread
                        .update(cx, |thread, cx| thread.rewind_to(entry, cx))
                })
            });
            let Ok(Some(rewind)) = rewind else {
                return;
            };
            let result = rewind.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        if let Some(text) = text
                            && this.composer.read(cx).is_empty(cx)
                        {
                            this.composer
                                .update(cx, |composer, cx| composer.set_text(text, window, cx));
                        }
                    }
                    Err(error) => {
                        let title = if has_files {
                            "The files were restored, but the conversation was not"
                        } else {
                            "The conversation did not go back"
                        };
                        this.problem = Some((title.into(), format!("{error:#}").into()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn bring_back_restored(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        let undo = self
            .changes
            .update(cx, |changes, cx| changes.undo_restore(cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = undo.await {
                this.update(cx, |this, cx| {
                    this.problem = Some((
                        "The files could not be brought back".into(),
                        format!("{error:#}").into(),
                    ));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub(crate) fn render_restore(&self, _: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let Some(pending) = &self.pending_restore else {
            return self
                .changes
                .read(cx)
                .has_restored()
                .then(|| self.render_restored(cx));
        };
        let PendingState::Asking(plan) = &pending.state else {
            let text = match pending.state {
                PendingState::Restoring => "Restoring files…",
                _ => "Comparing files…",
            };
            return Some(
                tray_card(cx)
                    .child(
                        h_flex()
                            .h(rems_from_px(30_f32))
                            .px_2p5()
                            .gap_2()
                            .child(
                                Icon::new(IconName::RotateCcw)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(Label::new(text).size(LabelSize::Small).color(Color::Muted)),
                    )
                    .into_any_element(),
            );
        };

        let rewinds = self.can_rewind(pending.entry, cx);
        let name = &self.agent_name;
        let title = match (plan.files.is_empty(), rewinds) {
            (false, true) => "Go back to before this message?",
            (false, false) => "Restore files to before this message?",
            (true, true) => "Go back to before this message in the conversation?",
            (true, false) => "The files are as they were before this message",
        };
        let message = self
            .messages
            .get(&pending.entry)
            .and_then(|message| message.text.lines().next())
            .map(|line| SharedString::from(line.to_string()));
        let conversation: SharedString = if rewinds {
            "The message and everything after it is removed from the conversation for good.".into()
        } else {
            format!("The conversation stays as it is, because {name} cannot go back in it.").into()
        };
        let count = plan.files.len();
        let files_text = (count > 0).then(|| {
            if count == 1 {
                "This file goes back to what it was, no matter who has changed it:".to_string()
            } else {
                format!(
                    "These {count} files go back to what they were, no matter who has changed them:"
                )
            }
        });
        let lost = plan
            .files
            .iter()
            .filter(|file| file.owner_edits != OwnerEdits::None)
            .count();
        let lost_text = (lost > 0).then(|| {
            let files = if lost == 1 { "file" } else { "files" };
            let has_unsaved = plan
                .files
                .iter()
                .any(|file| file.owner_edits == OwnerEdits::Unsaved);
            let edits = if has_unsaved {
                "Your own edits since then, and those that are not saved,"
            } else {
                "Your own edits since then"
            };
            format!("{edits} go too in the marked {files}.")
        });
        let undo_text = (count > 0)
            .then_some("Files that git ignores stay as they are. You can bring the others back until you send the next message.");
        let has_effect = count > 0 || rewinds;
        let paragraph = |text: SharedString, color: Color| {
            div()
                .w_full()
                .px_2p5()
                .child(Label::new(text).size(LabelSize::Small).color(color))
        };
        let focus = self.composer.focus_handle(cx);
        Some(
            tray_card(cx)
                .key_context("AgentRestore")
                .when(lost > 0, |this| {
                    this.border_color(cx.theme().status().warning.opacity(0.55))
                })
                .child(
                    v_flex()
                        .w_full()
                        .px_2p5()
                        .pt_2()
                        .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD))
                        .children(message.map(|message| {
                            Label::new(message)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate()
                        })),
                )
                .child(
                    v_flex()
                        .w_full()
                        .pt_2()
                        .gap_1p5()
                        .children(files_text.map(|text| paragraph(text.into(), Color::Default)))
                        .when(count > 0, |this| {
                            this.child(
                                v_flex()
                                    .id("restored-files")
                                    .w_full()
                                    .max_h(rems_from_px(168_f32))
                                    .overflow_y_scroll()
                                    .children(plan.files.iter().enumerate().map(
                                        |(index, file)| self.render_restored_file(index, file, cx),
                                    )),
                            )
                        })
                        .children(lost_text.map(|text| paragraph(text.into(), Color::Warning)))
                        .children(undo_text.map(|text| paragraph(text.into(), Color::Muted)))
                        .child(paragraph(conversation, Color::Muted)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .p_2p5()
                        .gap_1p5()
                        .when(has_effect, |this| {
                            this.child(
                                Button::new(
                                    "confirm-restore",
                                    if count > 0 { "Restore" } else { "Go Back" },
                                )
                                .label_size(LabelSize::Small)
                                .size(ButtonSize::Medium)
                                .style(ButtonStyle::Tinted(if lost > 0 {
                                    TintColor::Warning
                                } else {
                                    TintColor::Accent
                                }))
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.confirm_restore(window, cx),
                                )),
                            )
                        })
                        .child(
                            Button::new(
                                "cancel-restore",
                                if has_effect { "Cancel" } else { "Close" },
                            )
                            .label_size(LabelSize::Small)
                            .size(ButtonSize::Medium)
                            .style(ButtonStyle::Outlined)
                            .key_binding(
                                KeyBinding::for_action_in(&crate::StopGeneration, &focus, cx)
                                    .size(rems_from_px(11_f32)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_restore(cx))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_restored_file(
        &self,
        index: usize,
        file: &RestoredFile,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shown_path = self.relative_path(&file.change.path, cx);
        let (folder, name) = split_path(&shown_path);
        let effect = match (&file.change.old, &file.change.new) {
            (Some(_), None) => Some("is deleted"),
            (None, Some(_)) => Some("comes back"),
            _ => None,
        };
        let edits = match file.owner_edits {
            OwnerEdits::None => None,
            OwnerEdits::Saved => Some("your edits"),
            OwnerEdits::Unsaved => Some("your unsaved edits"),
        };
        h_flex()
            .id(("restored-file", index))
            .w_full()
            .h(rems_from_px(24_f32))
            .flex_none()
            .px_2p5()
            .gap_1p5()
            .tooltip(Tooltip::text(shown_path))
            .child(path_icon(&file.change.path, false, cx).size(IconSize::Small))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .child(Label::new(name).size(LabelSize::Small).truncate()),
                    )
                    .children(folder.map(|folder| {
                        div().min_w_0().child(
                            Label::new(folder)
                                .size(LabelSize::Small)
                                .color(Color::Placeholder)
                                .truncate_start(),
                        )
                    })),
            )
            .children(edits.map(|edits| {
                div().flex_none().child(
                    Label::new(edits)
                        .size(LabelSize::Small)
                        .color(Color::Warning),
                )
            }))
            .children(effect.map(|effect| {
                div().flex_none().child(
                    Label::new(effect)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            }))
    }

    /// Tells that files were restored, for as long as that can be undone.
    fn render_restored(&self, cx: &Context<Self>) -> AnyElement {
        tray_card(cx)
            .child(self.render_undoable(
                "Files restored",
                "Bring Back the Files as They Were",
                Self::bring_back_restored,
                |this, cx| {
                    this.changes
                        .update(cx, |changes, cx| changes.forget_restored(cx))
                },
                cx,
            ))
            .into_any_element()
    }
}
