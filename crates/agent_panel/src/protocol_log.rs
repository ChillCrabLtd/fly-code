//! A tab with the messages between the app and an agent, for finding out why something goes wrong.

use crate::{AgentPanel, thread_view::ThreadView};
use agent_servers::{AgentRun, LogEntry, LogEntryKind, agent_runs};
use collections::HashSet;
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FollowMode, ListAlignment, ListState, SharedString, Subscription, Task, WeakEntity, Window,
    actions, list, px,
};
use project::{AgentId, Project};
use std::{collections::VecDeque, time::Duration};
use ui::{ContextMenu, PopoverMenu, Tooltip, WithScrollbar as _, prelude::*};
use workspace::{Item, Workspace};

/// How many messages the tab holds. The log itself keeps no more either.
const MAX_ENTRIES: usize = 2000;
/// How much text the messages in the tab have together.
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// How much of a message is drawn. Copying takes all of it.
const MAX_SHOWN_BYTES: usize = 12 * 1024;
/// How close to its end the list counts as being there.
const NEAR_END: Pixels = px(24.);

actions!(
    agent_protocol_log,
    [
        /// Copies the selected message.
        CopyMessage,
        /// Shows or hides the content of the selected message.
        ToggleMessage,
        /// Moves the focus to the filter.
        FocusFilter,
    ]
);

pub(crate) struct ProtocolLogView {
    agent: AgentId,
    agent_name: SharedString,
    project: WeakEntity<Project>,
    run: Option<AgentRun>,
    entries: VecDeque<LogEntry>,
    /// The numbers of the messages that match the filter, in their order.
    matches: Vec<u64>,
    /// The numbers of the messages whose content is shown.
    expanded: HashSet<u64>,
    selected: Option<u64>,
    only_errors: bool,
    filter: Entity<Editor>,
    list: ListState,
    focus_handle: FocusHandle,
    read_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AgentPanel {
    /// Opens the log of an agent next to the files, or goes to it if it is open.
    pub(crate) fn show_protocol_log(
        &self,
        agent: AgentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.connections.read(cx).agent_name(&agent, cx);
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    ProtocolLogView::open(agent, name, &project, workspace, window, cx)
                })
                .ok();
        });
    }
}

impl ThreadView {
    pub(crate) fn show_protocol_log(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (agent, name) = (self.agent().clone(), self.agent_name.clone());
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    ProtocolLogView::open(agent, name, &project, workspace, window, cx)
                })
                .ok();
        });
    }
}

impl ProtocolLogView {
    fn open(
        agent: AgentId,
        agent_name: SharedString,
        project: &Entity<Project>,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let open = workspace
            .items_of_type::<Self>(cx)
            .find(|view| view.read(cx).agent == agent);
        let view = match open {
            Some(view) => {
                workspace.activate_item(&view, true, true, window, cx);
                view
            }
            None => {
                let project = project.downgrade();
                let view = cx.new(|cx| Self::new(agent, agent_name, project, window, cx));
                workspace.add_item_to_active_pane(Box::new(view.clone()), None, true, window, cx);
                view
            }
        };
        view.update(cx, |view, cx| {
            let latest = view.runs(cx).into_iter().next();
            view.show_run(latest, cx);
        });
    }

    fn new(
        agent: AgentId,
        agent_name: SharedString,
        project: WeakEntity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Filter by method or content", window, cx);
            editor.set_text_style_refinement(gpui::TextStyleRefinement {
                font_size: Some(TextSize::Small.rems(cx).into()),
                ..Default::default()
            });
            editor
        });
        let subscription = cx.subscribe(&filter, |this, _, event, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                this.update_matches(cx);
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            agent,
            agent_name,
            project,
            run: None,
            entries: VecDeque::new(),
            matches: Vec::new(),
            expanded: HashSet::default(),
            selected: None,
            only_errors: false,
            filter,
            list,
            focus_handle: cx.focus_handle(),
            read_task: Task::ready(()),
            _subscriptions: vec![subscription],
        }
    }

    fn runs(&self, cx: &App) -> Vec<AgentRun> {
        self.project
            .upgrade()
            .map(|project| agent_runs(&self.agent, &project, cx))
            .unwrap_or_default()
    }

    fn show_run(&mut self, run: Option<AgentRun>, cx: &mut Context<Self>) {
        let is_shown = match (&self.run, &run) {
            (Some(shown), Some(run)) => shown.is_same_as(run),
            _ => false,
        };
        if is_shown {
            return;
        }
        self.entries.clear();
        self.expanded.clear();
        self.selected = None;
        self.run = run;
        self.update_matches(cx);
        let Some(run) = self.run.clone() else {
            self.read_task = Task::ready(());
            return;
        };
        let (sender, receiver) = async_channel::bounded(1);
        let read = cx.background_spawn(async move {
            let mut reader = run.read();
            while let Some(entries) = reader.next().await {
                if sender.send(entries).await.is_err() {
                    break;
                }
            }
        });
        self.read_task = cx.spawn(async move |this, cx| {
            let _read = read;
            while let Ok(entries) = receiver.recv().await {
                if this.update(cx, |this, cx| this.add(entries, cx)).is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        });
    }

    fn add(&mut self, entries: Vec<LogEntry>, cx: &mut Context<Self>) {
        if self.is_at_end() {
            self.list.set_follow_mode(FollowMode::Tail);
        }
        let query = self.query(cx);
        let old_count = self.matches.len();
        for entry in entries {
            if self.is_match(&entry, &query) {
                self.matches.push(entry.number);
            }
            self.entries.push_back(entry);
        }
        let added = self.matches.len() - old_count;
        self.list.splice(old_count..old_count, added);

        let mut length = 0;
        let kept = self
            .entries
            .iter()
            .rev()
            .take(MAX_ENTRIES)
            .take_while(|entry| {
                length += entry.body.len();
                length <= MAX_TOTAL_BYTES
            })
            .count();
        self.entries.drain(..self.entries.len() - kept);
        let first = self.entries.front().map_or(0, |entry| entry.number);
        let gone = self.matches.partition_point(|number| *number < first);
        if gone > 0 {
            self.matches.drain(..gone);
            self.list.splice(0..gone, 0);
            self.expanded.retain(|number| *number >= first);
            self.selected = self.selected.filter(|number| *number >= first);
        }
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.filter.read(cx).text(cx).trim().to_lowercase()
    }

    fn is_match(&self, entry: &LogEntry, query: &str) -> bool {
        (!self.only_errors || entry.is_error || entry.kind == LogEntryKind::Output)
            && (query.is_empty()
                || entry.method.to_lowercase().contains(query)
                || entry.body.to_lowercase().contains(query))
    }

    fn update_matches(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.matches = self
            .entries
            .iter()
            .filter(|entry| self.is_match(entry, &query))
            .map(|entry| entry.number)
            .collect();
        self.list.reset(self.matches.len());
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    fn entry(&self, number: u64) -> Option<&LogEntry> {
        let first = self.entries.front()?.number;
        self.entries.get(number.checked_sub(first)? as usize)
    }

    fn is_at_end(&self) -> bool {
        let distance =
            self.list.max_offset_for_scrollbar().y + self.list.scroll_px_offset_for_scrollbar().y;
        distance < NEAR_END
    }

    /// Shows or hides the content of a message, which stays where it is on the screen.
    fn toggle(&mut self, number: u64, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Normal);
        if !self.expanded.remove(&number) {
            self.expanded.insert(number);
        }
        if let Ok(index) = self.matches.binary_search(&number) {
            self.list.remeasure_items(index..index + 1);
        }
        cx.notify();
    }

    fn select_by(&mut self, offset: isize, cx: &mut Context<Self>) {
        let Some(last) = self.matches.len().checked_sub(1) else {
            return;
        };
        let index = match self
            .selected
            .and_then(|number| self.matches.binary_search(&number).ok())
        {
            Some(index) => index.saturating_add_signed(offset).min(last),
            None => last,
        };
        self.selected = Some(self.matches[index]);
        self.list.scroll_to_reveal_item(index);
        cx.notify();
    }

    fn copy(&self, number: u64, cx: &mut App) {
        if let Some(entry) = self.entry(number) {
            cx.write_to_clipboard(ClipboardItem::new_string(as_text(entry)));
        }
    }

    fn copy_all(&self, cx: &mut App) {
        let text = self
            .matches
            .iter()
            .filter_map(|number| Some(as_text(self.entry(*number)?)))
            .collect::<Vec<_>>()
            .join("\n\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let runs = self.runs(cx);
        let is_latest = match (&self.run, runs.first()) {
            (Some(shown), Some(latest)) => shown.is_same_as(latest),
            _ => true,
        };
        let count = self.matches.len();
        h_flex()
            .w_full()
            .flex_none()
            .h(rems_from_px(36_f32))
            .px_2()
            .gap_1p5()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(rems_from_px(24_f32))
                    .px_1p5()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().editor_background)
                    .child(
                        Icon::new(IconName::MagnifyingGlass)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1().min_w_0().child(self.filter.clone())),
            )
            .when(runs.len() > 1, |this| {
                let view = cx.weak_entity();
                this.child(
                    PopoverMenu::new("log-run")
                        .trigger_with_tooltip(
                            Button::new(
                                "log-run-trigger",
                                if is_latest {
                                    "Latest Run"
                                } else {
                                    "Previous Run"
                                },
                            )
                            .label_size(LabelSize::Small)
                            .end_icon(
                                Icon::new(IconName::ChevronDown)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            ),
                            Tooltip::text("Choose Which Run of the Agent to Show"),
                        )
                        .menu(move |window, cx| {
                            let (view, runs) = (view.clone(), runs.clone());
                            Some(ContextMenu::build(window, cx, |menu, _, _| {
                                runs.into_iter().fold(menu, |menu, run| {
                                    let view = view.clone();
                                    let time = local_time(run.started_at, false);
                                    menu.entry(format!("Started at {time}"), None, move |_, cx| {
                                        view.update(cx, |view, cx| {
                                            view.show_run(Some(run.clone()), cx)
                                        })
                                        .ok();
                                    })
                                })
                            }))
                        }),
                )
            })
            .child(
                IconButton::new("only-errors", IconName::Warning)
                    .icon_size(IconSize::Small)
                    .toggle_state(self.only_errors)
                    .aria_label("Only Errors")
                    .tooltip(Tooltip::text("Only Errors and Error Output"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.only_errors = !this.only_errors;
                        this.update_matches(cx);
                    })),
            )
            .child(
                IconButton::new("copy-log", IconName::Copy)
                    .icon_size(IconSize::Small)
                    .disabled(count == 0)
                    .aria_label("Copy All")
                    .tooltip(Tooltip::text("Copy All Shown Messages"))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_all(cx))),
            )
    }

    fn render_entry(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self
            .matches
            .get(index)
            .and_then(|number| self.entry(*number))
        else {
            return div().into_any_element();
        };
        let number = entry.number;
        let is_expanded = self.expanded.contains(&number);
        let is_selected = self.selected == Some(number);
        let (icon, tooltip) = match (entry.kind, entry.is_from_agent) {
            (LogEntryKind::Output, _) => (IconName::Terminal, "Error Output of the Agent"),
            (LogEntryKind::Request, true) => (IconName::ArrowLeft, "Request from the Agent"),
            (LogEntryKind::Request, false) => (IconName::ArrowRight, "Request to the Agent"),
            (LogEntryKind::Response, true) => (IconName::ArrowLeft, "Answer of the Agent"),
            (LogEntryKind::Response, false) => (IconName::ArrowRight, "Answer to the Agent"),
            (LogEntryKind::Notification, true) => (IconName::ArrowLeft, "Message from the Agent"),
            (LogEntryKind::Notification, false) => (IconName::ArrowRight, "Message to the Agent"),
        };
        let color = if entry.is_error {
            Color::Error
        } else if entry.kind == LogEntryKind::Output {
            Color::Warning
        } else {
            Color::Muted
        };
        let kind = match entry.kind {
            LogEntryKind::Response if entry.is_error => Some("error"),
            LogEntryKind::Response => Some("answer"),
            _ => None,
        };
        let colors = cx.theme().colors();
        let hover = colors.ghost_element_hover;
        let has_body = !entry.body.is_empty();
        let line = h_flex()
            .id(("log-entry", number as usize))
            .group("log-entry")
            .w_full()
            .min_h(rems_from_px(26_f32))
            .px_2()
            .gap_2()
            .when(is_selected, |this| this.bg(colors.ghost_element_selected))
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.selected = Some(number);
                if has_body {
                    this.toggle(number, cx);
                }
                cx.notify();
            }))
            .child(
                Icon::new(if is_expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(IconSize::XSmall)
                .color(if has_body {
                    Color::Muted
                } else {
                    Color::Hidden
                }),
            )
            .child(
                Label::new(local_time(entry.time, true))
                    .size(LabelSize::Small)
                    .buffer_font(cx)
                    .color(Color::Muted),
            )
            .child(
                div()
                    .id(("log-direction", number as usize))
                    .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                    .tooltip(Tooltip::text(tooltip)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        Label::new(entry.method.clone())
                            .size(LabelSize::Small)
                            .color(if entry.is_error {
                                Color::Error
                            } else {
                                Color::Default
                            }),
                    )
                    .children(kind.map(|kind| {
                        Label::new(kind)
                            .size(LabelSize::Small)
                            .color(if entry.is_error {
                                Color::Error
                            } else {
                                Color::Muted
                            })
                    }))
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(entry.summary.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    ),
            )
            .children(entry.duration.map(|duration| {
                Label::new(format_duration(duration))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
            }))
            .child(
                IconButton::new(("copy-entry", number as usize), IconName::Copy)
                    .icon_size(IconSize::XSmall)
                    .icon_color(Color::Muted)
                    .size(ButtonSize::Compact)
                    .when(!is_selected, |this| this.visible_on_hover("log-entry"))
                    .aria_label("Copy Message")
                    .tooltip(Tooltip::for_action_title("Copy Message", &CopyMessage))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy(number, cx);
                    })),
            );
        v_flex()
            .w_full()
            .child(line)
            .when(is_expanded, |this| {
                let end = entry.body.floor_char_boundary(MAX_SHOWN_BYTES);
                let mut body = entry.body[..end].to_string();
                if end < entry.body.len() {
                    body.push_str("\n[Copy the message to see the rest]");
                }
                this.child(
                    div().w_full().pl_7().pr_2().pt_0p5().pb_2().child(
                        div()
                            .w_full()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border_variant)
                            .bg(colors.editor_background)
                            .child(Label::new(body).size(LabelSize::Small).buffer_font(cx)),
                    ),
                )
            })
            .into_any_element()
    }
}

/// The text of a message for the clipboard. Secrets are hidden in it, as on the screen.
fn as_text(entry: &LogEntry) -> String {
    let direction = match (entry.kind, entry.is_from_agent) {
        (LogEntryKind::Output, _) => "stderr",
        (_, true) => "from agent",
        (_, false) => "to agent",
    };
    let kind = match entry.kind {
        LogEntryKind::Request => "request",
        LogEntryKind::Response if entry.is_error => "error",
        LogEntryKind::Response => "answer",
        LogEntryKind::Notification => "notification",
        LogEntryKind::Output => "output",
    };
    let time = local_time(entry.time, true);
    format!(
        "{time} {direction}, {kind}: {}\n{}",
        entry.method, entry.body
    )
}

fn local_time(time: chrono::DateTime<chrono::Utc>, is_exact: bool) -> String {
    let format = if is_exact { "%H:%M:%S%.3f" } else { "%H:%M:%S" };
    time.with_timezone(&chrono::Local)
        .format(format)
        .to_string()
}

fn format_duration(duration: Duration) -> String {
    match duration.as_millis() {
        millis @ 0..1000 => format!("{millis} ms"),
        _ => format!("{:.1} s", duration.as_secs_f32()),
    }
}

impl EventEmitter<()> for ProtocolLogView {}

impl Focusable for ProtocolLogView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for ProtocolLogView {
    type Event = ();

    fn to_item_events(_: &Self::Event, _: &mut dyn FnMut(workspace::item::ItemEvent)) {}

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::ListTree))
    }

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        format!("Log of {}", self.agent_name).into()
    }

    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        Some(format!("Protocol messages of {}", self.agent_name).into())
    }
}

impl Render for ProtocolLogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = if self.run.is_none() {
            Some("The agent was not started in this window yet")
        } else if self.entries.is_empty() {
            Some("No messages yet")
        } else if self.matches.is_empty() {
            Some("No messages match")
        } else {
            None
        };
        v_flex()
            .key_context("AgentProtocolLog")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.select_by(1, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.select_by(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleMessage, _, cx| {
                if let Some(number) = this.selected {
                    this.toggle(number, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyMessage, _, cx| {
                if let Some(number) = this.selected {
                    this.copy(number, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                this.filter.focus_handle(cx).focus(window, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                if this.filter.focus_handle(cx).contains_focused(window, cx) {
                    this.filter
                        .update(cx, |filter, cx| filter.clear(window, cx));
                    this.focus_handle.focus(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_toolbar(cx))
            .child(match message {
                Some(message) => h_flex()
                    .flex_1()
                    .justify_center()
                    .child(
                        Label::new(message)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .into_any_element(),
                None => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .py_1()
                    .child(list(self.list.clone(), cx.processor(Self::render_entry)).size_full())
                    .vertical_scrollbar_for(&self.list, window, cx)
                    .into_any_element(),
            })
    }
}
