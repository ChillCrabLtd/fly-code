//! The tab that shows what the agent has changed in all files, to keep it, undo it or comment on
//! it.

use crate::{
    attachments::file_name,
    changes::{ChangedContent, ChangedFile, absolute_path},
    comments::Comments,
    review_bar::UNDO_SCOPE,
    thread_view::ThreadView,
};
use action_log::DiffStats;
use anyhow::Result;
use buffer_diff::{BufferDiff, DiffHunkStatus};
use collections::HashMap;
use editor::{
    DiffHunkRenderer, Direction, Editor, EditorEvent, EditorSettings, SelectionEffects,
    SplittableEditor, scroll::Autoscroll,
};
use gpui::{
    Action, AnyElement, App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    KeyContext, SharedString, Subscription, Task, WeakEntity, Window,
};
use language::{Buffer, Capability, OffsetRangeExt as _, Point, ToOffset as _};
use multi_buffer::{MultiBuffer, MultiBufferDiffHunk, PathKey, excerpt_context_lines};
use project::{Project, ProjectPath};
use settings::Settings as _;
use std::{
    any::{Any, TypeId},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};
use ui::{Divider, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{
    ItemNavHistory, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, Workspace,
    item::{Item, ItemEvent, ItemHandle, SaveOptions, TabContentParams},
    searchable::SearchableItemHandle,
};

/// Some changed lines of a file.
type Hunk = (Entity<Buffer>, Range<language::Anchor>);

pub(crate) struct ReviewView {
    pub(crate) thread: Entity<ThreadView>,
    pub(crate) editor: Entity<SplittableEditor>,
    multibuffer: Entity<MultiBuffer>,
    /// The files in the editor, by the buffer.
    shown: HashMap<EntityId, (PathKey, Entity<BufferDiff>)>,
    /// Where to go once the file is in the editor.
    pending_path: Option<PathBuf>,
    pub(crate) comments: Comments,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ReviewView {
    /// Shows the review of a session, in the tab that has it already if there is one.
    pub(crate) fn open(
        thread: Entity<ThreadView>,
        path: Option<PathBuf>,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing = workspace
            .items_of_type::<Self>(cx)
            .find(|review| review.read(cx).thread == thread);
        let review = match existing {
            Some(review) => {
                workspace.activate_item(&review, true, true, window, cx);
                review
            }
            None => {
                let handle = cx.entity();
                let project = workspace.project().clone();
                let review = cx.new(|cx| Self::new(thread, project, handle, window, cx));
                workspace.add_item_to_active_pane(Box::new(review.clone()), None, true, window, cx);
                review
            }
        };
        review.update(cx, |review, cx| {
            review.pending_path = path;
            review.go_to_pending_path(window, cx);
        });
    }

    fn new(
        thread: Entity<ThreadView>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::new(Capability::ReadWrite);
            multibuffer.set_all_diff_hunks_expanded(cx);
            multibuffer
        });
        let this = cx.weak_entity();
        let editor = cx.new(|cx| {
            let style = EditorSettings::get_global(cx).diff_view_style;
            let editor =
                SplittableEditor::new(style, multibuffer.clone(), project, workspace, window, cx);
            editor.set_diff_hunk_renderer(Some(Arc::new(ReviewHunkRenderer(this.clone()))), cx);
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_should_serialize(false, cx);
                editor.set_show_bookmarks(false, cx);
                editor.set_show_breakpoints(false, cx);
                editor.register_addon(ReviewAddon(this));
            });
            editor
        });
        let changes = thread.read(cx).changes.clone();
        let subscriptions = vec![
            cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| {
                cx.emit(event.clone())
            }),
            cx.observe_in(&changes, window, |this, _, window, cx| {
                this.sync(window, cx)
            }),
            cx.observe(&thread, |_, _, cx| cx.notify()),
            cx.on_release(|this, cx| {
                let comments = this.comments.save(cx);
                this.thread.update(cx, |thread, cx| {
                    thread.unsent_comments = comments;
                    cx.notify();
                });
            }),
        ];
        let comments = thread.update(cx, |thread, _| std::mem::take(&mut thread.unsent_comments));
        let mut this = Self {
            thread,
            editor,
            multibuffer,
            shown: HashMap::default(),
            pending_path: None,
            comments: Comments::default(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this.show_saved_comments(comments, window, cx);
        this
    }

    fn files(&self, cx: &App) -> Vec<ChangedFile> {
        self.thread.read(cx).changed_files(cx)
    }

    /// Whether changes can be kept and undone, which has to wait while the agent works on them.
    fn can_decide(&self, cx: &App) -> bool {
        !self.thread.read(cx).is_running(cx)
    }

    pub(crate) fn rhs_editor(&self, cx: &App) -> Entity<Editor> {
        self.editor.read(cx).rhs_editor().clone()
    }

    /// Makes the editor show the current changes. What stays keeps its place on the screen.
    pub(crate) fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focus_handle(cx).contains_focused(window, cx)
            || self.focus_handle.is_focused(window);
        let was_empty = self.multibuffer.read(cx).is_empty();
        let context_lines = excerpt_context_lines(cx);
        let mut shown = std::mem::take(&mut self.shown);

        let mut files = self
            .files(cx)
            .into_iter()
            .filter_map(|file| match file.content {
                ChangedContent::Text { buffer, diff } => Some((buffer, diff)),
                _ => None,
            })
            .collect::<Vec<_>>();
        for buffer in self.comments.buffers() {
            if !files.iter().any(|(shown, _)| *shown == buffer)
                && let Some((_, diff)) = shown.get(&buffer.entity_id())
            {
                files.push((buffer, diff.clone()));
            }
        }

        self.editor.update(cx, |editor, cx| {
            for (buffer, diff) in files {
                let mut ranges = hunk_ranges(&buffer, &diff, cx);
                ranges.extend(self.comments.ranges_in(&buffer, cx));
                ranges.sort_by_key(|range| (range.start, range.end));
                let key = PathKey::for_buffer(&buffer, cx);
                if let Some((old_key, _)) = shown.remove(&buffer.entity_id())
                    && old_key != key
                {
                    editor.remove_excerpts_for_path(old_key, cx);
                }
                editor.update_excerpts_for_path(
                    key.clone(),
                    buffer.clone(),
                    ranges,
                    context_lines,
                    diff.clone(),
                    cx,
                );
                self.shown.insert(buffer.entity_id(), (key, diff));
            }
            for (key, _) in shown.into_values() {
                editor.remove_excerpts_for_path(key, cx);
            }
        });

        let is_empty = self.multibuffer.read(cx).is_empty();
        if was_empty && !is_empty {
            self.rhs_editor(cx).update(cx, |editor, cx| {
                editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                    selections.select_ranges([multi_buffer::Anchor::Min..multi_buffer::Anchor::Min])
                });
            });
        }
        if had_focus && was_empty != is_empty {
            self.focus_handle(cx).focus(window, cx);
        }
        self.go_to_pending_path(window, cx);
        cx.notify();
    }

    fn go_to_pending_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = &self.pending_path else {
            return;
        };
        let key = self.files(cx).into_iter().find_map(|file| {
            let ChangedContent::Text { buffer, .. } = &file.content else {
                return None;
            };
            (file.path == *path).then(|| self.shown.get(&buffer.entity_id()))?
        });
        let position =
            key.and_then(|(key, _)| self.multibuffer.read(cx).location_for_path(key, cx));
        if let Some(position) = position {
            self.pending_path = None;
            self.select(position, Autoscroll::focused(), window, cx);
        }
    }

    fn select(
        &self,
        position: multi_buffer::Anchor,
        autoscroll: Autoscroll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rhs_editor(cx).update(cx, |editor, cx| {
            editor.change_selections(
                SelectionEffects::scroll(autoscroll),
                window,
                cx,
                |selections| selections.select_ranges([position..position]),
            )
        });
    }

    fn go_to_change(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        self.rhs_editor(cx).update(cx, |editor, cx| {
            let snapshot = editor.snapshot(window, cx);
            let position = editor
                .selections
                .newest::<Point>(&snapshot.display_snapshot)
                .head();
            editor.go_to_hunk_before_or_after_position(
                &snapshot, position, direction, true, window, cx,
            );
        });
    }

    /// The changes under the cursor or in the selection, and the one that follows them.
    fn selected_hunks(&self, cx: &App) -> (Vec<Hunk>, Option<multi_buffer::Anchor>) {
        let editor = self.rhs_editor(cx);
        let editor = editor.read(cx);
        let snapshot = self.multibuffer.read(cx).snapshot(cx);
        let ranges = editor
            .selections
            .disjoint_anchor_ranges()
            .collect::<Vec<_>>();
        let selected = editor
            .diff_hunks_in_ranges(&ranges, &snapshot)
            .collect::<Vec<MultiBufferDiffHunk>>();
        let is_selected = |hunk: &MultiBufferDiffHunk| {
            selected
                .iter()
                .any(|selected| selected.row_range == hunk.row_range)
        };
        let end = selected.last().map(|hunk| hunk.row_range.end);
        let next = snapshot
            .diff_hunks()
            .find(|hunk| Some(hunk.row_range.start) >= end && !is_selected(hunk))
            .or_else(|| snapshot.diff_hunks().find(|hunk| !is_selected(hunk)))
            .map(|hunk| hunk.multi_buffer_range.start);
        let hunks = selected
            .into_iter()
            .filter_map(|hunk| {
                let buffer = self.multibuffer.read(cx).buffer(hunk.buffer_id)?;
                Some((buffer, hunk.buffer_range))
            })
            .collect();
        (hunks, next)
    }

    /// Finds the change that one of the two editors shows at a position.
    fn hunk_at(
        &self,
        editor: &Entity<Editor>,
        position: multi_buffer::Anchor,
        cx: &App,
    ) -> Option<Hunk> {
        let snapshot = editor.read(cx).buffer().read(cx).snapshot(cx);
        let (anchor, shown_buffer) = snapshot.anchor_to_buffer_anchor(position)?;
        self.files(cx).into_iter().find_map(|file| {
            let ChangedContent::Text { buffer, diff } = file.content else {
                return None;
            };
            let text = buffer.read(cx);
            let diff = diff.read(cx).snapshot(cx);
            let hunk = if text.remote_id() == anchor.buffer_id {
                let position = anchor.to_offset(text);
                diff.hunks(text).find(|hunk| {
                    let range = hunk.buffer_range.to_offset(text);
                    range.start <= position && position <= range.end
                })?
            } else if diff.base_text().remote_id() == anchor.buffer_id {
                let position = anchor.to_offset(shown_buffer);
                diff.hunks(text).find(|hunk| {
                    hunk.diff_base_byte_range.start <= position
                        && position <= hunk.diff_base_byte_range.end
                })?
            } else {
                return None;
            };
            Some((buffer.clone(), hunk.buffer_range))
        })
    }

    /// Keeps or undoes changes, and goes on to the next one.
    fn decide(
        &mut self,
        keeps: bool,
        hunks: Vec<Hunk>,
        next: Option<multi_buffer::Anchor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if hunks.is_empty() || !self.can_decide(cx) {
            return;
        }
        if let Some(next) = next {
            self.select(next, Autoscroll::fit(), window, cx);
        }
        self.thread.update(cx, |thread, cx| {
            if keeps {
                thread.changes.update(cx, |changes, cx| {
                    changes.forget_undone(cx);
                    for (buffer, range) in hunks {
                        changes.keep_range(buffer, range, cx);
                    }
                });
            } else {
                let mut ranges = Vec::<(Entity<Buffer>, Vec<Range<language::Anchor>>)>::new();
                for (buffer, range) in hunks {
                    match ranges.iter_mut().find(|(known, _)| *known == buffer) {
                        Some((_, ranges)) => ranges.push(range),
                        None => ranges.push((buffer, vec![range])),
                    }
                }
                let undo = thread
                    .changes
                    .update(cx, |changes, cx| changes.undo_ranges(ranges, cx));
                thread.report_undo(undo, cx);
            }
        });
    }

    fn decide_selected(&mut self, keeps: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (hunks, next) = self.selected_hunks(cx);
        if hunks.is_empty() {
            self.go_to_change(Direction::Next, window, cx);
        } else {
            self.decide(keeps, hunks, next, window, cx);
        }
    }

    fn decide_file(&mut self, keeps: bool, buffer: language::BufferId, cx: &mut Context<Self>) {
        if !self.can_decide(cx) {
            return;
        }
        let mut files = self.files(cx);
        files.retain(|file| {
            matches!(&file.content, ChangedContent::Text { buffer: changed, .. }
                if changed.read(cx).remote_id() == buffer)
        });
        self.decide_files(keeps, &files, cx);
    }

    fn decide_all(&mut self, keeps: bool, cx: &mut Context<Self>) {
        if self.can_decide(cx) {
            let files = self.files(cx);
            self.decide_files(keeps, &files, cx);
        }
    }

    fn decide_files(&mut self, keeps: bool, files: &[ChangedFile], cx: &mut Context<Self>) {
        self.thread.update(cx, |thread, cx| {
            if keeps {
                thread.keep_files(files, cx);
            } else {
                thread.undo_files(files, cx);
            }
        });
    }

    fn render_toolbar(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let files = self.files(cx);
        if files.is_empty() && self.comments.buffers().is_empty() {
            return None;
        }
        let focus = self.focus_handle(cx);
        let can_decide = self.can_decide(cx);
        let has_changes = self
            .multibuffer
            .read(cx)
            .snapshot(cx)
            .diff_hunks()
            .next()
            .is_some();
        let stats = files
            .iter()
            .fold(DiffStats::default(), |sum, file| DiffStats {
                lines_added: sum.lines_added + file.stats.lines_added,
                lines_removed: sum.lines_removed + file.stats.lines_removed,
            });
        let hidden = files
            .iter()
            .filter(|file| !matches!(file.content, ChangedContent::Text { .. }))
            .map(|file| file_name(&file.path).to_string())
            .collect::<Vec<_>>();
        let title = match files.len() {
            1 => "1 file changed".to_string(),
            count => format!("{count} files changed"),
        };
        let step =
            |id: &'static str,
             icon: IconName,
             label: &'static str,
             action: &dyn Action,
             direction: Direction| {
                IconButton::new(id, icon)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .disabled(!has_changes)
                    .aria_label(label)
                    .tooltip(Tooltip::for_action_title_in(label, action, &focus))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to_change(direction, window, cx)
                    }))
            };
        let toolbar = h_flex()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .child(Label::new(title).size(LabelSize::Small).truncate()),
                    )
                    .when(stats != DiffStats::default(), |this| {
                        this.child(crate::tool_call::line_counts(
                            "review-counts",
                            stats.lines_added,
                            stats.lines_removed,
                        ))
                    })
                    .when(!hidden.is_empty(), |this| {
                        let names = hidden.join(", ");
                        this.child(
                            div()
                                .id("not-shown")
                                .min_w_0()
                                .child(
                                    Label::new(format!("{} not shown here", hidden.len()))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted)
                                        .truncate(),
                                )
                                .tooltip(Tooltip::text(format!(
                                    "These files cannot be compared line by line: {names}"
                                ))),
                        )
                    })
                    .when(!can_decide, |this| {
                        this.child(
                            div().min_w_0().child(
                                Label::new("The agent still works")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(step(
                        "previous-change",
                        IconName::ArrowUp,
                        "Previous Change",
                        &editor::actions::GoToPreviousHunk,
                        Direction::Prev,
                    ))
                    .child(step(
                        "next-change",
                        IconName::ArrowDown,
                        "Next Change",
                        &editor::actions::GoToHunk,
                        Direction::Next,
                    )),
            )
            .when(can_decide && !files.is_empty(), |this| {
                this.child(Divider::vertical()).child(
                    h_flex()
                        .flex_none()
                        .gap_0p5()
                        .child(
                            Button::new("undo-all", "Undo All")
                                .label_size(LabelSize::Small)
                                .color(Color::Muted)
                                .tooltip({
                                    let focus = focus.clone();
                                    move |_, cx| {
                                        Tooltip::with_meta_in(
                                            "Undo All Changes",
                                            Some(&crate::UndoAllChanges),
                                            UNDO_SCOPE,
                                            &focus,
                                            cx,
                                        )
                                    }
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.decide_all(false, cx))),
                        )
                        .child(
                            Button::new("keep-all", "Keep All")
                                .label_size(LabelSize::Small)
                                .tooltip(Tooltip::for_action_title_in(
                                    "Keep All Changes",
                                    &crate::KeepAllChanges,
                                    &focus,
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.decide_all(true, cx))),
                        ),
                )
            })
            .children(self.render_send_comments(cx));
        Some(toolbar)
    }

    fn render_empty(&self, files: &[ChangedFile]) -> impl IntoElement {
        let (title, description) = if files.is_empty() {
            (
                "Nothing to review",
                "What the agent changes appears here until you keep or undo it.",
            )
        } else {
            (
                "These changes cannot be shown",
                "Keep or undo them in the list of changed files in the agent panel.",
            )
        };
        v_flex()
            .size_full()
            .p_4()
            .gap_1()
            .items_center()
            .justify_center()
            .child(Label::new(title))
            .child(
                Label::new(description)
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
    }
}

fn hunk_ranges(buffer: &Entity<Buffer>, diff: &Entity<BufferDiff>, cx: &App) -> Vec<Range<Point>> {
    let buffer = buffer.read(cx);
    diff.read(cx)
        .snapshot(cx)
        .hunks(buffer)
        .map(|hunk| hunk.buffer_range.to_point(buffer))
        .collect()
}

/// The buttons on a change.
struct ReviewHunkRenderer(WeakEntity<ReviewView>);

impl DiffHunkRenderer for ReviewHunkRenderer {
    fn render_hunk_controls(
        &self,
        row: u32,
        _: &DiffHunkStatus,
        hunk_range: Range<editor::Anchor>,
        _: bool,
        editor: &Entity<Editor>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let review = self.0.upgrade()?;
        let can_decide = review.read(cx).can_decide(cx);
        let is_commentable = *editor == review.read(cx).rhs_editor(cx);
        let focus = editor.focus_handle(cx);
        let start = hunk_range.start;
        let decide = |keeps: bool| {
            let (review, editor) = (review.clone(), editor.clone());
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                review.update(cx, |review, cx| {
                    let hunk = review.hunk_at(&editor, start, cx);
                    review.decide(keeps, hunk.into_iter().collect(), None, window, cx);
                });
            }
        };
        Some(
            h_flex()
                .gap_0p5()
                .when(is_commentable, |this| {
                    let review = review.clone();
                    this.child(
                        IconButton::new(("comment", row as u64), IconName::Chat)
                            .size(ButtonSize::Compact)
                            .shape(ui::IconButtonShape::Square)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .aria_label("Comment")
                            .tooltip(Tooltip::for_action_title_in(
                                "Comment",
                                &crate::CommentOnChange,
                                &focus,
                            ))
                            .on_click(move |_, window, cx| {
                                review.update(cx, |review, cx| {
                                    review.start_comment(Some(hunk_range.clone()), window, cx)
                                })
                            }),
                    )
                })
                .when(can_decide, |this| {
                    this.child(
                        Button::new(("undo", row as u64), "Undo")
                            .size(ButtonSize::Compact)
                            .color(Color::Muted)
                            .tooltip(Tooltip::for_action_title_in(
                                "Undo Change",
                                &crate::UndoChange,
                                &focus,
                            ))
                            .on_click(decide(false)),
                    )
                    .child(
                        Button::new(("keep", row as u64), "Keep")
                            .size(ButtonSize::Compact)
                            .tooltip(Tooltip::for_action_title_in(
                                "Keep Change",
                                &crate::KeepChange,
                                &focus,
                            ))
                            .on_click(decide(true)),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_hunk_as_staged(&self, _: &DiffHunkStatus, _: &App) -> bool {
        false
    }
}

/// Adds the buttons for a whole file to its header, and the key bindings of the review.
struct ReviewAddon(WeakEntity<ReviewView>);

impl editor::Addon for ReviewAddon {
    fn extend_key_context(&self, context: &mut KeyContext, _: &App) {
        context.add("agent_diff");
    }

    fn render_buffer_header_actions(
        &self,
        buffer: &language::BufferSnapshot,
        _: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let review = self.0.upgrade()?;
        if !review.read(cx).can_decide(cx) {
            return None;
        }
        let id = buffer.remote_id();
        let button = |name: &'static str, icon: IconName, label: &'static str, keeps: bool| {
            let review = review.downgrade();
            IconButton::new((name, id.to_proto()), icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .aria_label(label)
                .tooltip(move |_, cx| {
                    if keeps {
                        Tooltip::simple(label, cx)
                    } else {
                        Tooltip::with_meta(label, None, UNDO_SCOPE, cx)
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    review
                        .update(cx, |review, cx| review.decide_file(keeps, id, cx))
                        .ok();
                })
        };
        Some(
            h_flex()
                .flex_none()
                .child(button(
                    "undo-file",
                    IconName::Undo,
                    "Undo Changes in This File",
                    false,
                ))
                .child(button(
                    "keep-file",
                    IconName::Check,
                    "Keep Changes in This File",
                    true,
                ))
                .into_any_element(),
        )
    }

    fn to_any(&self) -> &dyn Any {
        self
    }
}

impl EventEmitter<EditorEvent> for ReviewView {}

impl Focusable for ReviewView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.multibuffer.read(cx).is_empty() {
            self.focus_handle.clone()
        } else {
            self.editor.focus_handle(cx)
        }
    }
}

impl Item for ReviewView {
    type Event = EditorEvent;

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Diff).color(Color::Muted))
    }

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        "Review".into()
    }

    fn tab_content(&self, params: TabContentParams, _: &Window, _: &App) -> AnyElement {
        Label::new("Review")
            .color(params.text_color())
            .into_any_element()
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        Some(format!("Changes in “{}”", self.thread.read(cx).title(cx)).into())
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f)
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rhs_editor(cx)
            .update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn navigate(
        &mut self,
        data: Arc<dyn Any + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.rhs_editor(cx)
            .update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn set_nav_history(&mut self, history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.rhs_editor(cx)
            .update(cx, |editor, _| editor.set_nav_history(Some(history)));
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem),
    ) {
        self.editor
            .read(cx)
            .rhs_editor()
            .read(cx)
            .for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        let editor = self.editor.read(cx).rhs_editor().read(cx);
        let snapshot = self.multibuffer.read(cx).snapshot(cx);
        let position = editor.selections.newest_anchor().head();
        let (anchor, _) = snapshot.anchor_to_buffer_anchor(position)?;
        let buffer = self.multibuffer.read(cx).buffer(anchor.buffer_id)?;
        project::ProjectItem::project_path(buffer.read(cx), cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.multibuffer.read(cx).is_dirty(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.multibuffer.read(cx).has_conflict(cx)
    }

    fn can_save(&self, _: &App) -> bool {
        true
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.rhs_editor(cx)
            .update(cx, |editor, cx| editor.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        _: Entity<Project>,
        _: ProjectPath,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!("a review cannot be saved as a file")))
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.rhs_editor(cx)
            .update(cx, |editor, cx| editor.reload(project, window, cx))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.rhs_editor(cx).into())
        } else if type_id == TypeId::of::<SplittableEditor>() {
            Some(self.editor.clone().into())
        } else {
            None
        }
    }

    fn added_to_workspace(
        &mut self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.added_to_workspace(workspace, window, cx)
        });
    }
}

impl Render for ReviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let files = self.files(cx);
        let is_empty = self.multibuffer.read(cx).is_empty();
        v_flex()
            .key_context("AgentReview")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(|this, _: &crate::KeepChange, window, cx| {
                this.decide_selected(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::UndoChange, window, cx| {
                this.decide_selected(false, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::KeepAllChanges, _, cx| this.decide_all(true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &crate::UndoAllChanges, _, cx| this.decide_all(false, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::CommentOnChange, window, cx| {
                this.start_comment(None, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::SendComments, window, cx| {
                this.send_comments(window, cx)
            }))
            .child(div().flex_1().min_h_0().w_full().map(|this| {
                if is_empty {
                    this.child(self.render_empty(&files))
                } else {
                    this.child(self.editor.clone())
                }
            }))
    }
}

/// The controls of the review in the toolbar above it.
pub struct ReviewToolbar {
    review: Option<Entity<ReviewView>>,
    _subscription: Option<Subscription>,
}

impl ReviewToolbar {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            review: None,
            _subscription: None,
        }
    }
}

impl EventEmitter<ToolbarItemEvent> for ReviewToolbar {}

impl ToolbarItemView for ReviewToolbar {
    fn set_active_pane_item(
        &mut self,
        item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.review = item.and_then(|item| item.act_as::<ReviewView>(cx));
        self._subscription = self
            .review
            .as_ref()
            .map(|review| cx.observe(review, |_, _, cx| cx.notify()));
        if self.review.is_some() {
            ToolbarItemLocation::PrimaryRight
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl Render for ReviewToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().children(self.review.as_ref().and_then(|review| {
            review.update(cx, |review, cx| {
                Some(review.render_toolbar(cx)?.into_any_element())
            })
        }))
    }
}

impl ThreadView {
    /// Opens the review of all changed files, at the given one.
    pub(crate) fn open_review(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conflict = path.as_ref().filter(|path| {
            self.changed_files(cx).iter().any(|file| {
                file.path == **path && !matches!(file.content, ChangedContent::Text { .. })
            })
        });
        if let Some(path) = conflict {
            Self::open_file(&self.workspace, path.clone(), None, window, cx);
            return;
        }
        let (thread, workspace) = (cx.entity(), self.workspace.clone());
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    ReviewView::open(thread, path, workspace, window, cx)
                })
                .log_err();
        });
    }
}

/// The path of a commented file as the agent knows it.
pub(crate) fn shown_path(
    buffer: &Entity<Buffer>,
    thread: &ThreadView,
    cx: &App,
) -> Option<SharedString> {
    Some(thread.relative_path(&absolute_path(buffer, cx)?, cx))
}
