//! The menu in the header with all sessions: those that are open here, those in other windows and
//! the earlier ones that the agents still know.

use crate::{
    AgentPanel, OpenSessions, View,
    attention::SessionState,
    connections::HistoryState,
    registry::{OpenSession, SessionRegistry},
    thread_view::ThreadView,
    welcome,
};
use acp_thread::AgentSessionInfo;
use agent_client_protocol::v2::schema as acp_v2;
use chrono::Utc;
use editor::Editor;
use fuzzy_nucleo::{StringMatchCandidate, StringMatchOptions, match_strings};
use gpui::{
    Anchor, AnyElement, App, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, PromptLevel, SharedString, Subscription, Task, WeakEntity, Window, actions,
};
use picker::{Picker, PickerDelegate, ScrollBehavior};
use project::AgentId;
use std::sync::Arc;
use ui::{
    CommonAnimationExt as _, HighlightedLabel, Indicator, ListItem, ListItemSpacing, ListSubHeader,
    PopoverMenu, Tooltip, prelude::*,
};

const MENU_WIDTH: Rems = Rems(23.);
const LIST_HEIGHT: Rems = Rems(26.);

actions!(
    agent_sessions,
    [
        /// Stops what the agent does in the selected session.
        StopSession,
        /// Gives the selected session another name.
        RenameSession,
        /// Closes the selected session. The agent keeps it if it supports that.
        CloseSession,
        /// Lets the agent delete the selected session for good.
        DeleteSession,
    ]
);

impl AgentPanel {
    /// The button for the menu.
    pub(crate) fn render_history_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let registry = self.registry.read(cx);
        let news = registry
            .busy_sessions(cx.entity_id())
            .into_iter()
            .find(|(state, session)| {
                let is_visible = session.is_shown && session.handle.panel == cx.weak_entity();
                *state != SessionState::Working && !is_visible
            })
            .map(|(state, _)| state);
        let this = cx.weak_entity();
        let focus_handle = self.focus_handle.clone();
        PopoverMenu::new("sessions")
            .anchor(Anchor::TopRight)
            .with_handle(self.history_menu.clone())
            .trigger_with_tooltip(
                IconButton::new("sessions-trigger", IconName::HistoryRerun)
                    .icon_size(IconSize::Small)
                    .aria_label("Sessions")
                    .when_some(news, |button, state| {
                        button
                            .indicator(Indicator::dot().color(state.color()))
                            .indicator_border_color(Some(cx.theme().colors().panel_background))
                    }),
                Tooltip::for_action_title_in(
                    match news {
                        Some(state) => format!("Sessions: One {}", state.phrase()),
                        None => "Sessions".to_string(),
                    },
                    &OpenSessions,
                    &focus_handle,
                ),
            )
            .menu(move |window, cx| {
                let panel = this.upgrade()?;
                Some(cx.new(|cx| SessionMenu::new(&panel, window, cx)))
            })
    }

    pub(crate) fn is_shown(&self, thread: &Entity<ThreadView>) -> bool {
        matches!(&self.view, View::Thread(shown) if shown == thread)
    }

    /// Asks, then lets the agent delete a session. If it is open, it is closed first.
    fn delete_session(
        &mut self,
        agent: AgentId,
        session: acp_v2::SessionId,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_working = self
            .registry
            .read(cx)
            .sessions_of(cx.entity_id())
            .iter()
            .any(|open| open.session_id == session && open.is_working());
        let detail = if is_working {
            "The agent is still working in it and is stopped. The conversation cannot be brought \
             back. Files that the agent has changed stay as they are."
        } else {
            "The conversation cannot be brought back. Files that the agent has changed stay as \
             they are."
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the session “{title}”?"),
            Some(detail),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let Ok(deleted) = this.update_in(cx, |this, window, cx| {
                let open = this
                    .threads
                    .iter()
                    .find(|thread| {
                        let thread = thread.read(cx);
                        thread.agent() == &agent && thread.session_id(cx) == session
                    })
                    .cloned();
                if let Some(thread) = open {
                    this.close_thread(thread, window, cx);
                }
                this.connections.update(cx, |connections, cx| {
                    connections.delete_session(&agent, session, cx)
                })
            }) else {
                return;
            };
            if let Err(error) = deleted.await {
                this.update(cx, |this, cx| {
                    this.report("The session was not deleted", &error, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    fn rename_past(
        &mut self,
        agent: AgentId,
        session: acp_v2::SessionId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) {
        let renamed = self.connections.update(cx, |connections, cx| {
            connections.rename_past_session(&agent, session, title, cx)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = renamed.await {
                this.update(cx, |this, cx| {
                    this.report("The session was not renamed", &error, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    /// Tells the user what went wrong with something that is not the shown session.
    pub(crate) fn report(&self, title: &str, error: &anyhow::Error, cx: &mut Context<Self>) {
        log::error!("{title}: {error:#}");
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.show_error(format!("{title}: {error:#}"), cx)
            })
            .ok();
    }

    fn open_past_session(
        &mut self,
        agent: AgentId,
        session: AgentSessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.agent = Some(agent);
        self.open_session(Some(session), window, cx);
    }
}

/// Identifies a session in the list while the list changes.
#[derive(Clone, PartialEq)]
enum Key {
    Open(EntityId),
    Past(AgentId, acp_v2::SessionId),
}

/// An earlier session that is not open here.
#[derive(Clone)]
struct PastSession {
    agent: AgentId,
    agent_name: SharedString,
    info: AgentSessionInfo,
}

enum Entry {
    Header(&'static str),
    Open {
        session: OpenSession,
        is_elsewhere: bool,
        positions: Vec<usize>,
    },
    Past {
        session: PastSession,
        positions: Vec<usize>,
    },
    Loading,
    /// A line that is no session, and what its tooltip adds.
    Note(SharedString, Option<SharedString>),
}

impl Entry {
    fn key(&self) -> Option<Key> {
        match self {
            Self::Open { session, .. } => Some(Key::Open(session.handle.id())),
            Self::Past { session, .. } => Some(Key::Past(
                session.agent.clone(),
                session.info.session_id.clone(),
            )),
            Self::Header(_) | Self::Loading | Self::Note(..) => None,
        }
    }

    fn title(&self) -> SharedString {
        match self {
            Self::Open { session, .. } => session.title.clone(),
            Self::Past { session, .. } => welcome::session_title(&session.info),
            Self::Header(_) | Self::Loading | Self::Note(..) => SharedString::default(),
        }
    }
}

/// What can be done with a session.
#[derive(Clone, Copy, Default)]
struct Abilities {
    stop: bool,
    rename: bool,
    close: bool,
    delete: bool,
}

pub(crate) struct SessionMenu {
    picker: Entity<Picker<SessionList>>,
    /// Contains the search field and the field for a new name.
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl SessionMenu {
    fn new(panel: &Entity<AgentPanel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let registry = SessionRegistry::global(cx);
        let connections = panel.read(cx).connections.clone();
        let agents = connections
            .read(cx)
            .histories()
            .map(|(agent, _)| agent.clone())
            .collect::<Vec<_>>();
        connections.update(cx, |connections, cx| {
            for agent in agents {
                connections.refresh_past_sessions(&agent, cx);
            }
        });
        let list = SessionList {
            panel: panel.downgrade(),
            entries: Vec::new(),
            selected: 0,
            query: String::new(),
            renaming: None,
        };
        let picker = cx.new(|cx| {
            Picker::list(list, window, cx)
                .embedded()
                .initial_width(MENU_WIDTH)
                .show_scrollbar(true)
                .max_height(LIST_HEIGHT)
        });
        let focus_handle = cx.focus_handle();
        let subscriptions = vec![
            cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent)),
            cx.observe_in(&registry, window, |this, _, window, cx| {
                this.refresh(window, cx)
            }),
            cx.observe_in(&connections, window, |this, _, window, cx| {
                this.refresh(window, cx)
            }),
            cx.on_focus_out(&focus_handle, window, |_, _, window, cx| {
                if window.is_window_active() {
                    cx.emit(DismissEvent);
                }
            }),
        ];
        Self {
            picker,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let query = picker.query(cx);
            picker.update_matches_with_options(query, ScrollBehavior::PreserveOffset, window, cx);
        });
    }

    fn update_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(
            &mut Picker<SessionList>,
            usize,
            &mut Window,
            &mut Context<Picker<SessionList>>,
        ),
    ) {
        self.picker.update(cx, |picker, cx| {
            let index = picker.delegate.selected;
            update(picker, index, window, cx);
        });
    }
}

impl EventEmitter<DismissEvent> for SessionMenu {}

impl Focusable for SessionMenu {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for SessionMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("SessionMenu")
            .track_focus(&self.focus_handle)
            .w(MENU_WIDTH)
            .elevation_2(cx)
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &StopSession, window, cx| {
                this.update_list(window, cx, |picker, index, _, cx| {
                    picker.delegate.stop(index, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &RenameSession, window, cx| {
                this.update_list(window, cx, SessionList::start_renaming)
            }))
            .on_action(cx.listener(|this, _: &CloseSession, window, cx| {
                this.update_list(window, cx, SessionList::close)
            }))
            .on_action(cx.listener(|this, _: &DeleteSession, window, cx| {
                this.update_list(window, cx, SessionList::delete)
            }))
            .child(self.picker.clone())
    }
}

struct SessionList {
    panel: WeakEntity<AgentPanel>,
    entries: Vec<Entry>,
    selected: usize,
    /// What the entries were searched for.
    query: String,
    /// The session that gets another name, and the field for it.
    renaming: Option<(Key, Entity<Editor>)>,
}

impl SessionList {
    fn abilities(&self, entry: &Entry, cx: &mut App) -> Abilities {
        let Some(panel) = self.panel.upgrade() else {
            return Abilities::default();
        };
        let connections = panel.read(cx).connections.clone();
        match entry {
            Entry::Open {
                session,
                is_elsewhere,
                ..
            } => Abilities {
                stop: session.is_working(),
                rename: !session.is_stopped
                    && session
                        .handle
                        .thread
                        .upgrade()
                        .is_some_and(|thread| thread.read(cx).can_rename(cx)),
                close: !is_elsewhere,
                delete: !is_elsewhere
                    && connections.update(cx, |this, cx| this.supports_delete(&session.agent, cx)),
            },
            Entry::Past { session, .. } => Abilities {
                rename: connections.read(cx).supports_rename(&session.agent),
                delete: connections.update(cx, |this, cx| this.supports_delete(&session.agent, cx)),
                ..Default::default()
            },
            Entry::Header(_) | Entry::Loading | Entry::Note(..) => Abilities::default(),
        }
    }

    fn abilities_at(&self, index: usize, cx: &mut App) -> Abilities {
        self.entries
            .get(index)
            .map(|entry| self.abilities(entry, cx))
            .unwrap_or_default()
    }

    /// Lists what matches, the best first within every section.
    fn build(&self, query: &str, cx: &App) -> Vec<Entry> {
        let Some(panel) = self.panel.upgrade() else {
            return Vec::new();
        };
        let id = panel.entity_id();
        let panel = panel.read(cx);
        let registry = panel.registry.read(cx);
        let connections = panel.connections.read(cx);

        let open = |sessions: Vec<OpenSession>, is_elsewhere: bool| {
            matching(sessions, query, |session| session.title.clone())
                .into_iter()
                .map(move |(session, positions)| Entry::Open {
                    session,
                    is_elsewhere,
                    positions,
                })
                .collect::<Vec<_>>()
        };
        let own = registry
            .sessions_of(id)
            .iter()
            .rev()
            .filter(|session| !session.is_unused)
            .cloned()
            .collect::<Vec<_>>();
        let is_open = |agent: &AgentId, session: &AgentSessionInfo| {
            own.iter()
                .any(|open| open.session_id == session.session_id && open.agent == *agent)
        };
        let mut histories = connections.histories().collect::<Vec<_>>();
        histories.sort_by_cached_key(|(agent, _)| connections.agent_name(agent, cx));
        let mut past = histories
            .iter()
            .flat_map(|(agent, _)| {
                let agent_name = connections.agent_name(agent, cx);
                connections
                    .past_sessions(agent)
                    .iter()
                    .filter(|session| !is_open(agent, session))
                    .map(move |info| PastSession {
                        agent: (*agent).clone(),
                        agent_name: agent_name.clone(),
                        info: info.clone(),
                    })
            })
            .collect::<Vec<_>>();
        past.sort_by_key(|session| std::cmp::Reverse(session.info.updated_at));
        let has_past = !past.is_empty();
        let elsewhere = registry.sessions_elsewhere(id).cloned().collect::<Vec<_>>();

        let mut entries = Vec::new();
        let mut add_section = |title, rows: Vec<Entry>| {
            if !rows.is_empty() {
                entries.push(Entry::Header(title));
                entries.extend(rows);
            }
        };
        add_section("Open", open(own, false));
        add_section("In Other Windows", open(elsewhere, true));
        let past = matching(past, query, |session| welcome::session_title(&session.info));
        let past = past
            .into_iter()
            .map(|(session, positions)| Entry::Past { session, positions });
        add_section("Earlier", past.collect());

        for (agent, history) in histories {
            let name = connections.agent_name(agent, cx);
            match history {
                HistoryState::Loading => entries.push(Entry::Loading),
                HistoryState::Failed(error) => entries.push(Entry::Note(
                    format!("{name} could not list its earlier sessions").into(),
                    Some(error.clone()),
                )),
                HistoryState::Unsupported if query.is_empty() => entries.push(Entry::Note(
                    format!("{name} does not keep earlier sessions").into(),
                    None,
                )),
                HistoryState::Loaded if query.is_empty() && !has_past => entries.push(Entry::Note(
                    format!("{name} has no earlier sessions here").into(),
                    None,
                )),
                HistoryState::Unsupported | HistoryState::Loaded => {}
            }
        }
        entries
    }

    fn stop(&mut self, index: usize, cx: &mut App) {
        if let Some(Entry::Open { session, .. }) = self.entries.get(index)
            && session.is_working()
            && let Some(thread) = session.handle.thread.upgrade()
        {
            thread.update(cx, |thread, cx| thread.cancel_turn(cx));
        }
    }

    fn close(
        picker: &mut Picker<Self>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let this = &picker.delegate;
        let Some(Entry::Open {
            session,
            is_elsewhere: false,
            ..
        }) = this.entries.get(index)
        else {
            return;
        };
        if let (Some(panel), Some(thread)) = (this.panel.upgrade(), session.handle.thread.upgrade())
        {
            panel.update(cx, |panel, cx| panel.close_thread(thread, window, cx));
            picker.focus(window, cx);
        }
    }

    fn delete(
        picker: &mut Picker<Self>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let this = &picker.delegate;
        if !this.abilities_at(index, cx).delete {
            return;
        }
        let Some(entry) = this.entries.get(index) else {
            return;
        };
        let (agent, session) = match entry {
            Entry::Open { session, .. } => (session.agent.clone(), session.session_id.clone()),
            Entry::Past { session, .. } => (session.agent.clone(), session.info.session_id.clone()),
            _ => return,
        };
        let title = entry.title();
        let panel = this.panel.clone();
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| {
            panel
                .update(cx, |panel, cx| {
                    panel.delete_session(agent, session, title, window, cx)
                })
                .ok();
        });
    }

    fn start_renaming(
        picker: &mut Picker<Self>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let this = &mut picker.delegate;
        if !this.abilities_at(index, cx).rename {
            return;
        }
        let Some((key, title)) = this
            .entries
            .get(index)
            .and_then(|entry| Some((entry.key()?, entry.title())))
        else {
            return;
        };
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text_style_refinement(gpui::TextStyleRefinement {
                font_size: Some(TextSize::Small.rems(cx).into()),
                ..Default::default()
            });
            editor.set_text(title, window, cx);
            editor.select_all(&editor::actions::SelectAll, window, cx);
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        this.renaming = Some((key, editor));
        cx.notify();
    }

    fn finish_renaming(
        picker: &mut Picker<Self>,
        applies: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some((key, editor)) = picker.delegate.renaming.take() else {
            return;
        };
        picker.focus(window, cx);
        cx.notify();
        let title = SharedString::from(editor.read(cx).text(cx).trim().to_string());
        let entries = &picker.delegate.entries;
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.key().as_ref() == Some(&key))
        else {
            return;
        };
        if !applies || title.is_empty() || title == entry.title() {
            return;
        }
        match entry {
            Entry::Open { session, .. } => {
                if let Some(thread) = session.handle.thread.upgrade() {
                    thread.update(cx, |thread, cx| thread.rename(title, cx));
                }
            }
            Entry::Past { session, .. } => {
                let (agent, id) = (session.agent.clone(), session.info.session_id.clone());
                picker
                    .delegate
                    .panel
                    .update(cx, |panel, cx| panel.rename_past(agent, id, title, cx))
                    .ok();
            }
            Entry::Header(_) | Entry::Loading | Entry::Note(..) => {}
        }
    }

    fn render_buttons(&self, index: usize, cx: &mut Context<Picker<Self>>) -> Div {
        let abilities = self.abilities_at(index, cx);
        let button = |id: &'static str, icon, label: &'static str, action: &dyn gpui::Action| {
            IconButton::new((id, index), icon)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .size(ButtonSize::Compact)
                .aria_label(label)
                .tooltip(Tooltip::for_action_title(label, action))
        };
        h_flex()
            .flex_none()
            .gap_0p5()
            .when(abilities.stop, |this| {
                this.child(
                    button("stop", IconName::Stop, "Stop", &StopSession).on_click(cx.listener(
                        move |picker, _, _, cx| {
                            cx.stop_propagation();
                            picker.delegate.stop(index, cx)
                        },
                    )),
                )
            })
            .when(abilities.rename, |this| {
                this.child(
                    button("rename", IconName::Pencil, "Rename", &RenameSession).on_click(
                        cx.listener(move |picker, _, window, cx| {
                            cx.stop_propagation();
                            Self::start_renaming(picker, index, window, cx)
                        }),
                    ),
                )
            })
            .when(abilities.delete, |this| {
                this.child(
                    button("delete", IconName::Trash, "Delete…", &DeleteSession).on_click(
                        cx.listener(move |picker, _, window, cx| {
                            cx.stop_propagation();
                            Self::delete(picker, index, window, cx)
                        }),
                    ),
                )
            })
            .when(abilities.close, |this| {
                this.child(
                    button("close", IconName::Close, "Close Session", &CloseSession).on_click(
                        cx.listener(move |picker, _, window, cx| {
                            cx.stop_propagation();
                            Self::close(picker, index, window, cx)
                        }),
                    ),
                )
            })
    }

    /// A session with its name, what is going on in it, and the buttons for the selected one.
    fn render_session(
        &self,
        index: usize,
        is_selected: bool,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<AnyElement> {
        let entry = self.entries.get(index)?;
        let key = entry.key()?;
        let (icon, state, details, positions) = match entry {
            Entry::Open {
                session,
                is_elsewhere,
                positions,
            } => (
                open_session_icon(session),
                match session.state {
                    Some(state) => Some((state.label(), state.color())),
                    None if session.is_stopped => Some(("Stopped", Color::Muted)),
                    None => None,
                },
                open_session_details(session, *is_elsewhere),
                positions,
            ),
            Entry::Past { session, positions } => (
                Icon::new(IconName::HistoryRerun)
                    .color(Color::Muted)
                    .size(IconSize::Small)
                    .into_any_element(),
                None,
                past_session_details(session),
                positions,
            ),
            _ => return None,
        };
        let name = match &self.renaming {
            Some((renamed, editor)) if *renamed == key => div()
                .w_full()
                .px_1()
                .rounded_sm()
                .border_1()
                .border_color(cx.theme().colors().border_focused)
                .bg(cx.theme().colors().editor_background)
                .on_action(cx.listener(|picker, _: &menu::Confirm, window, cx| {
                    Self::finish_renaming(picker, true, window, cx)
                }))
                .on_action(cx.listener(|picker, _: &menu::Cancel, window, cx| {
                    Self::finish_renaming(picker, false, window, cx)
                }))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(editor.clone())
                .into_any_element(),
            _ => HighlightedLabel::new(entry.title(), positions.clone())
                .size(LabelSize::Small)
                .truncate()
                .into_any_element(),
        };
        let has_state = state.is_some();
        let row = ListItem::new(("session", index))
            .inset(true)
            .spacing(ListItemSpacing::Sparse)
            .toggle_state(is_selected)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(icon)
                    .child(
                        v_flex().flex_1().min_w_0().child(name).child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .children(state.map(|(label, color)| {
                                    Label::new(label).size(LabelSize::Small).color(color)
                                }))
                                .when(!details.is_empty(), |this| {
                                    let details = details.join(" · ");
                                    let details = if has_state {
                                        format!("· {details}")
                                    } else {
                                        details
                                    };
                                    this.child(
                                        Label::new(details)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted)
                                            .truncate(),
                                    )
                                }),
                        ),
                    )
                    .when(is_selected && self.renaming.is_none(), |this| {
                        this.child(self.render_buttons(index, cx))
                    }),
            );
        Some(row.into_any_element())
    }
}

fn open_session_icon(session: &OpenSession) -> AnyElement {
    let (icon, color) = match session.state {
        Some(SessionState::Working) => {
            return Icon::new(IconName::LoadCircle)
                .size(IconSize::Small)
                .color(SessionState::Working.color())
                .with_rotate_animation(2)
                .into_any_element();
        }
        Some(state) => (
            match state {
                SessionState::NeedsApproval => IconName::Warning,
                SessionState::NeedsAnswer => IconName::CircleHelp,
                SessionState::Failed => IconName::XCircle,
                SessionState::Done | SessionState::Working => IconName::Check,
            },
            state.color(),
        ),
        None if session.is_stopped => (IconName::Disconnected, Color::Muted),
        None if session.is_shown => (IconName::Thread, Color::Accent),
        None => (IconName::Thread, Color::Muted),
    };
    Icon::new(icon)
        .size(IconSize::Small)
        .color(color)
        .into_any_element()
}

fn open_session_details(session: &OpenSession, is_elsewhere: bool) -> Vec<String> {
    let mut details = Vec::new();
    if is_elsewhere {
        details.push(session.project.to_string());
    }
    details.push(session.agent_name.to_string());
    match session.changed_files {
        0 => {}
        1 => details.push("1 changed file".into()),
        count => details.push(format!("{count} changed files")),
    }
    if session.state != Some(SessionState::Working) {
        let age = Utc::now().signed_duration_since(session.active_at);
        details.push(welcome::short_age(age).to_string());
    }
    details
}

fn past_session_details(session: &PastSession) -> Vec<String> {
    let age = session.info.updated_at.map(|updated_at| {
        welcome::short_age(Utc::now().signed_duration_since(updated_at)).to_string()
    });
    [session.agent_name.to_string()]
        .into_iter()
        .chain(age)
        .collect()
}

/// The items whose title matches the query, the best first, with the positions that match. Without
/// a query, all items in their order.
fn matching<T>(
    items: Vec<T>,
    query: &str,
    title: impl Fn(&T) -> SharedString,
) -> Vec<(T, Vec<usize>)> {
    if query.trim().is_empty() {
        return items.into_iter().map(|item| (item, Vec::new())).collect();
    }
    let candidates = items
        .iter()
        .enumerate()
        .map(|(index, item)| StringMatchCandidate::new(index, title(item)))
        .collect::<Vec<_>>();
    let mut items = items.into_iter().map(Some).collect::<Vec<_>>();
    match_strings(&candidates, query, StringMatchOptions::default())
        .into_iter()
        .filter_map(|found| Some((items[found.candidate_id].take()?, found.positions)))
        .collect()
}

impl PickerDelegate for SessionList {
    type ListItem = AnyElement;

    fn name() -> &'static str {
        "agent sessions"
    }

    fn placeholder_text(&self, _: &mut Window, _: &mut App) -> Arc<str> {
        "Search sessions…".into()
    }

    fn no_matches_text(&self, _: &mut Window, _: &mut App) -> Option<SharedString> {
        Some("No sessions match".into())
    }

    fn match_count(&self) -> usize {
        self.entries.len()
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn can_select(&self, index: usize, _: &mut Window, _: &mut Context<Picker<Self>>) -> bool {
        self.entries
            .get(index)
            .is_some_and(|entry| entry.key().is_some())
    }

    fn set_selected_index(&mut self, index: usize, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        if self.renaming.is_none() {
            self.selected = index;
            cx.notify();
        }
    }

    fn update_matches(
        &mut self,
        query: String,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let selected = self
            .entries
            .get(self.selected)
            .filter(|_| self.query == query)
            .and_then(Entry::key);
        self.entries = self.build(&query, cx);
        let is_selected = |entry: &Entry| selected.is_some() && entry.key() == selected;
        let is_session = |entry: &Entry| entry.key().is_some();
        let previous = if self.query == query {
            self.selected
        } else {
            0
        };
        let (before, after) = self.entries.split_at(previous.min(self.entries.len()));
        self.selected = self
            .entries
            .iter()
            .position(is_selected)
            .or_else(|| Some(before.len() + after.iter().position(is_session)?))
            .or_else(|| before.iter().rposition(is_session))
            .unwrap_or(0);
        self.query = query;
        Task::ready(())
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if self.renaming.is_some() {
            return;
        }
        match self.entries.get(self.selected) {
            Some(Entry::Open { session, .. }) => session.handle.clone().show_soon(cx),
            Some(Entry::Past { session, .. }) => {
                let (panel, session) = (self.panel.clone(), session.clone());
                window.defer(cx, move |window, cx| {
                    panel
                        .update(cx, |panel, cx| {
                            panel.open_past_session(session.agent, session.info, window, cx)
                        })
                        .ok();
                });
            }
            _ => return,
        }
        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _: &mut Window, _: &mut Context<Picker<Self>>) {}

    fn render_match(
        &self,
        index: usize,
        is_selected: bool,
        _: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let entry = self.entries.get(index)?;
        match entry {
            Entry::Header(title) => Some(ListSubHeader::new(*title).inset(true).into_any_element()),
            Entry::Loading => Some(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .child(
                        Icon::new(IconName::LoadCircle)
                            .size(IconSize::Small)
                            .color(Color::Muted)
                            .with_rotate_animation(2),
                    )
                    .child(
                        Label::new("Loading earlier sessions…")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .into_any_element(),
            ),
            Entry::Note(text, details) => Some(
                div()
                    .id(("note", index))
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .child(
                        Label::new(text.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    )
                    .when_some(details.clone(), |this, details| {
                        this.tooltip(Tooltip::text(details))
                    })
                    .into_any_element(),
            ),
            Entry::Open { .. } | Entry::Past { .. } => self.render_session(index, is_selected, cx),
        }
    }
}
