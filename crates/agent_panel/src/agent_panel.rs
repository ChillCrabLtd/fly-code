//! The panel in the right dock where the user works with agents over the Agent Client Protocol.
//!
//! [`connections`] runs the agents, and each open session is a [`thread_view::ThreadView`]. Other
//! parts of the app hand over files and text as [`workspace::agent_context`] describes.

mod attachments;
mod attention;
mod changes;
mod choose_agent;
mod comments;
mod composer;
mod connections;
mod context;
mod context_button;
mod follow;
mod mentions;
mod new_worktree;
mod notices;
mod overlap;
mod permission;
mod plan;
mod prose;
mod protocol_log;
mod question;
mod queue;
mod registry;
mod replace;
mod restore;
mod review;
mod review_bar;
mod rows;
mod session_menu;
mod session_options;
mod snapshots;
mod status;
mod thread_view;
mod tool_call;
mod transcript;
mod tray;
mod welcome;
mod worktree_bar;

pub use review::ReviewToolbar;

use acp_thread::AgentSessionInfo;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use attention::SessionState;
use collections::HashMap;
use composer::{Composer, Draft, action_button, render_composer};
use connections::{AgentConnections, ConnectionsEvent, SignInMethod, StartError};
use db::kvp::KeyValueStore;
use gpui::{
    Action, Anchor, AnyElement, App, AsyncWindowContext, Context, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, MouseButton, Pixels, SharedString, Subscription, Task, TextAlign,
    WeakEntity, Window, actions, px,
};
use project::{
    AgentId, Project,
    trusted_worktrees::{TrustedWorktrees, TrustedWorktreesEvent},
};
use registry::SessionRegistry;
use session_menu::SessionMenu;
use settings::{IntoGpui as _, RegisterSetting, Settings};
use snapshots::Snapshots;
use status::AgentStatus;
use std::rc::Rc;
use thread_view::{ThreadView, ThreadViewEvent, ThreadViewParams};
use ui::{
    CommonAnimationExt as _, ContextMenu, PopoverMenu, PopoverMenuHandle, TintColor, Tooltip,
    prelude::*,
};
use util::ResultExt as _;
use workspace::{
    HideStatusItem, Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};
use worktree_bar::WorktreeBar;

const PANEL_KEY: &str = "AgentPanel";
const LAST_AGENT_KEY: &str = "agent_panel_last_agent";
const PLACEHOLDER: &str = "Ask, @ files, / commands";

actions!(
    agent_panel,
    [
        /// Moves the focus to the agent panel, or back to the editor.
        ToggleFocus,
        /// Starts a new session with the current agent.
        NewSession,
        /// Starts a new session in a new worktree of the repository, in its own window.
        NewWorktreeSession,
        /// Lists all sessions, to go to one, stop it or give it another name.
        OpenSessions,
        /// Sends the message in the composer.
        SendMessage,
        /// Stops the agent's current turn.
        StopGeneration,
        /// Allows what the agent asks permission for.
        AllowPermission,
        /// Rejects what the agent asks permission for.
        RejectPermission,
        /// Brings the last message back into the empty composer, or the one before it.
        RecallPreviousMessage,
        /// Goes on to the message after the one that was brought back.
        RecallNextMessage,
        /// Shows in the editor what the agent reads and edits, or stops that.
        ToggleFollow,
        /// Opens the files that the agent has changed.
        ReviewChanges,
        /// Keeps the change under the cursor.
        KeepChange,
        /// Undoes the change under the cursor.
        UndoChange,
        /// Keeps everything that the agent has changed.
        KeepAllChanges,
        /// Undoes everything that the agent has changed.
        UndoAllChanges,
        /// Writes a comment on the selected lines for the agent.
        CommentOnChange,
        /// Sends the comments on the changes to the agent.
        SendComments,
        /// Goes to the next choice in a question of the agent.
        NextChoice,
        /// Goes to the previous choice in a question of the agent.
        PreviousChoice,
        /// Selects the choice in a question of the agent, or removes it.
        ToggleChoice,
    ]
);

pub fn init(cx: &mut App) {
    context::init(cx);
    attention::init(cx);
    follow::init(cx);
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<AgentPanel>(window, cx);
        });
        workspace.register_action(|workspace, _: &NewSession, window, cx| {
            if let Some(panel) = workspace.focus_panel::<AgentPanel>(window, cx) {
                panel.update(cx, |panel, cx| panel.new_session(window, cx));
            }
        });
        new_worktree::register(workspace);
        workspace.register_action(|workspace, _: &OpenSessions, window, cx| {
            if let Some(panel) = workspace.focus_panel::<AgentPanel>(window, cx) {
                let menu = panel.read(cx).history_menu.clone();
                window.on_next_frame(move |window, cx| {
                    window.defer(cx, move |window, cx| menu.show(window, cx))
                });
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
    /// The first agent of the list that is shown while none was chosen.
    choice_focus_handle: FocusHandle,
    connections: Entity<AgentConnections>,
    /// The agent that new sessions use. The user has picked it, now or earlier.
    agent: Option<AgentId>,
    /// The agent that the user picked last, even if it is not configured at the moment.
    last_agent: Option<AgentId>,
    /// Every open session, oldest first.
    threads: Vec<Entity<ThreadView>>,
    /// How the last turn ended in the sessions that the user has not looked at since.
    unseen: HashMap<EntityId, SessionState>,
    view: View,
    /// What the user writes while no session is open. The next session takes it over.
    draft: Option<Entity<Composer>>,
    /// Messages that waited in the session that the next one replaces.
    queue: Vec<Draft>,
    snapshots: Rc<Snapshots>,
    /// Whether the draft is sent as soon as the agent has started.
    sends_draft: bool,
    start_task: Option<Task<()>>,
    is_active: bool,
    history_menu: PopoverMenuHandle<SessionMenu>,
    /// What the panels of all windows report about their sessions.
    registry: Entity<SessionRegistry>,
    report_task: Option<Task<()>>,
    worktree_bar: Entity<WorktreeBar>,
    _thread_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// What the panel shows below its header.
enum View {
    /// Nothing was started yet, because the panel was not shown or something is missing.
    Idle,
    Starting {
        status: SharedString,
        is_new: bool,
    },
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
            let this = cx.weak_entity();
            let panel = cx.new(|cx| Self::new(this, project, window, cx));
            let status = cx.new(|cx| AgentStatus::new(&panel, cx));
            workspace.status_bar().update(cx, |status_bar, cx| {
                status_bar.add_right_item(status, window, cx)
            });
            panel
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
        let focus_handle = cx.focus_handle();
        let registry = SessionRegistry::global(cx);
        let mut subscriptions = vec![
            cx.on_focus(&focus_handle, window, Self::focus_composer),
            cx.subscribe_in(&connections, window, Self::handle_connections_event),
            cx.observe(&connections, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, Self::mark_seen),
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
        if let Some(trusted_worktrees) = TrustedWorktrees::try_get_global(cx) {
            subscriptions.push(cx.subscribe_in(
                &trusted_worktrees,
                window,
                |this, _, event, window, cx| {
                    if matches!(event, TrustedWorktreesEvent::Trusted(..)) {
                        this.validate_agent(cx);
                        this.start_if_idle(window, cx);
                        cx.notify();
                    }
                },
            ));
        }
        subscriptions.extend(Self::join_registry(&registry, cx));
        let worktree_bar = {
            let (panel, workspace, project) =
                (cx.weak_entity(), workspace.clone(), project.clone());
            cx.new(|cx| WorktreeBar::new(panel, workspace, project, cx))
        };
        let last_agent = KeyValueStore::global(cx)
            .read_kvp(LAST_AGENT_KEY)
            .log_err()
            .flatten()
            .map(AgentId::new);
        let mut this = Self {
            snapshots: Rc::new(Snapshots::new(project.clone())),
            workspace,
            project,
            focus_handle,
            choice_focus_handle: cx.focus_handle(),
            connections,
            agent: None,
            last_agent,
            threads: Vec::new(),
            unseen: HashMap::default(),
            view: View::Idle,
            draft: None,
            queue: Vec::new(),
            sends_draft: false,
            start_task: None,
            is_active: false,
            history_menu: PopoverMenuHandle::default(),
            registry,
            report_task: None,
            worktree_bar,
            _thread_subscriptions: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.validate_agent(cx);
        this
    }

    /// Writing is what the panel is for, so a click next to anything else leads to the composer.
    fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus_handle = self.activation_focus_handle(cx);
        if focus_handle != self.focus_handle {
            focus_handle.focus(window, cx);
        }
    }

    /// Uses the agent that the user picked last, if it is configured. No other agent is started
    /// in its place.
    fn validate_agent(&mut self, cx: &App) {
        if matches!(self.view, View::Thread(_)) {
            return;
        }
        let agents = self.connections.read(cx).agents(cx);
        let is_configured = |agent: &AgentId| agents.contains(agent);
        self.agent = self
            .agent
            .take()
            .filter(is_configured)
            .or_else(|| self.last_agent.clone().filter(is_configured));
    }

    /// Whether the dock shows the panel. A closed dock also has an active panel.
    fn is_in_open_dock(&self, cx: &Context<Self>) -> bool {
        self.workspace.upgrade().is_some_and(|workspace| {
            let dock = workspace.read(cx).right_dock().read(cx);
            dock.visible_panel()
                .is_some_and(|panel| panel.panel_id() == cx.entity_id())
        })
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
                    && let View::Starting { status, .. } = &mut self.view
                {
                    *status = message.clone();
                }
            }
        }
        cx.notify();
    }

    /// Whether the user has not trusted a folder of the project. An agent follows the settings
    /// that it finds there, and these can name programs.
    fn is_restricted(&self, cx: &mut App) -> bool {
        let worktree_store = self.project.read(cx).worktree_store();
        !TrustedWorktrees::can_run_programs(&worktree_store, cx)
    }

    /// Starts the first session as soon as the panel is shown and nothing is missing. In a project
    /// that is not trusted, the user has to choose the agent again.
    fn start_if_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active && matches!(self.view, View::Idle) && self.is_restricted(cx) {
            self.agent = None;
            cx.notify();
        }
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
        let already_open = past_session.as_ref().and_then(|session| {
            self.threads.iter().find(|thread| {
                let thread = thread.read(cx);
                !thread.is_disconnected() && thread.session_id(cx) == session.session_id
            })
        });
        if let Some(thread) = already_open.cloned() {
            self.show_thread(thread, window, cx);
            return;
        }
        let name = self.connections.read(cx).agent_name(&agent, cx);
        let had_focus = self.focus_handle.contains_focused(window, cx);
        let is_new = past_session.is_none();
        self.view = View::Starting {
            status: if is_new {
                format!("Starting {name}…").into()
            } else {
                "Opening the session…".into()
            },
            is_new,
        };
        self.sends_draft = false;
        let draft = self.draft(window, cx);
        if had_focus {
            draft.focus_handle(cx).focus(window, cx);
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

    /// Opens a copy of a session that goes on separately. It knows the first `entry_count` entries,
    /// or all of them.
    fn fork_session(
        &mut self,
        source: Entity<ThreadView>,
        entry_count: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = source.read(cx).agent().clone();
        let thread = source.read(cx).thread.clone();
        self.view = View::Starting {
            status: "Forking the session…".into(),
            is_new: false,
        };
        self.sends_draft = false;
        let draft = self.draft(window, cx);
        if self.focus_handle.contains_focused(window, cx) {
            draft.focus_handle(cx).focus(window, cx);
        }
        let fork = self.connections.update(cx, |connections, cx| {
            connections.fork_session(&agent, thread, entry_count, cx)
        });
        self.start_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = fork.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(thread) => this.add_thread(agent, thread, window, cx),
                Err(error) => {
                    let message = match error {
                        StartError::Failed(message) => message,
                        StartError::AuthRequired { message, .. } => {
                            message.unwrap_or_else(|| "The agent asks to sign in first.".into())
                        }
                    };
                    source.update(cx, |source, cx| {
                        source.problem = Some(("The session was not forked".into(), message));
                        cx.notify();
                    });
                    this.show_thread(source, window, cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// The composer that the next session takes over.
    fn draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Composer> {
        if let Some(draft) = &self.draft {
            return draft.clone();
        }
        let name = self
            .agent
            .as_ref()
            .map(|agent| self.connections.read(cx).agent_name(agent, cx))
            .unwrap_or_default();
        let workspace = self.workspace.clone();
        let draft = cx.new(|cx| {
            let mut composer = Composer::new(name, workspace, window, cx);
            composer.set_placeholder(PLACEHOLDER, window, cx);
            composer
        });
        self.draft = Some(draft.clone());
        draft
    }

    fn add_thread(
        &mut self,
        agent: AgentId,
        thread: Entity<acp_thread::AcpThread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.connections.read(cx).agent_name(&agent, cx);
        let composer = self.draft(window, cx);
        self.draft = None;
        let params = ThreadViewParams {
            agent,
            agent_name: name,
            thread,
            connections: self.connections.clone(),
            composer,
            queue: std::mem::take(&mut self.queue),
            snapshots: self.snapshots.clone(),
            workspace: self.workspace.clone(),
            project: self.project.clone(),
        };
        let view = cx.new(|cx| ThreadView::new(params, window, cx));
        self._thread_subscriptions
            .push(cx.subscribe_in(&view, window, Self::handle_thread_event));
        self._thread_subscriptions
            .push(cx.observe(&view, |_, _, cx| cx.notify()));
        let thread = view.read(cx).thread.clone();
        self.watch_session(&view, &thread, window, cx);
        self.threads.push(view.clone());
        self.show_thread(view.clone(), window, cx);
        if std::mem::take(&mut self.sends_draft) {
            view.update(cx, |view, cx| view.send_message(&SendMessage, window, cx));
        }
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
        self.mark_seen(window, cx);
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
                self.keep_draft_of(thread, cx);
                self.forget_thread(thread, cx);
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
            ThreadViewEvent::OpenSession(session) => {
                if thread.read(cx).is_unused(cx) {
                    self.keep_draft_of(thread, cx);
                    self.forget_thread(thread, cx);
                    thread.update(cx, |thread, cx| thread.close(cx));
                }
                self.open_session(Some(session.clone()), window, cx);
            }
            ThreadViewEvent::Fork { entry_count } => {
                self.fork_session(thread.clone(), *entry_count, window, cx);
            }
            ThreadViewEvent::MoveToWorktree => {
                self.ask_to_move_to_worktree(thread.clone(), window, cx);
            }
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
        if is_current && matches!(self.view, View::Thread(_) | View::Starting { .. }) {
            return;
        }
        self.last_agent = Some(agent.clone());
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

    fn forget_thread(&mut self, thread: &Entity<ThreadView>, cx: &mut App) {
        self.forget_attention(thread, cx);
        self.threads.retain(|open| open != thread);
    }

    /// Moves what the user has written in a session to the one that replaces it.
    fn keep_draft_of(&mut self, thread: &Entity<ThreadView>, cx: &mut Context<Self>) {
        self.draft = Some(thread.read(cx).composer.clone());
        self.queue = thread.update(cx, |thread, _| std::mem::take(&mut thread.queue));
    }

    fn close_thread(
        &mut self,
        thread: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forget_thread(&thread, cx);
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

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .when(self.agent.is_some(), |this| {
                this.child(self.render_history_button(cx))
            })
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
                            menu = menu.custom_entry(
                                move |_, _| {
                                    let icon = match &icon {
                                        Some(svg) => Icon::from_external_svg(svg.clone()),
                                        None => Icon::new(IconName::Sparkle),
                                    };
                                    h_flex()
                                        .min_w(rems_from_px(180_f32))
                                        .w_full()
                                        .gap_2()
                                        .child(icon.size(IconSize::Small).color(Color::Muted))
                                        .child(div().flex_1().child(Label::new(name.clone())))
                                        .when(is_selected, |this| {
                                            this.child(
                                                Icon::new(IconName::Check)
                                                    .size(IconSize::Small)
                                                    .color(Color::Accent),
                                            )
                                        })
                                        .into_any_element()
                                },
                                move |window, cx| {
                                    this.update(cx, |this, cx| {
                                        this.focus_handle.focus(window, cx);
                                        this.select_agent(agent.clone(), window, cx)
                                    })
                                    .ok();
                                },
                            );
                        }
                        menu = menu.separator();
                        if let Some(agent) = selected {
                            let this = this.clone();
                            menu = menu.entry("Show Protocol Log", None, move |window, cx| {
                                this.update(cx, |this, cx| {
                                    this.show_protocol_log(agent.clone(), window, cx)
                                })
                                .ok();
                            });
                        }
                        menu.action("Manage Agents…", manage_agents())
                    }))
                })
                .into_any_element(),
        )
    }

    fn render_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
                    .on_click(|_, window, cx| window.dispatch_action(manage_agents(), cx)),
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
                Button::new("open-project", "Open Folder…")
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
            View::Idle if self.agent.is_none() => self.render_agent_choice(cx),
            View::Idle | View::Thread(_) => div().flex_1().into_any_element(),
            View::Starting { status, is_new } => {
                self.render_starting(status.clone(), *is_new, window, cx)
            }
            View::Failed(message) => message_view(
                Icon::new(IconName::Warning),
                "The agent could not start",
                Some(message.clone()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("retry-start", "Try Again")
                            .style(ButtonStyle::Outlined)
                            .size(ButtonSize::Medium)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_session(None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("show-start-log", "Show Log")
                            .size(ButtonSize::Medium)
                            .color(Color::Muted)
                            .tooltip(Tooltip::text("Messages Between Fly Code and the Agent"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(agent) = this.agent.clone() {
                                    this.show_protocol_log(agent, window, cx);
                                }
                            })),
                    ),
            )
            .into_any_element(),
            View::SignIn(sign_in) => self.render_sign_in(sign_in, cx).into_any_element(),
        }
    }

    /// The panel while the agent starts. A message can already be written, and even sent.
    fn render_starting(
        &self,
        status: SharedString,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(composer) = self.draft.clone() else {
            return div().flex_1().into_any_element();
        };
        let body = if is_new {
            let this = cx.weak_entity();
            let recent = self
                .agent
                .as_ref()
                .map(|agent| self.connections.read(cx).past_sessions(agent).to_vec())
                .unwrap_or_default();
            welcome::render_welcome(
                &composer,
                &recent,
                Rc::new(move |session, window, cx| {
                    this.update(cx, |this, cx| this.open_session(Some(session), window, cx))
                        .ok();
                }),
                self.can_use_worktree(cx).then(|| welcome::WorktreeOffer {
                    other_session: None,
                }),
                cx,
            )
        } else {
            div().flex_1().into_any_element()
        };
        let status = if self.sends_draft {
            "Your message is sent once the agent has started".into()
        } else {
            status
        };
        let is_disabled = self.sends_draft || composer.read(cx).is_empty(cx);
        let send = action_button("send", IconName::ArrowUp, "Send", is_disabled, true, cx)
            .tooltip(Tooltip::for_action_title_in(
                "Send",
                &SendMessage,
                &composer.focus_handle(cx),
            ))
            .when(!is_disabled, |this| {
                this.on_click(cx.listener(|this, _, _, cx| this.send_when_started(cx)))
            })
            .into_any_element();
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_action(cx.listener(|this, _: &SendMessage, _, cx| this.send_when_started(cx)))
            .child(body)
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .px_4()
                    .pb_2()
                    .gap_2()
                    .child(
                        Icon::new(IconName::LoadCircle)
                            .size(IconSize::Small)
                            .color(Color::Muted)
                            .with_rotate_animation(2),
                    )
                    .child(
                        div().min_w_0().child(
                            Label::new(status)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    ),
            )
            .child(render_composer(&composer, [], [send], window, cx))
            .into_any_element()
    }

    fn send_when_started(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.draft else { return };
        if draft.read(cx).is_choosing_mention(cx) {
            cx.propagate();
        } else if !draft.read(cx).is_empty(cx) {
            self.sends_draft = true;
            cx.notify();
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
        .child(
            icon.size(IconSize::Custom(rems_from_px(28_f32)))
                .color(Color::Muted),
        )
        .child(
            v_flex()
                .w_full()
                .max_w(rems_from_px(360_f32))
                .gap_1()
                .text_align(TextAlign::Center)
                .child(Label::new(title.into()).weight(gpui::FontWeight::SEMIBOLD))
                .children(description.map(|description| {
                    Label::new(description)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                })),
        )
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
            View::Starting { .. } if let Some(draft) = &self.draft => draft.focus_handle(cx),
            View::Idle if self.is_choosing_agent(cx) => self.choice_focus_handle.clone(),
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
        self.is_active = false;
        cx.defer_in(window, move |this, window, cx| {
            this.is_active = active && this.is_in_open_dock(cx);
            if this.is_active {
                this.start_if_idle(window, cx);
                this.mark_seen(window, cx);
            }
        });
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
        self.accept_drops(v_flex().id("agent-panel"), cx)
            .key_context(PANEL_KEY)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, window, cx| {
                    cx.defer_in(window, |this, window, cx| {
                        let focus = &this.focus_handle;
                        if focus.is_focused(window) || !focus.contains_focused(window, cx) {
                            this.focus_composer(window, cx);
                        }
                    });
                }),
            )
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background)
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session(window, cx)))
            .when(self.agent.is_some(), |this| {
                this.child(self.render_header(cx))
            })
            .child(self.worktree_bar.clone())
            .child(self.render_body(window, cx))
            .children(self.render_early_question(cx))
            .children(self.render_waiting_draft(window, cx))
    }
}

fn manage_agents() -> Box<dyn Action> {
    use flycode_actions::agent_manager::{Open, Section};
    Box::new(Open {
        section: Some(Section::Agents),
    })
}
