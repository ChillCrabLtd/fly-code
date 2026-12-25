//! Comments on changed lines, which are sent to the agent together.

use crate::{
    AgentPanel,
    composer::Draft,
    review::{ReviewView, shown_path},
};
use editor::{
    Editor,
    display_map::{BlockContext, BlockPlacement, BlockProperties, BlockStyle, CustomBlockId},
};
use gpui::{AnyElement, App, Context, Entity, Focusable as _, SharedString, WeakEntity, Window};
use language::{Buffer, Point, ToPoint as _};
use multi_buffer::{MultiBufferRow, MultiBufferSnapshot};
use std::{ops::Range, sync::Arc};
use ui::{KeyBinding, TintColor, Tooltip, prelude::*};

/// The comments that were not sent yet.
#[derive(Default)]
pub(crate) struct Comments {
    next_id: usize,
    comments: Vec<Comment>,
}

struct Comment {
    id: usize,
    buffer: Entity<Buffer>,
    range: Range<language::Anchor>,
    /// The commented lines as they were shown.
    quote: Quote,
    text: SharedString,
    /// Is set while the user writes.
    editor: Option<Entity<Editor>>,
    block: Option<CustomBlockId>,
}

/// A comment that waits in the session while its review is closed.
pub(crate) struct SavedComment {
    buffer: Entity<Buffer>,
    range: Range<language::Anchor>,
    quote: Quote,
    text: SharedString,
}

struct Quote {
    text: String,
    /// Whether the lines are marked as added and removed ones.
    is_diff: bool,
}

impl Comments {
    fn get(&self, id: usize) -> Option<&Comment> {
        self.comments.iter().find(|comment| comment.id == id)
    }

    fn get_mut(&mut self, id: usize) -> Option<&mut Comment> {
        self.comments.iter_mut().find(|comment| comment.id == id)
    }

    fn written(&self) -> impl Iterator<Item = &Comment> {
        self.comments
            .iter()
            .filter(|comment| !comment.text.is_empty())
    }

    /// Takes out all comments, to keep them for the next review.
    pub(crate) fn save(&mut self, cx: &App) -> Vec<SavedComment> {
        self.comments
            .drain(..)
            .filter_map(|comment| {
                let text = match &comment.editor {
                    Some(editor) => editor.read(cx).text(cx).trim().to_string().into(),
                    None => comment.text,
                };
                (!text.is_empty()).then_some(SavedComment {
                    buffer: comment.buffer,
                    range: comment.range,
                    quote: comment.quote,
                    text,
                })
            })
            .collect()
    }

    pub(crate) fn buffers(&self) -> Vec<Entity<Buffer>> {
        let mut buffers = Vec::new();
        for comment in &self.comments {
            if !buffers.contains(&comment.buffer) {
                buffers.push(comment.buffer.clone());
            }
        }
        buffers
    }

    pub(crate) fn ranges_in(&self, buffer: &Entity<Buffer>, cx: &App) -> Vec<Range<Point>> {
        self.comments
            .iter()
            .filter(|comment| comment.buffer == *buffer)
            .map(|comment| comment.points(cx))
            .collect()
    }
}

impl Comment {
    fn points(&self, cx: &App) -> Range<Point> {
        let buffer = self.buffer.read(cx);
        self.range.start.to_point(buffer)..self.range.end.to_point(buffer)
    }

    /// Where the lines are now, counted from 1.
    fn location(&self, cx: &App) -> String {
        let points = self.points(cx);
        let (first, mut last) = (points.start.row + 1, points.end.row + 1);
        if points.end.column == 0 && last > first {
            last -= 1;
        }
        if first == last {
            first.to_string()
        } else {
            format!("{first}-{last}")
        }
    }
}

impl ReviewView {
    /// Opens a box for a comment below some lines, or below the selection.
    pub(crate) fn start_comment(
        &mut self,
        hunk: Option<Range<editor::Anchor>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let review_editor = self.rhs_editor(cx);
        let multibuffer = review_editor.read(cx).buffer().clone();
        let snapshot = multibuffer.read(cx).snapshot(cx);
        let selection = review_editor.read(cx).selections.newest_anchor().range();
        let selection = multi_buffer::ToPoint::to_point(&selection.start, &snapshot)
            ..multi_buffer::ToPoint::to_point(&selection.end, &snapshot);
        let hunk = hunk.map(|hunk| {
            multi_buffer::ToPoint::to_point(&hunk.start, &snapshot)
                ..multi_buffer::ToPoint::to_point(&hunk.end, &snapshot)
        });
        let hunk = match hunk {
            Some(hunk) => {
                (selection.is_empty() || selection.end < hunk.start || selection.start > hunk.end)
                    .then_some(hunk)
            }
            None if selection.is_empty() => snapshot
                .diff_hunks()
                .find(|hunk| {
                    (hunk.row_range.start.0..hunk.row_range.end.0).contains(&selection.start.row)
                })
                .map(|hunk| {
                    Point::new(hunk.row_range.start.0, 0)..Point::new(hunk.row_range.end.0, 0)
                }),
            None => None,
        };
        let mut lines = hunk.unwrap_or(selection);
        lines.end = lines.end.min(snapshot.max_point());
        if lines.end.column == 0 && lines.end.row > lines.start.row {
            lines.end.row -= 1;
        }
        lines.start.column = 0;
        lines.end.column = snapshot.line_len(MultiBufferRow(lines.end.row));
        let quote = quote(&snapshot, lines.clone());
        let (start, end) = (
            snapshot.anchor_before(lines.start),
            snapshot.anchor_after(lines.end),
        );
        let (Some((buffer_start, _)), Some((buffer_end, _))) = (
            snapshot.anchor_to_buffer_anchor(start),
            snapshot.anchor_to_buffer_anchor(end),
        ) else {
            return;
        };
        let Some(buffer) = multibuffer
            .read(cx)
            .buffer(buffer_start.buffer_id)
            .filter(|_| buffer_start.buffer_id == buffer_end.buffer_id)
        else {
            return;
        };

        let comment = SavedComment {
            buffer,
            range: buffer_start..buffer_end,
            quote,
            text: SharedString::default(),
        };
        let id = self.show_comment(comment, end, cx);
        self.edit_comment(id, window, cx);
    }

    /// Shows the comments again that were not sent before the last review was closed.
    pub(crate) fn show_saved_comments(
        &mut self,
        comments: Vec<SavedComment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for comment in comments {
            let multibuffer = self.rhs_editor(cx).read(cx).buffer().clone();
            let position = multibuffer
                .read(cx)
                .snapshot(cx)
                .anchor_in_buffer(comment.range.end);
            if let Some(position) = position {
                self.show_comment(comment, position, cx);
            }
        }
        self.sync(window, cx);
    }

    fn show_comment(
        &mut self,
        comment: SavedComment,
        position: editor::Anchor,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.comments.next_id;
        self.comments.next_id += 1;
        let this = cx.weak_entity();
        let block = self.rhs_editor(cx).update(cx, |editor, cx| {
            editor.insert_blocks(
                [BlockProperties {
                    placement: BlockPlacement::Below(position),
                    height: Some(3),
                    style: BlockStyle::Sticky,
                    render: Arc::new(move |cx| render_comment(&this, id, cx)),
                    priority: 0,
                }],
                None,
                cx,
            )
        });
        self.comments.comments.push(Comment {
            id,
            buffer: comment.buffer,
            range: comment.range,
            quote: comment.quote,
            text: comment.text,
            editor: None,
            block: block.first().copied(),
        });
        id
    }

    fn edit_comment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = self.comments.get_mut(id) else {
            return;
        };
        let text = comment.text.clone();
        let editor = cx.new(|cx| {
            let mut editor = Editor::auto_height(1, 10, window, cx);
            editor.set_placeholder_text("What should the agent change here?", window, cx);
            editor.set_soft_wrap();
            editor.set_show_gutter(false, cx);
            editor.set_show_wrap_guides(false, cx);
            editor.set_show_indent_guides(false, cx);
            editor.set_text(text.to_string(), window, cx);
            editor.move_to_end(&Default::default(), window, cx);
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        comment.editor = Some(editor);
        cx.notify();
    }

    fn finish_comment(
        &mut self,
        id: usize,
        accept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(comment) = self.comments.get_mut(id) else {
            return;
        };
        if let Some(editor) = comment.editor.take()
            && accept
        {
            comment.text = editor.read(cx).text(cx).trim().to_string().into();
        }
        if comment.text.is_empty() {
            self.remove_comment(id, window, cx);
        }
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn remove_comment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let block = self.comments.get(id).and_then(|comment| comment.block);
        self.comments.comments.retain(|comment| comment.id != id);
        self.remove_blocks(block, cx);
        self.sync(window, cx);
    }

    fn remove_blocks(
        &self,
        blocks: impl IntoIterator<Item = CustomBlockId>,
        cx: &mut Context<Self>,
    ) {
        let blocks = blocks.into_iter().collect();
        self.rhs_editor(cx)
            .update(cx, |editor, cx| editor.remove_blocks(blocks, None, cx));
    }

    /// Sends all comments as one message. If the agent works, it gets them afterwards.
    pub(crate) fn send_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unfinished = self
            .comments
            .comments
            .iter()
            .filter(|comment| comment.editor.is_some())
            .map(|comment| comment.id)
            .collect::<Vec<_>>();
        for id in unfinished {
            self.finish_comment(id, true, window, cx);
        }
        if self.comments.written().next().is_none() {
            return;
        }
        let text = self.comments_message(cx);
        let blocks = self
            .comments
            .comments
            .drain(..)
            .filter_map(|comment| comment.block)
            .collect::<Vec<_>>();
        self.remove_blocks(blocks, cx);
        self.sync(window, cx);
        let workspace = self.thread.update(cx, |thread, cx| {
            let draft = Draft {
                text,
                attachments: Vec::new(),
            };
            thread.send_or_queue(draft, window, cx);
            thread.workspace.clone()
        });
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    workspace.open_panel::<AgentPanel>(window, cx)
                })
                .ok();
        });
    }

    fn comments_message(&self, cx: &App) -> String {
        let thread = self.thread.read(cx);
        let mut comments = self
            .comments
            .written()
            .filter_map(|comment| {
                let path = shown_path(&comment.buffer, thread, cx)?;
                Some((path, comment.points(cx).start, comment))
            })
            .collect::<Vec<_>>();
        comments.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        let mut message = match comments.len() {
            1 => "I have a comment on your changes:".to_string(),
            count => format!("I have {count} comments on your changes:"),
        };
        for (path, _, comment) in comments {
            let fence = if comment.quote.text.contains("```") {
                "````"
            } else {
                "```"
            };
            let language = if comment.quote.is_diff {
                "diff"
            } else {
                path.rsplit_once('.').map_or("", |(_, extension)| extension)
            };
            message.push_str(&format!(
                "\n\n`{path}:{}`\n{fence}{language}\n{}\n{fence}\n{}",
                comment.location(cx),
                comment.quote.text,
                comment.text
            ));
        }
        message
    }

    pub(crate) fn render_send_comments(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let count = self.comments.written().count();
        if count == 0 {
            return None;
        }
        let label = match count {
            1 => "Send 1 Comment".to_string(),
            count => format!("Send {count} Comments"),
        };
        let tooltip = if self.thread.read(cx).is_running(cx) {
            "Send the Comments When the Agent Is Done"
        } else {
            "Send the Comments to the Agent"
        };
        Some(
            Button::new("send-comments", label)
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Tinted(TintColor::Accent))
                .tooltip(Tooltip::for_action_title_in(
                    tooltip,
                    &crate::SendComments,
                    &self.focus_handle(cx),
                ))
                .on_click(cx.listener(|this, _, window, cx| this.send_comments(window, cx)))
                .into_any_element(),
        )
    }
}

fn quote(snapshot: &MultiBufferSnapshot, lines: Range<Point>) -> Quote {
    let text = snapshot
        .text_for_range(lines.start..lines.end)
        .collect::<String>();
    let signs = snapshot
        .row_infos(MultiBufferRow(lines.start.row))
        .take((lines.end.row - lines.start.row + 1) as usize)
        .map(|row| match row.diff_status {
            Some(status) if status.is_deleted() => '-',
            Some(_) => '+',
            None => ' ',
        })
        .collect::<Vec<_>>();
    let is_diff = signs.iter().any(|sign| *sign != ' ');
    if !is_diff {
        return Quote { text, is_diff };
    }
    let lines = text
        .split('\n')
        .zip(signs)
        .map(|(line, sign)| format!("{sign}{line}"))
        .collect::<Vec<_>>();
    Quote {
        text: lines.join("\n"),
        is_diff,
    }
}

fn render_comment(
    review: &WeakEntity<ReviewView>,
    id: usize,
    context: &mut BlockContext,
) -> AnyElement {
    let left = context.margins.gutter.full_width();
    let cx = &mut *context.app;
    let Some((text, editor)) = review.upgrade().and_then(|review| {
        let comment = review.read(cx).comments.get(id)?;
        Some((comment.text.clone(), comment.editor.clone()))
    }) else {
        return div().into_any_element();
    };
    let colors = cx.theme().colors();
    let on_click = |change: fn(&mut ReviewView, usize, &mut Window, &mut Context<ReviewView>)| {
        let review = review.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            review
                .update(cx, |review, cx| change(review, id, window, cx))
                .ok();
        }
    };
    let card = v_flex()
        .w_full()
        .max_w(rems_from_px(640_f32))
        .rounded_lg()
        .border_1()
        .bg(colors.elevated_surface_background)
        .text_ui(cx);
    let card = match editor {
        Some(editor) => {
            let focus = editor.focus_handle(cx);
            let is_empty = editor.read(cx).text(cx).trim().is_empty();
            let (accept, cancel) = (review.clone(), review.clone());
            card.border_color(colors.border_focused)
                .key_context("AgentComment")
                .on_action(move |_: &menu::Confirm, window, cx| {
                    accept
                        .update(cx, |review, cx| review.finish_comment(id, true, window, cx))
                        .ok();
                })
                .on_action(move |_: &menu::Cancel, window, cx| {
                    cancel
                        .update(cx, |review, cx| {
                            review.finish_comment(id, false, window, cx)
                        })
                        .ok();
                })
                .child(div().px_2p5().pt_2().child(editor))
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .p_1p5()
                        .gap_1()
                        .child(
                            Button::new(("cancel-comment", id), "Cancel")
                                .label_size(LabelSize::Small)
                                .color(Color::Muted)
                                .key_binding(
                                    KeyBinding::for_action_in(&menu::Cancel, &focus, cx)
                                        .size(rems_from_px(11_f32)),
                                )
                                .on_click(on_click(|review, id, window, cx| {
                                    review.finish_comment(id, false, window, cx)
                                })),
                        )
                        .child(
                            Button::new(("accept-comment", id), "Comment")
                                .label_size(LabelSize::Small)
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .disabled(is_empty)
                                .key_binding(
                                    KeyBinding::for_action_in(&menu::Confirm, &focus, cx)
                                        .size(rems_from_px(11_f32)),
                                )
                                .on_click(on_click(|review, id, window, cx| {
                                    review.finish_comment(id, true, window, cx)
                                })),
                        ),
                )
        }
        None => card.border_color(colors.border_variant).child(
            h_flex()
                .group("comment")
                .w_full()
                .pl_2p5()
                .pr_1()
                .py_1()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .py_0p5()
                        .child(Label::new(text).size(LabelSize::Default)),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .child(
                            IconButton::new(("edit-comment", id), IconName::Pencil)
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Muted)
                                .aria_label("Edit Comment")
                                .tooltip(Tooltip::text("Edit Comment"))
                                .on_click(on_click(ReviewView::edit_comment)),
                        )
                        .child(
                            IconButton::new(("remove-comment", id), IconName::Close)
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Muted)
                                .aria_label("Remove Comment")
                                .tooltip(Tooltip::text("Remove Comment"))
                                .on_click(on_click(ReviewView::remove_comment)),
                        ),
                ),
        ),
    };
    div()
        .w_full()
        .pl(left)
        .pr_4()
        .py_1()
        .block_mouse_except_scroll()
        .child(card)
        .into_any_element()
}
