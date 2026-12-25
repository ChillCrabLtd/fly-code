//! Shows in the editor what the agent reads and edits, for as long as the user only watches.
//!
//! The files open in the preview tab, and the focus stays where it is. Following ends as soon as
//! the user takes over: by scrolling, clicking or typing in the editor, or by going to another tab.

use crate::{AgentPanel, ToggleFollow, View, thread_view::ThreadView};
use editor::{Editor, EditorEvent, RowHighlightOptions, display_map::ToDisplayPoint as _};
use gpui::{App, Context, Entity, Focusable as _, Hsla, Subscription, WeakEntity, Window};
use language::{Point, ToPoint as _};
use multi_buffer::MultiBufferRow;
use project::AgentLocation;
use ui::{Tooltip, prelude::*};
use workspace::{Pane, Workspace};

/// How many lines are shown above the place where the agent is.
const LINES_ABOVE: u32 = 8;

/// Marks the line where the agent is.
enum FollowedLine {}

/// Whether the user follows a session, and where that has led.
#[derive(Default)]
pub(crate) struct Follow {
    is_on: bool,
    /// Where the agent was seen last in the current turn.
    location: Option<AgentLocation>,
    editor: Option<FollowedEditor>,
}

/// The editor that shows what the agent does.
struct FollowedEditor {
    editor: WeakEntity<Editor>,
    pane: WeakEntity<Pane>,
    /// Where the editor was scrolled to for the agent. Any other position is the user's.
    scroll_position: gpui::Point<f64>,
    _subscription: Subscription,
}

pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &ToggleFollow, window, cx| {
            let Some(panel) = workspace.panel::<AgentPanel>(cx) else {
                return;
            };
            if let View::Thread(thread) = &panel.read(cx).view {
                let thread = thread.clone();
                window.defer(cx, move |window, cx| {
                    thread.update(cx, |thread, cx| thread.toggle_follow(window, cx))
                });
            }
        });
    })
    .detach();
}

impl ThreadView {
    pub(crate) fn toggle_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow.is_on {
            self.stop_following(cx);
            return;
        }
        self.follow.is_on = true;
        self.composer.focus_handle(cx).focus(window, cx);
        self.show_agent_location(window, cx);
        cx.notify();
    }

    fn stop_following(&mut self, cx: &mut Context<Self>) {
        self.follow.is_on = false;
        self.unmark_line(cx);
        self.follow.editor = None;
        cx.notify();
    }

    /// The agent is nowhere once its turn is over.
    pub(crate) fn forget_agent_location(&mut self, cx: &mut Context<Self>) {
        self.follow.location = None;
        self.unmark_line(cx);
    }

    fn unmark_line(&self, cx: &mut Context<Self>) {
        let editor = self
            .follow
            .editor
            .as_ref()
            .and_then(|followed| followed.editor.upgrade());
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| {
                editor.clear_row_highlights::<FollowedLine>();
                cx.notify();
            });
        }
    }

    pub(crate) fn agent_moved(
        &mut self,
        location: AgentLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow.location = Some(location);
        if self.follow.is_on {
            self.show_agent_location(window, cx);
        }
    }

    /// Opens the place where the agent was seen last. A location without a line counts as the first
    /// one, which says nothing new about a file that is shown already.
    fn show_agent_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(location) = self.follow.location.clone() else {
            return;
        };
        let (Some(workspace), Some(buffer)) = (self.workspace.upgrade(), location.buffer.upgrade())
        else {
            return;
        };
        let pane = match &self.follow.editor {
            None => Some(workspace.read(cx).active_pane().clone()),
            Some(followed) => followed.pane.upgrade().filter(|pane| {
                let active = pane.read(cx).active_item();
                active.is_some_and(|item| item.item_id() == followed.editor.entity_id())
            }),
        };
        let pane = pane.filter(|pane| !pane.focus_handle(cx).contains_focused(window, cx));
        let Some(pane) = pane else {
            self.stop_following(cx);
            return;
        };

        let row = location.position.to_point(&buffer.read(cx).snapshot()).row;
        let is_shown = self
            .follow
            .editor
            .as_ref()
            .and_then(|followed| followed.editor.upgrade())
            .and_then(|editor| editor.read(cx).buffer().read(cx).as_singleton())
            .is_some_and(|shown| shown == buffer);
        if is_shown && row == 0 {
            return;
        }
        self.unmark_line(cx);
        let editor = workspace.update(cx, |workspace, cx| {
            pane.update(cx, |pane, _| pane.disable_history());
            let editor = workspace.open_project_item::<Editor>(
                Some(pane.clone()),
                buffer.clone(),
                false,
                false,
                true,
                true,
                window,
                cx,
            );
            pane.update(cx, |pane, _| pane.enable_history());
            editor
        });
        let scroll_position = editor.update(cx, |editor, cx| {
            show_row(editor, row, window, cx);
            editor.scroll_position(cx)
        });
        self.follow.editor = Some(FollowedEditor {
            _subscription: cx.subscribe(&editor, Self::handle_followed_editor_event),
            editor: editor.downgrade(),
            pane: pane.downgrade(),
            scroll_position,
        });
        cx.notify();
    }

    fn handle_followed_editor_event(
        &mut self,
        editor: Entity<Editor>,
        event: &EditorEvent,
        cx: &mut Context<Self>,
    ) {
        let is_taken_over = match event {
            EditorEvent::FocusedIn
            | EditorEvent::SelectionsChanged
            | EditorEvent::InputHandled { .. } => true,
            EditorEvent::ScrollPositionChanged => {
                let position = editor.update(cx, |editor, cx| editor.scroll_position(cx));
                self.follow
                    .editor
                    .as_ref()
                    .is_some_and(|followed| followed.scroll_position != position)
            }
            _ => false,
        };
        if is_taken_over {
            self.stop_following(cx);
        }
    }

    /// The switch next to what the agent is doing.
    pub(crate) fn render_follow_switch(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let is_on = self.follow.is_on;
        let label = if is_on {
            "Stop Following the Agent"
        } else {
            "Follow the Agent in the Editor"
        };
        Button::new("follow-agent", "Follow")
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .selected_label_color(Color::Accent)
            .start_icon(
                Icon::new(IconName::Eye)
                    .size(IconSize::Small)
                    .color(if is_on { Color::Accent } else { Color::Muted }),
            )
            .toggle_state(is_on)
            .aria_label(label)
            .tooltip(move |_, cx| Tooltip::for_action(label, &ToggleFollow, cx))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_follow(window, cx)))
    }
}

/// Marks the row and scrolls to it, unless it is well in view.
fn show_row(editor: &mut Editor, row: u32, window: &mut Window, cx: &mut Context<Editor>) {
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let start = Point::new(row, 0);
    let end = Point::new(row, snapshot.line_len(MultiBufferRow(row)));
    editor.highlight_rows::<FollowedLine>(
        snapshot.anchor_before(start)..snapshot.anchor_after(end),
        followed_line_color,
        RowHighlightOptions {
            include_gutter: true,
            ..Default::default()
        },
        cx,
    );

    let display_snapshot = editor.display_snapshot(cx);
    let display_row = f64::from(start.to_display_point(&display_snapshot).row().0);
    let top = editor.scroll_position(cx).y;
    let is_in_view = editor.visible_line_count().is_some_and(|lines| {
        let margin = (lines / 5.).min(3.);
        display_row >= top && display_row + 1. <= top + lines - margin
    });
    if !is_in_view {
        let above = editor
            .visible_line_count()
            .map_or(LINES_ABOVE, |lines| LINES_ABOVE.min((lines / 3.) as u32));
        let top = (display_row - f64::from(above)).max(0.);
        editor.set_scroll_position(gpui::point(0., top), window, cx);
    }
}

fn followed_line_color(cx: &App) -> Hsla {
    cx.theme().colors().text_accent.opacity(0.14)
}
