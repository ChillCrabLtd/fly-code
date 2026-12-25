//! The files that the agent has changed, to look at them and to keep or undo the changes.

use crate::{
    attachments::path_icon,
    changes::{ChangedContent, ChangedFile, UndoProblems},
    replace::Copies,
    thread_view::ThreadView,
    tool_call::line_counts,
    tray::tray_card,
};
use action_log::ChangeKind;
use gpui::{AnyElement, App, Context, SharedString, Task};
use std::path::Path;
use ui::{Indicator, Tooltip, prelude::*};

/// Tells before an undo that it may also concern what the user has done.
pub(crate) const UNDO_SCOPE: &str =
    "Includes what you, other agents and other programs changed on disk while the agent worked";

impl ThreadView {
    pub(crate) fn changed_files(&self, cx: &App) -> Vec<ChangedFile> {
        self.changes.read(cx).changed_files(cx)
    }

    pub(crate) fn keep_files(&mut self, files: &[ChangedFile], cx: &mut Context<Self>) {
        self.changes
            .update(cx, |changes, cx| changes.keep(files, cx));
    }

    pub(crate) fn undo_files(&mut self, files: &[ChangedFile], cx: &mut Context<Self>) {
        let undo = self
            .changes
            .update(cx, |changes, cx| changes.undo(files, cx));
        self.report_undo(undo, cx);
    }

    /// Tells the user if something could not be undone.
    pub(crate) fn report_undo(&mut self, undo: Task<UndoProblems>, cx: &mut Context<Self>) {
        self.problem = None;
        cx.spawn(async move |this, cx| {
            let UndoProblems {
                kept,
                unsaved,
                error,
            } = undo.await;
            this.update(cx, |this, cx| {
                let names = |paths: &[std::path::PathBuf]| {
                    paths
                        .iter()
                        .map(|path| this.relative_path(path, cx).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let mut details = Vec::new();
                details.extend(error.map(|error| error.to_string()));
                if !unsaved.is_empty() {
                    details.push(format!(
                        "Save or revert your unsaved edits first: {}",
                        names(&unsaved)
                    ));
                }
                if !kept.is_empty() {
                    details.push(format!(
                        "Edited by you or another program: {}",
                        names(&kept)
                    ));
                }
                this.problem = (!details.is_empty()).then(|| {
                    (
                        "Not everything was undone".into(),
                        details.join("\n").into(),
                    )
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn bring_back_undone(&mut self, cx: &mut Context<Self>) {
        let undo = self
            .changes
            .update(cx, |changes, cx| changes.undo_last_undo(cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = undo.await {
                this.update(cx, |this, cx| {
                    let title = "The changes could not be brought back".into();
                    this.problem = Some((title, format!("{error:#}").into()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Whether the list is open. It makes room for what the user has to answer.
    fn shows_changed_files(&self, cx: &App) -> bool {
        self.is_changes_expanded && self.pending_restore.is_none() && !self.waits_for_user(cx)
    }

    pub(crate) fn render_changes(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let files = self.changed_files(cx);
        let undone = self.changes.read(cx).undone_count(cx);
        if files.is_empty() && undone == 0 {
            return None;
        }
        let border = cx.theme().colors().border_variant;
        let has_files = !files.is_empty();
        let is_open = self.shows_changed_files(cx);
        Some(
            tray_card(cx)
                .when(has_files, |this| {
                    this.child(self.render_changes_header(&files, cx))
                        .when(is_open, |this| {
                            this.child(
                                v_flex()
                                    .id("changed-files")
                                    .w_full()
                                    .max_h(rems_from_px(196_f32))
                                    .overflow_y_scroll()
                                    .pb_1()
                                    .children(files.iter().enumerate().map(|(index, file)| {
                                        self.render_changed_file(index, file, cx)
                                    })),
                            )
                        })
                })
                .when(undone > 0, |this| {
                    this.child(
                        self.render_undone(undone, cx)
                            .when(has_files, |this| this.border_t_1().border_color(border)),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_changes_header(
        &self,
        files: &[ChangedFile],
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_open = self.shows_changed_files(cx);
        let has_comments = !self.unsent_comments.is_empty();
        let can_decide = !self.is_running(cx)
            && files
                .iter()
                .any(|file| !matches!(file.content, ChangedContent::Conflict));
        let colors = cx.theme().colors();
        let (hover, focused) = (colors.ghost_element_hover, colors.border_focused);
        let added = files.iter().map(|file| file.stats.lines_added).sum();
        let removed = files.iter().map(|file| file.stats.lines_removed).sum();
        let title = match files.len() {
            1 => "1 file changed".to_string(),
            count => format!("{count} files changed"),
        };
        h_flex()
            .id("changes-header")
            .w_full()
            .h(rems_from_px(30_f32))
            .pl_2p5()
            .pr_1()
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
                this.is_changes_expanded = !this.is_changes_expanded;
                cx.notify();
            }))
            .child(self.fold_chevron(is_open))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .child(Label::new(title).size(LabelSize::Small).truncate()),
                    )
                    .when(added + removed > 0, |this| {
                        this.child(line_counts("changes-counts", added, removed))
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(
                        IconButton::new("review-changes", IconName::Diff)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .when(has_comments, |button| {
                                button.indicator(Indicator::dot().color(Color::Accent))
                            })
                            .aria_label("Review Changes")
                            .tooltip(Tooltip::for_action_title(
                                if has_comments {
                                    "Review Changes: Your Comments Were Not Sent"
                                } else {
                                    "Review Changes"
                                },
                                &crate::ReviewChanges,
                            ))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_review(None, window, cx);
                            })),
                    )
                    .when(can_decide, |this| {
                        this.child(
                            Button::new("undo-all", "Undo")
                                .label_size(LabelSize::Small)
                                .color(Color::Muted)
                                .tooltip(|_, cx| {
                                    Tooltip::with_meta("Undo All Changes", None, UNDO_SCOPE, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    let files = this.changed_files(cx);
                                    this.undo_files(&files, cx);
                                })),
                        )
                        .child(
                            Button::new("keep-all", "Keep")
                                .label_size(LabelSize::Small)
                                .tooltip(Tooltip::text("Keep All Changes"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    let files = this.changed_files(cx);
                                    this.keep_files(&files, cx);
                                })),
                        )
                    }),
            )
    }

    fn render_changed_file(
        &self,
        index: usize,
        file: &ChangedFile,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let hover = cx.theme().colors().ghost_element_hover;
        let shown_path = self.relative_path(&file.path, cx);
        let (folder, name) = split_path(&shown_path);
        let has_conflict = matches!(file.content, ChangedContent::Conflict);
        let detail = if has_conflict {
            Some(("unsaved edits", Color::Warning))
        } else {
            match file.kind {
                ChangeKind::Created => Some(("new", Color::Muted)),
                ChangeKind::Deleted => Some(("deleted", Color::Muted)),
                ChangeKind::Modified => None,
            }
        };
        let tooltip: SharedString = if has_conflict {
            format!(
                "{shown_path}\nThe agent has changed this file on disk, but you have unsaved edits in it. Save or revert them to decide which version stays."
            )
            .into()
        } else {
            shown_path
        };
        let path = file.path.clone();
        let button = |id: &'static str, icon: IconName, label: &'static str, keeps: bool| {
            let path = file.path.clone();
            IconButton::new((id, index), icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .size(ButtonSize::Compact)
                .aria_label(label)
                .tooltip(move |_, cx| {
                    if keeps {
                        Tooltip::simple(label, cx)
                    } else {
                        Tooltip::with_meta(label, None, UNDO_SCOPE, cx)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let mut files = this.changed_files(cx);
                    files.retain(|file| file.path == path);
                    if keeps {
                        this.keep_files(&files, cx);
                    } else {
                        this.undo_files(&files, cx);
                    }
                }))
        };
        h_flex()
            .id(("changed-file", index))
            .group("changed-file")
            .w_full()
            .h(rems_from_px(26_f32))
            .flex_none()
            .pl_2p5()
            .pr_1()
            .gap_1p5()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .tooltip(Tooltip::text(tooltip))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_review(Some(path.clone()), window, cx);
            }))
            .child(path_icon(&file.path, false, cx).size(IconSize::Small))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div().flex_none().max_w_full().child(
                            Label::new(name)
                                .size(LabelSize::Small)
                                .when(file.kind == ChangeKind::Deleted, |label| {
                                    label.strikethrough()
                                })
                                .truncate(),
                        ),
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
            .children(detail.map(|(text, color)| {
                div()
                    .flex_none()
                    .child(Label::new(text).size(LabelSize::Small).color(color))
            }))
            .when(
                file.stats.lines_added + file.stats.lines_removed > 0,
                |this| {
                    this.child(line_counts(
                        ("changed-file-counts", index),
                        file.stats.lines_added,
                        file.stats.lines_removed,
                    ))
                },
            )
            .when(self.is_running(cx) || has_conflict, |this| this.pr_2p5())
            .when(!self.is_running(cx) && !has_conflict, |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .child(button("undo-file", IconName::Undo, "Undo Changes", false))
                        .child(button("keep-file", IconName::Check, "Keep Changes", true)),
                )
            })
    }

    fn render_undone(&self, count: usize, cx: &Context<Self>) -> Div {
        let text = match count {
            1 => "Changes undone in 1 file".to_string(),
            count => format!("Changes undone in {count} files"),
        };
        self.render_undoable(
            text,
            "Bring Back the Changes That Were Undone",
            Self::bring_back_undone,
            |this, cx| {
                this.changes
                    .update(cx, |changes, cx| changes.forget_undone(cx))
            },
            cx,
        )
    }

    /// A line about something that was undone and can still be brought back.
    pub(crate) fn render_undoable(
        &self,
        text: impl Into<SharedString>,
        tooltip: &'static str,
        bring_back: fn(&mut Self, &mut Context<Self>),
        forget: fn(&mut Self, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Div {
        h_flex()
            .w_full()
            .h(rems_from_px(30_f32))
            .pl_2p5()
            .pr_1()
            .gap_2()
            .child(
                Icon::new(IconName::Undo)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(
                div()
                    .id("undone-text")
                    .flex_1()
                    .min_w_0()
                    .tooltip(Tooltip::text(format!(
                        "Copies of the files that were replaced are kept for 7 days in {}",
                        Copies::parent().display()
                    )))
                    .child(
                        Label::new(text)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .child(
                Button::new("bring-back", "Bring Back")
                    .label_size(LabelSize::Small)
                    .tooltip(Tooltip::text(tooltip))
                    .on_click(cx.listener(move |this, _, _, cx| bring_back(this, cx))),
            )
            .child(
                IconButton::new("forget-undone", IconName::Close)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .aria_label("Dismiss")
                    .tooltip(Tooltip::text("Dismiss"))
                    .on_click(cx.listener(move |this, _, _, cx| forget(this, cx))),
            )
    }
}

/// Splits a path into its folder and the name of the file.
pub(crate) fn split_path(path: &str) -> (Option<SharedString>, SharedString) {
    let path = Path::new(path);
    let name = path.file_name().unwrap_or(path.as_os_str());
    let folder = path
        .parent()
        .map(|folder| folder.to_string_lossy().into_owned())
        .filter(|folder| !folder.is_empty());
    (
        folder.map(Into::into),
        name.to_string_lossy().into_owned().into(),
    )
}
