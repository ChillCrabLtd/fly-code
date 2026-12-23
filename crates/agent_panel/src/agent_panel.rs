//! The panel in the right dock where the user works with agents over the Agent Client Protocol.
//!
//! [`connections`] runs the agents, and each open session is a [`thread_view::ThreadView`].

mod composer;
mod connections;
mod thread_view;
mod transcript;

use acp_thread::AgentSessionInfo;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use connections::{AgentConnections, ConnectionsEvent, SignInMethod, StartError};
use db::kvp::KeyValueStore;
use gpui::{
    Action, Anchor, AnyElement, App, AsyncWindowContext, Context, Entity, EventEmitter,
    FocusHandle, Focusable, Pixels, SharedString, Subscription, Task, TextAlign, WeakEntity,
    Window, actions, px,
};
use project::{AgentId, Project};
use settings::{IntoGpui as _, RegisterSetting, Settings};
use thread_view::{ThreadView, ThreadViewEvent};
use ui::{
    CommonAnimationExt as _, ContextMenu, ContextMenuEntry, PopoverMenu, PopoverMenuHandle,
    TintColor, Tooltip, prelude::*,
};
use util::ResultExt as _;
use workspace::{
    HideStatusItem, Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

const PANEL_KEY: &str = "AgentPanel";
const LAST_AGENT_KEY: &str = "agent_panel_last_agent";
/// How many earlier sessions the history menu lists.
const MAX_PAST_SESSIONS: usize = 30;

actions!(
    agent_panel,
    [
        /// Moves the focus to the agent panel, or back to the editor.
        ToggleFocus,
        /// Starts a new session with the current agent.
        NewSession,
        /// Sends the message in the composer.
        SendMessage,
        /// Stops the agent's current turn.
        StopGeneration,
        /// Allows what the agent asks permission for.
        AllowPermission,
        /// Rejects what the agent asks permission for.
        RejectPermission,
    ]
);

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<AgentPanel>(window, cx);
        });
        workspace.register_action(|workspace, _: &NewSession, window, cx| {
            if let Some(panel) = workspace.focus_panel::<AgentPanel>(window, cx) {
                panel.update(cx, |panel, cx| panel.new_session(window, cx));
            }
        });
    })
    .detach();
}

#[derive(Clone, Copy, Debug, PartialEq, RegisterSetting)]
struct AgentPanelSettings {
    button: bool,
    default_width: Pixels,
}

impl Settings for AgentPanelSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let panel = content.agent_panel.as_ref().unwrap();
        Self {
            button: panel.button.unwrap(),
            default_width: panel.default_width.unwrap().into_gpui(),
        }
    }
}

pub struct AgentPanel {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    connections: Entity<AgentConnections>,
    /// The agent that new sessions use.
    agent: Option<AgentId>,
    /// Every open session, oldest first.
    threads: Vec<Entity<ThreadView>>,
    view: View,
    start_task: Option<Task<()>>,
    is_active: bool,
    history_menu: PopoverMenuHandle<ContextMenu>,
    _thread_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// What the panel shows below its header.
enum View {
    /// Nothing was started yet, because the panel was not shown or something is missing.
    Idle,
    Starting(SharedString),
    SignIn(SignIn),
    Failed(SharedString),
    Thread(Entity<ThreadView>),
}

struct SignIn {
    message: Option<SharedString>,
    methods: Vec<SignInMethod>,
    pending: Option<acp_v2::AuthMethodId>,
    error: Option<SharedString>,
    /// The session to go back to after signing in.
    thread: Option<Entity<ThreadView>>,
}

impl AgentPanel {
    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: AsyncWindowContext,
    ) -> Result<Entity<Self>> {
        workspace.update_in(&mut cx, |workspace, window, cx| {
            let project = workspace.project().clone();
            let workspace = cx.weak_entity();
            cx.new(|cx| Self::new(workspace, project, window, cx))
        })
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let connections =
            cx.new(|cx| AgentConnections::new(workspace.clone(), project.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&connections, window, Self::handle_connections_event),
            cx.observe(&connections, |_, _, cx| cx.notify()),
            cx.subscribe_in(&project, window, |this, _, event, window, cx| {
                if matches!(
                    event,
                    project::Event::WorktreeAdded(_) | project::Event::WorktreeRemoved(_)
                ) {
                    this.start_if_idle(window, cx);
                    cx.notify();
                }
            }),
        ];
        let agent = KeyValueStore::global(cx)
            .read_kvp(LAST_AGENT_KEY)
            .log_err()
            .flatten()
            .map(AgentId::new);
        let mut this = Self {
            workspace,
            project,
            focus_handle: cx.focus_handle(),
            connections,
            agent,
            threads: Vec::new(),
            view: View::Idle,
            start_task: None,
            is_active: false,
            history_menu: PopoverMenuHandle::default(),
            _thread_subscriptions: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.validate_agent(cx);
        this
    }

    /// Falls back to the first configured agent when the chosen one is not configured.
    fn validate_agent(&mut self, cx: &App) {
        let agents = self.connections.read(cx).agents(cx);
        if self
            .agent
            .as_ref()
            .is_none_or(|agent| !agents.contains(agent))
        {
            self.agent = agents.into_iter().next();
        }
    }

    fn has_agents(&self, cx: &App) -> bool {
        !self.connections.read(cx).agents(cx).is_empty()
    }

    fn has_project(&self, cx: &App) -> bool {
        self.project.read(cx).visible_worktrees(cx).next().is_some()
    }

    fn handle_connections_event(
        &mut self,
        _: &Entity<AgentConnections>,
        event: &ConnectionsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConnectionsEvent::AgentsChanged => {
                let previous = self.agent.clone();
                self.validate_agent(cx);
                if previous != self.agent && !matches!(self.view, View::Thread(_)) {
                    self.start_task = None;
                    self.view = View::Idle;
                }
                self.start_if_idle(window, cx);
            }
            ConnectionsEvent::Status { agent, message } => {
                if self.agent.as_ref() == Some(agent)
                    && let View::Starting(status) = &mut self.view
                {
                    *status = message.clone();
                }
            }
        }
        cx.notify();
    }

    /// Starts the first session as soon as the panel is shown and nothing is missing.
    fn start_if_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active
            && matches!(self.view, View::Idle)
            && self.agent.is_some()
            && self.has_project(cx)
        {
            self.open_session(None, window, cx);
        }
    }

    fn open_session(
        &mut self,
        past_session: Option<AgentSessionInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.agent.clone() else {
            return;
        };
        let name = self.connections.read(cx).agent_name(&agent, cx);
        self.view = View::Starting(if past_session.is_some() {
            "Opening the session…".into()
        } else {
            format!("Starting {name}…").into()
        });
        let had_focus = self.focus_handle.contains_focused(window, cx);
        if had_focus {
            self.focus_handle.focus(window, cx);
        }
        let session = self.connections.update(cx, |connections, cx| {
            connections.open_session(&agent, past_session, cx)
        });
        self.start_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = session.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(thread) => this.add_thread(agent, thread, window, cx),
                    Err(StartError::AuthRequired { message, methods }) => {
                        this.view = View::SignIn(SignIn {
                            message,
                            methods,
                            pending: None,
                            error: None,
                            thread: None,
                        });
                    }
                    Err(StartError::Failed(message)) => this.view = View::Failed(message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn add_thread(
        &mut self,
        agent: AgentId,
        thread: Entity<acp_thread::AcpThread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.connections.read(cx).agent_name(&agent, cx);
        let workspace = self.workspace.clone();
        let project = self.project.clone();
        let view =
            cx.new(|cx| ThreadView::new(agent, name, thread, workspace, project, window, cx));
        self._thread_subscriptions
            .push(cx.subscribe_in(&view, window, Self::handle_thread_event));
        self._thread_subscriptions
            .push(cx.observe(&view, |_, _, cx| cx.notify()));
        self.threads.push(view.clone());
        self.show_thread(view, window, cx);
    }

    fn show_thread(
        &mut self,
        thread: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_task = None;
        self.agent = Some(thread.read(cx).agent().clone());
        if self.focus_handle.contains_focused(window, cx) {
            thread.focus_handle(cx).focus(window, cx);
        }
        self.view = View::Thread(thread);
        cx.notify();
    }

    fn handle_thread_event(
        &mut self,
        thread: &Entity<ThreadView>,
        event: &ThreadViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = thread.read(cx).agent().clone();
        match event {
            ThreadViewEvent::Disconnected => {
                self.connections
                    .update(cx, |connections, _| connections.disconnect(&agent));
            }
            ThreadViewEvent::Reconnect => {
                let session = thread.read(cx).session_info(cx);
                let can_reopen = thread.read(cx).can_reopen(cx);
                self.forget_thread(thread);
                self.agent = Some(agent);
                self.open_session(can_reopen.then_some(session), window, cx);
            }
            ThreadViewEvent::AuthRequired(StartError::AuthRequired { message, methods }) => {
                self.view = View::SignIn(SignIn {
                    message: message.clone(),
                    methods: methods.clone(),
                    pending: None,
                    error: None,
                    thread: Some(thread.clone()),
                });
            }
            ThreadViewEvent::AuthRequired(StartError::Failed(_)) => {}
            ThreadViewEvent::TurnEnded => {
                self.connections.update(cx, |connections, cx| {
                    connections.refresh_past_sessions(&agent, cx)
                });
            }
        }
        cx.notify();
    }

    fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.is_none() || !self.has_project(cx) {
            return;
        }
        if let View::Thread(thread) = &self.view
            && thread.read(cx).is_unused(cx)
        {
            thread.focus_handle(cx).focus(window, cx);
            return;
        }
        self.open_session(None, window, cx);
    }

    fn select_agent(&mut self, agent: AgentId, window: &mut Window, cx: &mut Context<Self>) {
        let kvp = KeyValueStore::global(cx);
        let id = agent.0.to_string();
        cx.background_spawn(async move { kvp.write_kvp(LAST_AGENT_KEY.into(), id).await })
            .detach_and_log_err(cx);

        let is_current = self.agent.as_ref() == Some(&agent);
        if is_current && matches!(self.view, View::Thread(_) | View::Starting(_)) {
            return;
        }
        self.agent = Some(agent.clone());
        let open_thread = self
            .threads
            .iter()
            .rfind(|thread| thread.read(cx).agent() == &agent)
            .cloned();
        match open_thread {
            Some(thread) => self.show_thread(thread, window, cx),
            None if self.has_project(cx) => self.open_session(None, window, cx),
            None => cx.notify(),
        }
    }

    fn forget_thread(&mut self, thread: &Entity<ThreadView>) {
        self.threads.retain(|open| open != thread);
    }

    fn close_thread(
        &mut self,
        thread: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forget_thread(&thread);
        thread.update(cx, |thread, cx| thread.close(cx));
        let is_shown = matches!(&self.view, View::Thread(shown) if *shown == thread);
        if is_shown {
            match self.threads.last().cloned() {
                Some(next) => self.show_thread(next, window, cx),
                None => self.open_session(None, window, cx),
            }
        }
        cx.notify();
    }

    fn sign_in(
        &mut self,
        method: acp_v2::AuthMethodId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.agent.clone() else {
            return;
        };
        let View::SignIn(sign_in) = &mut self.view else {
            return;
        };
        sign_in.pending = Some(method.clone());
        sign_in.error = None;
        let result = self.connections.update(cx, |connections, cx| {
            connections.authenticate(&agent, method, window, cx)
        });
        self.start_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = result.await;
            this.update_in(cx, |this, window, cx| {
                let View::SignIn(sign_in) = &mut this.view else {
                    return;
                };
                sign_in.pending = None;
                match result {
                    Ok(()) => match sign_in.thread.take() {
                        Some(thread) => this.show_thread(thread, window, cx),
                        None => this.open_session(None, window, cx),
                    },
                    Err(StartError::Failed(message)) => sign_in.error = Some(message),
                    Err(StartError::AuthRequired { message, .. }) => {
                        sign_in.error =
                            Some(message.unwrap_or_else(|| "Signing in did not work.".into()));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn pending_permissions(&self, cx: &App) -> usize {
        self.threads
            .iter()
            .map(|thread| thread.read(cx).pending_permissions(cx))
            .sum()
    }

    fn agent_icon(&self, agent: &AgentId, cx: &App) -> Icon {
        match self.connections.read(cx).agent_icon(agent, cx) {
            Some(svg) => Icon::from_external_svg(svg),
            None => Icon::new(IconName::Sparkle),
        }
    }

    fn render_header(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.view {
            View::Thread(thread) => thread.read(cx).title(cx),
            _ => SharedString::default(),
        };
        h_flex()
            .h(ui::Tab::container_height(cx))
            .w_full()
            .flex_none()
            .px_1p5()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .children(self.render_agent_picker(cx))
            .child(
                div()
                    .id("session-title")
                    .flex_1()
                    .min_w_0()
                    .when(!title.is_empty(), |this| {
                        this.child(
                            Label::new(title.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                        .tooltip(Tooltip::text(title))
                    }),
            )
            .children(self.render_history_button(window, cx))
            .when(self.agent.is_some() && self.has_project(cx), |this| {
                this.child(
                    IconButton::new("new-session", IconName::Plus)
                        .icon_size(IconSize::Small)
                        .aria_label("New Session")
                        .tooltip(Tooltip::for_action_title_in(
                            "New Session",
                            &NewSession,
                            &self.focus_handle,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus_handle.focus(window, cx);
                            this.new_session(window, cx);
                        })),
                )
            })
    }

    fn render_agent_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let agent = self.agent.clone()?;
        let name = self.connections.read(cx).agent_name(&agent, cx);
        let icon = self.agent_icon(&agent, cx);
        let this = cx.weak_entity();
        Some(
            PopoverMenu::new("agent-picker")
                .anchor(Anchor::TopLeft)
                .trigger_with_tooltip(
                    Button::new("agent-picker-trigger", name)
                        .label_size(LabelSize::Small)
                        .start_icon(icon.size(IconSize::Small).color(Color::Muted))
                        .end_icon(
                            Icon::new(IconName::ChevronDown)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        ),
                    Tooltip::text("Choose Agent"),
                )
                .menu(move |window, cx| {
                    let panel = this.upgrade()?;
                    let agents = panel.read(cx).connections.read(cx).agents(cx);
                    let selected = panel.read(cx).agent.clone();
                    Some(ContextMenu::build(window, cx, |mut menu, _, cx| {
                        for agent in agents {
                            let connections = panel.read(cx).connections.read(cx);
                            let name = connections.agent_name(&agent, cx);
                            let icon = connections.agent_icon(&agent, cx);
                            let is_selected = selected.as_ref() == Some(&agent);
                            let this = this.clone();
                            menu = menu.item(
                                ContextMenuEntry::new(name)
                                    .toggleable(IconPosition::End, is_selected)
                                    .map(|entry| match icon {
                                        Some(svg) => entry.custom_icon_svg(svg),
                                        None => entry.icon(IconName::Sparkle),
                                    })
                                    .icon_color(Color::Muted)
                                    .handler(move |window, cx| {
                                        this.update(cx, |this, cx| {
                                            this.focus_handle.focus(window, cx);
                                            this.select_agent(agent.clone(), window, cx)
                                        })
                                        .ok();
                                    }),
                            );
                        }
                        menu.separator()
                            .action("Add Agent…", Box::new(flycode_actions::AcpRegistry))
                            .action(
                                "Agent Settings",
                                Box::new(flycode_actions::OpenSettingsAt {
                                    path: "agent_servers".into(),
                                    target: None,
                                }),
                            )
                    }))
                })
                .into_any_element(),
        )
    }

    /// The menu with the open sessions and, if the agent supports it, the earlier ones.
    fn render_history_button(
        &self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let agent = self.agent.clone()?;
        let has_history = self.connections.update(cx, |connections, cx| {
            connections.supports_history(&agent, cx)
        });
        if !has_history && self.threads.len() < 2 {
            return None;
        }
        let this = cx.weak_entity();
        Some(
            PopoverMenu::new("session-history")
                .anchor(Anchor::TopRight)
                .with_handle(self.history_menu.clone())
                .trigger_with_tooltip(
                    IconButton::new("session-history-trigger", IconName::HistoryRerun)
                        .icon_size(IconSize::Small)
                        .aria_label("Sessions"),
                    Tooltip::text("Sessions"),
                )
                .menu(move |window, cx| {
                    let panel = this.upgrade()?;
                    Some(ContextMenu::build(window, cx, |menu, _, cx| {
                        Self::build_history_menu(menu, &panel, cx)
                    }))
                }),
        )
    }

    fn build_history_menu(mut menu: ContextMenu, panel: &Entity<Self>, cx: &App) -> ContextMenu {
        let this = panel.read(cx);
        let weak = panel.downgrade();
        if !this.threads.is_empty() {
            menu = menu.header("Open Sessions");
        }
        for thread in this.threads.iter().rev() {
            let view = thread.read(cx);
            let is_shown = matches!(&this.view, View::Thread(shown) if shown == thread);
            let mut label = view.title(cx).to_string();
            if view.pending_permissions(cx) > 0 {
                label.push_str(" (needs approval)");
            } else if view.is_running(cx) {
                label.push_str(" (working)");
            } else if is_shown {
                label.push_str(" (current)");
            }
            let show = {
                let (weak, thread) = (weak.clone(), thread.clone());
                move |window: &mut Window, cx: &mut App| {
                    weak.update(cx, |this, cx| {
                        this.focus_handle.focus(window, cx);
                        this.show_thread(thread.clone(), window, cx)
                    })
                    .ok();
                }
            };
            let close = {
                let (weak, thread) = (weak.clone(), thread.clone());
                move |window: &mut Window, cx: &mut App| {
                    weak.update(cx, |this, cx| {
                        this.history_menu.hide(cx);
                        this.close_thread(thread.clone(), window, cx)
                    })
                    .ok();
                }
            };
            menu = menu.entry_with_end_slot_on_hover(
                label,
                None,
                show,
                IconName::Close,
                "Close Session".into(),
                close,
            );
        }

        let Some(agent) = &this.agent else {
            return menu;
        };
        let now = chrono::Utc::now();
        let past_sessions = this
            .connections
            .read(cx)
            .past_sessions(agent)
            .iter()
            .filter(|session| {
                !this
                    .threads
                    .iter()
                    .any(|thread| thread.read(cx).session_id(cx) == session.session_id)
            })
            .take(MAX_PAST_SESSIONS)
            .cloned()
            .collect::<Vec<_>>();
        if past_sessions.is_empty() {
            return menu;
        }
        menu = menu.header("Earlier Sessions");
        for session in past_sessions {
            let title = session
                .title
                .clone()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| "Untitled Session".into());
            let age = session
                .updated_at
                .map(|updated_at| short_age(now.signed_duration_since(updated_at)));
            let weak = weak.clone();
            menu =
                menu.custom_entry(
                    move |_, _| {
                        h_flex()
                            .w_full()
                            .max_w(rems_from_px(320_f32))
                            .gap_4()
                            .justify_between()
                            .child(div().min_w_0().child(Label::new(title.clone()).truncate()))
                            .children(age.clone().map(|age| {
                                Label::new(age).size(LabelSize::Small).color(Color::Muted)
                            }))
                            .into_any_element()
                    },
                    move |window, cx| {
                        weak.update(cx, |this, cx| {
                            this.focus_handle.focus(window, cx);
                            this.open_session(Some(session.clone()), window, cx)
                        })
                        .ok();
                    },
                );
        }
        menu
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let View::Thread(thread) = &self.view {
            return thread.clone().into_any_element();
        }
        if !self.has_agents(cx) {
            return message_view(
                Icon::new(IconName::Sparkle),
                "Add an agent to get started",
                Some("Agents that support the Agent Client Protocol work in this panel.".into()),
            )
            .child(
                Button::new("open-registry", "Browse Agents")
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .size(ButtonSize::Medium)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(flycode_actions::AcpRegistry), cx)
                    }),
            )
            .into_any_element();
        }
        if !self.has_project(cx) {
            return message_view(
                Icon::new(IconName::Folder),
                "Open a project to work with an agent",
                None,
            )
            .child(
                Button::new("open-project", "Open Project")
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .size(ButtonSize::Medium)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(
                            Box::new(workspace::Open {
                                create_new_window: None,
                            }),
                            cx,
                        )
                    }),
            )
            .into_any_element();
        }
        match &self.view {
            View::Idle | View::Thread(_) => div().flex_1().into_any_element(),
            View::Starting(status) => v_flex()
                .flex_1()
                .p_4()
                .gap_2()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::LoadCircle)
                        .color(Color::Muted)
                        .with_rotate_animation(2),
                )
                .child(
                    div()
                        .text_align(TextAlign::Center)
                        .child(Label::new(status.clone()).color(Color::Muted)),
                )
                .into_any_element(),
            View::Failed(message) => message_view(
                Icon::new(IconName::Warning).color(Color::Warning),
                "The agent could not start",
                Some(message.clone()),
            )
            .child(
                Button::new("retry-start", "Try Again")
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Medium)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_session(None, window, cx);
                    })),
            )
            .into_any_element(),
            View::SignIn(sign_in) => self.render_sign_in(sign_in, cx).into_any_element(),
        }
    }

    fn render_sign_in(&self, sign_in: &SignIn, cx: &Context<Self>) -> impl IntoElement {
        let name = self
            .agent
            .as_ref()
            .map(|agent| self.connections.read(cx).agent_name(agent, cx))
            .unwrap_or_default();
        let message = if sign_in.methods.is_empty() {
            Some("The agent offers no way to sign in from here. Sign in with its own command line tool, then try again.".into())
        } else {
            sign_in.message.clone()
        };
        let is_pending = sign_in.pending.is_some();
        message_view(
            Icon::new(IconName::Person),
            format!("Sign in to use {name}"),
            message,
        )
        .children(sign_in.methods.iter().enumerate().map(|(index, method)| {
            let id = method.id.clone();
            v_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(
                    Button::new(("sign-in", index), method.name.clone())
                        .style(if index == 0 {
                            ButtonStyle::Tinted(TintColor::Accent)
                        } else {
                            ButtonStyle::Outlined
                        })
                        .size(ButtonSize::Medium)
                        .loading(sign_in.pending.as_ref() == Some(&id))
                        .disabled(is_pending)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.sign_in(id.clone(), window, cx);
                        })),
                )
                .children(method.description.clone().map(|description| {
                    div().text_align(TextAlign::Center).child(
                        Label::new(description)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                }))
        }))
        .when(sign_in.methods.is_empty(), |this| {
            this.child(
                Button::new("retry-sign-in", "Try Again")
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Medium)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_session(None, window, cx);
                    })),
            )
        })
        .children(sign_in.error.clone().map(|error| {
            div()
                .text_align(TextAlign::Center)
                .child(Label::new(error).size(LabelSize::Small).color(Color::Error))
        }))
    }
}

/// A centered message that explains what is missing, to be followed by buttons.
fn message_view(
    icon: Icon,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
) -> gpui::Stateful<Div> {
    v_flex()
        .id("agent-panel-message")
        .flex_1()
        .min_h_0()
        .w_full()
        .p_4()
        .gap_3()
        .items_center()
        .justify_center()
        .overflow_y_scroll()
        .child(icon.size(IconSize::XLarge))
        .child(
            v_flex()
                .w_full()
                .max_w(rems_from_px(360_f32))
                .gap_1()
                .text_align(TextAlign::Center)
                .child(Label::new(title.into()))
                .children(description.map(|description| {
                    Label::new(description)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                })),
        )
}

/// A duration such as `5m`, `3h` or `12d`.
fn short_age(age: chrono::TimeDelta) -> SharedString {
    if age.num_minutes() < 1 {
        "now".into()
    } else if age.num_hours() < 1 {
        format!("{}m", age.num_minutes()).into()
    } else if age.num_days() < 1 {
        format!("{}h", age.num_hours()).into()
    } else {
        format!("{}d", age.num_days()).into()
    }
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for AgentPanel {}

impl Panel for AgentPanel {
    fn persistent_name() -> &'static str {
        "Agent Panel"
    }

    fn panel_key() -> &'static str {
        PANEL_KEY
    }

    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.view {
            View::Thread(thread) => thread.focus_handle(cx),
            _ => self.focus_handle.clone(),
        }
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        DockPosition::Right
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        position == DockPosition::Right
    }

    fn set_position(&mut self, _: DockPosition, _: &mut Window, _: &mut Context<Self>) {}

    fn default_size(&self, _: &Window, cx: &App) -> Pixels {
        AgentPanelSettings::get_global(cx).default_width
    }

    fn min_size(&self, _: &Window, _: &App) -> Option<Pixels> {
        Some(px(280.))
    }

    fn icon(&self, _: &Window, cx: &App) -> Option<IconName> {
        AgentPanelSettings::get_global(cx)
            .button
            .then_some(IconName::Sparkle)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("Agent Panel")
    }

    fn icon_label(&self, _: &Window, cx: &App) -> Option<String> {
        let count = self.pending_permissions(cx);
        (count > 0).then(|| count.to_string())
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_active = active;
        if active {
            cx.defer_in(window, Self::start_if_idle);
        }
    }

    fn activation_priority(&self) -> u32 {
        8
    }

    fn hide_button_setting(&self, _: &App) -> Option<HideStatusItem> {
        Some(HideStatusItem::new(|settings| {
            settings.agent_panel.get_or_insert_default().button = Some(false);
        }))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("agent-panel")
            .key_context(PANEL_KEY)
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background)
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(window, cx)))
            .when(self.agent.is_some(), |this| {
                this.child(self.render_header(window, cx))
            })
            .child(self.render_body(cx))
    }
}
