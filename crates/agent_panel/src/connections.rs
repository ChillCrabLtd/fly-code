//! Runs the agents of a workspace and answers what they ask outside of a session.

use crate::question::Question;
use acp_thread::{
    AcpThread, AgentConnection, AgentSessionInfo, AgentSessionList, AgentSessionListRequest,
    AuthRequired, CursorUse, ElicitationStoreEvent, ExistingSession, auth_methods,
};
use agent_client_protocol::v2::schema as acp_v2;
use agent_servers::{AgentServer, AgentServerDelegate, CustomAgentServer};
use anyhow::{Context as _, Result, anyhow};
use collections::{HashMap, HashSet};
use futures::{FutureExt as _, future::Shared};
use gpui::{
    AnyWindowHandle, App, AsyncApp, Context, Entity, EventEmitter, SharedString, Subscription,
    Task, WeakEntity, Window,
};
use project::{AgentId, Project, agent_server_store::AgentServersUpdated};
use std::{path::PathBuf, rc::Rc};
use workspace::Workspace;

/// How many pages of earlier sessions are asked for. Agents decide how long a page is.
const MAX_HISTORY_PAGES: usize = 10;

/// Why an agent or a session could not be started.
#[derive(Clone, Debug)]
pub(crate) enum StartError {
    AuthRequired {
        message: Option<SharedString>,
        methods: Vec<SignInMethod>,
    },
    Failed(SharedString),
}

impl From<anyhow::Error> for StartError {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(format!("{error:#}").into())
    }
}

impl StartError {
    pub(crate) fn from_agent(error: anyhow::Error, connection: &dyn AgentConnection) -> Self {
        match AuthRequired::from_error(&error) {
            Some(error) => Self::AuthRequired {
                message: error.description.map(Into::into),
                methods: sign_in_methods(connection),
            },
            None => error.into(),
        }
    }
}

/// A way to sign in that the agent offers.
#[derive(Clone, Debug)]
pub(crate) struct SignInMethod {
    pub id: acp_v2::AuthMethodId,
    pub name: SharedString,
    pub description: Option<SharedString>,
}

fn sign_in_methods(connection: &dyn AgentConnection) -> Vec<SignInMethod> {
    connection
        .auth_methods()
        .iter()
        .filter(|method| auth_methods::is_supported(method))
        .filter_map(|method| {
            let (name, description) = match method {
                acp_v2::AuthMethod::Agent(method) => (&method.name, &method.description),
                acp_v2::AuthMethod::Terminal(method) => (&method.name, &method.description),
                _ => return None,
            };
            Some(SignInMethod {
                id: method.method_id().clone(),
                name: name.clone().into(),
                description: description.clone().map(Into::into),
            })
        })
        .collect()
}

type ConnectionTask = Shared<Task<Result<Rc<dyn AgentConnection>, StartError>>>;

pub(crate) enum ConnectionsEvent {
    /// The agents that the user has configured changed.
    AgentsChanged,
    /// The agent reported its progress while it is installed or started.
    Status {
        agent: AgentId,
        message: SharedString,
    },
}

pub(crate) struct AgentConnections {
    workspace: WeakEntity<Workspace>,
    pub(crate) window: AnyWindowHandle,
    project: Entity<Project>,
    connections: HashMap<AgentId, ConnectionTask>,
    open: HashMap<AgentId, OpenConnection>,
    /// Questions that belong to no session, oldest first.
    pub(crate) questions: Vec<(AgentId, Entity<Question>)>,
}

struct OpenConnection {
    connection: Rc<dyn AgentConnection>,
    past_sessions: Vec<AgentSessionInfo>,
    history: HistoryState,
    _load_history: Task<()>,
    _elicitations: Option<Subscription>,
    _session_updates: Option<Task<()>>,
}

/// How far the list of an agent's earlier sessions has come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryState {
    /// The agent does not keep sessions, or does not list them.
    Unsupported,
    /// Nothing was loaded yet. When the list is loaded again, the old one stays until then.
    Loading,
    Loaded,
    Failed(SharedString),
}

impl EventEmitter<ConnectionsEvent> for AgentConnections {}

impl AgentConnections {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = project.read(cx).agent_server_store().clone();
        cx.subscribe(&store, |this, store, _: &AgentServersUpdated, cx| {
            let removed = this
                .connections
                .keys()
                .filter(|agent| !store.read(cx).external_agents().any(|id| id == *agent))
                .cloned()
                .collect::<Vec<_>>();
            for agent in removed {
                this.disconnect(&agent);
            }
            cx.emit(ConnectionsEvent::AgentsChanged);
        })
        .detach();
        cx.on_release(|this, _| {
            for open in this.open.values() {
                open.connection.shutdown();
            }
        })
        .detach();
        Self {
            workspace,
            window: window.window_handle(),
            project,
            connections: HashMap::default(),
            open: HashMap::default(),
            questions: Vec::new(),
        }
    }

    /// The agents that the user has configured, ordered by name.
    pub(crate) fn agents(&self, cx: &App) -> Vec<AgentId> {
        let store = self.project.read(cx).agent_server_store().read(cx);
        let mut agents = store.external_agents().cloned().collect::<Vec<_>>();
        agents.sort_by_cached_key(|agent| self.agent_name(agent, cx).to_lowercase());
        agents
    }

    pub(crate) fn agent_name(&self, agent: &AgentId, cx: &App) -> SharedString {
        self.project
            .read(cx)
            .agent_server_store()
            .read(cx)
            .agent_display_name(agent)
            .unwrap_or_else(|| agent.0.clone())
    }

    pub(crate) fn agent_icon(&self, agent: &AgentId, cx: &App) -> Option<SharedString> {
        self.project
            .read(cx)
            .agent_server_store()
            .read(cx)
            .agent_icon(agent)
    }

    fn connect(&mut self, agent: &AgentId, cx: &mut Context<Self>) -> ConnectionTask {
        if let Some(connection) = self.connections.get(agent) {
            return connection.clone();
        }
        let store = self.project.read(cx).agent_server_store().clone();
        if !store.read(cx).external_agents().any(|id| id == agent) {
            let error = StartError::Failed(format!("{agent} is no longer configured.").into());
            return Task::ready(Err(error)).shared();
        }

        let (status_tx, mut status_rx) = watch::channel(None);
        let delegate = AgentServerDelegate::new(store, None, Some(status_tx));
        cx.spawn({
            let agent = agent.clone();
            async move |this, cx| {
                while let Ok(status) = status_rx.recv().await {
                    let Some(message) = status else { continue };
                    let sent = this.update(cx, |_, cx| {
                        cx.emit(ConnectionsEvent::Status {
                            agent: agent.clone(),
                            message: SharedString::from(message),
                        })
                    });
                    if sent.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        let server = Rc::new(CustomAgentServer::new(agent.clone()));
        let connection = server.connect(delegate, self.project.clone(), cx);
        let task = cx
            .spawn({
                let agent = agent.clone();
                async move |this, cx| {
                    let result = connection.await;
                    this.update(cx, |this, cx| match result {
                        Ok(connection) => {
                            this.connection_opened(agent, connection.clone(), cx);
                            Ok(connection)
                        }
                        Err(error) => {
                            this.connections.remove(&agent);
                            Err(error.into())
                        }
                    })?
                }
            })
            .shared();
        self.connections.insert(agent.clone(), task.clone());
        task
    }

    fn connection_opened(
        &mut self,
        agent: AgentId,
        connection: Rc<dyn AgentConnection>,
        cx: &mut Context<Self>,
    ) {
        let elicitations = connection.request_elicitations().map(|store| {
            let agent = agent.clone();
            cx.subscribe(&store, move |this, store, event, cx| match event {
                ElicitationStoreEvent::ElicitationRequested(id) => {
                    this.add_question(agent.clone(), store, id.clone(), cx);
                }
                ElicitationStoreEvent::ElicitationResponded(id) => this.remove_question(id, cx),
                ElicitationStoreEvent::ElicitationUpdated(_) => {}
            })
        });
        let session_updates = connection
            .session_list(cx)
            .and_then(|sessions| sessions.watch(cx))
            .map(|updates| {
                cx.spawn({
                    let agent = agent.clone();
                    async move |this, cx| {
                        while updates.recv().await.is_ok() {
                            let refreshed =
                                this.update(cx, |this, cx| this.refresh_past_sessions(&agent, cx));
                            if refreshed.is_err() {
                                break;
                            }
                        }
                    }
                })
            });
        self.open.insert(
            agent.clone(),
            OpenConnection {
                connection,
                past_sessions: Vec::new(),
                history: HistoryState::Unsupported,
                _load_history: Task::ready(()),
                _elicitations: elicitations,
                _session_updates: session_updates,
            },
        );
        self.refresh_past_sessions(&agent, cx);
    }

    /// Forgets a connection, so that the next session starts the agent again.
    pub(crate) fn disconnect(&mut self, agent: &AgentId) {
        self.connections.remove(agent);
        self.questions.retain(|(owner, _)| owner != agent);
        if let Some(open) = self.open.remove(agent) {
            open.connection.shutdown();
        }
    }

    /// The agents that run at the moment, with what is known about their earlier sessions.
    pub(crate) fn histories(&self) -> impl Iterator<Item = (&AgentId, &HistoryState)> {
        self.open.iter().map(|(agent, open)| (agent, &open.history))
    }

    /// Whether the agent keeps the names that the user gives to sessions.
    pub(crate) fn supports_rename(&self, agent: &AgentId) -> bool {
        self.open
            .get(agent)
            .is_some_and(|open| open.connection.supports_set_title())
    }

    /// Whether the agent can delete sessions for good.
    pub(crate) fn supports_delete(&self, agent: &AgentId, cx: &mut App) -> bool {
        self.open.get(agent).is_some_and(|open| {
            open.connection
                .session_list(cx)
                .is_some_and(|sessions| sessions.supports_delete())
        })
    }

    /// Gives a session that is not open another name.
    pub(crate) fn rename_past_session(
        &mut self,
        agent: &AgentId,
        session: acp_v2::SessionId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let Some(request) = self
            .open
            .get(agent)
            .and_then(|open| open.connection.set_title(&session, title, cx))
        else {
            return Task::ready(Err(anyhow!("The agent does not rename sessions")));
        };
        let agent = agent.clone();
        cx.spawn(async move |this, cx| {
            let stored = request.await?;
            this.update(cx, |this, cx| {
                let past_sessions = this
                    .open
                    .get_mut(&agent)
                    .map(|open| open.past_sessions.as_mut_slice())
                    .unwrap_or_default();
                for past in past_sessions {
                    if past.session_id == session {
                        past.title = Some(stored.clone());
                    }
                }
                cx.notify();
            })
        })
    }

    pub(crate) fn delete_session(
        &mut self,
        agent: &AgentId,
        session: acp_v2::SessionId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let Some(sessions) = self
            .open
            .get(agent)
            .and_then(|open| open.connection.session_list(cx))
            .filter(|sessions| sessions.supports_delete())
        else {
            return Task::ready(Err(anyhow!("The agent does not delete sessions")));
        };
        let request = sessions.delete_session(&session, cx);
        let agent = agent.clone();
        cx.spawn(async move |this, cx| {
            request.await?;
            this.update(cx, |this, cx| {
                if let Some(open) = this.open.get_mut(&agent) {
                    open.past_sessions.retain(|past| past.session_id != session);
                }
                cx.notify();
            })
        })
    }

    pub(crate) fn past_sessions(&self, agent: &AgentId) -> &[AgentSessionInfo] {
        self.open
            .get(agent)
            .map(|open| open.past_sessions.as_slice())
            .unwrap_or_default()
    }

    pub(crate) fn refresh_past_sessions(&mut self, agent: &AgentId, cx: &mut Context<Self>) {
        let cwd = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf());
        let Some(open) = self.open.get_mut(agent) else {
            return;
        };
        if !open.connection.supports_session_history() {
            return;
        }
        let Some(list) = open.connection.session_list(cx) else {
            return;
        };
        if open.history != HistoryState::Loaded {
            open.history = HistoryState::Loading;
        }
        let agent = agent.clone();
        open._load_history = cx.spawn(async move |this, cx| {
            let sessions = load_history(list, cwd, cx).await;
            this.update(cx, |this, cx| {
                let Some(open) = this.open.get_mut(&agent) else {
                    return;
                };
                match sessions {
                    Ok(sessions) => {
                        open.past_sessions = sessions;
                        open.history = HistoryState::Loaded;
                    }
                    Err(error) => {
                        log::error!("Listing the sessions of {agent} failed: {error:#}");
                        if open.history != HistoryState::Loaded {
                            open.history = HistoryState::Failed(format!("{error:#}").into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Starts the agent if needed, and opens a new session or the given earlier one.
    pub(crate) fn open_session(
        &mut self,
        agent: &AgentId,
        past_session: Option<AgentSessionInfo>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<AcpThread>, StartError>> {
        let connection = self.connect(agent, cx);
        cx.spawn(async move |this, cx| {
            let connection = connection.await?;
            let thread = this
                .update(cx, |this, cx| {
                    let project = this.project.clone();
                    let work_dirs = project.read(cx).default_path_list(cx);
                    let agent = connection.clone();
                    match past_session {
                        None => agent.new_session(project, work_dirs, cx),
                        Some(session) => {
                            let work_dirs = session.work_dirs.unwrap_or(work_dirs);
                            if agent.supports_load_session() {
                                agent.load_session(
                                    session.session_id,
                                    project,
                                    work_dirs,
                                    session.title,
                                    cx,
                                )
                            } else {
                                agent.resume_session(
                                    session.session_id,
                                    project,
                                    work_dirs,
                                    session.title,
                                    cx,
                                )
                            }
                        }
                    }
                })
                .map_err(StartError::from)?
                .await
                .map_err(|error| StartError::from_agent(error, connection.as_ref()))?;
            Ok(thread)
        })
    }

    /// Starts a session that knows the first `entry_count` entries of another one, or all of it.
    pub(crate) fn fork_session(
        &mut self,
        agent: &AgentId,
        source: Entity<AcpThread>,
        entry_count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<AcpThread>, StartError>> {
        let connection = source.read(cx).connection().clone();
        let cursor =
            entry_count.and_then(|count| source.read(cx).cursor_at(count, CursorUse::Fork));
        if entry_count.is_some() && cursor.is_none() {
            let error = StartError::Failed("The agent cannot fork the session here.".into());
            return Task::ready(Err(error));
        }
        let work_dirs = source
            .read(cx)
            .work_dirs()
            .cloned()
            .unwrap_or_else(|| self.project.read(cx).default_path_list(cx));
        let title = source.read(cx).title();
        let fork = connection
            .clone()
            .fork_session(&source, cursor, work_dirs.clone(), cx);
        let agent = agent.clone();
        cx.spawn(async move |this, cx| {
            let fork = fork
                .await
                .map_err(|error| StartError::from_agent(error, connection.as_ref()))?;
            match fork {
                ExistingSession::Active(thread) => Ok(thread),
                ExistingSession::ById(id) => {
                    let mut session = AgentSessionInfo::new(id);
                    session.work_dirs = Some(work_dirs);
                    session.title = title;
                    this.update(cx, |this, cx| this.open_session(&agent, Some(session), cx))
                        .map_err(StartError::from)?
                        .await
                }
            }
        })
    }

    pub(crate) fn authenticate(
        &mut self,
        agent: &AgentId,
        method: acp_v2::AuthMethodId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StartError>> {
        let connection = self.connect(agent, cx);
        cx.spawn_in(window, async move |this, cx| {
            let connection = connection.await?;
            let terminal_login = cx
                .update(|_, cx| connection.terminal_auth_task(&method, cx))
                .map_err(StartError::from)?;
            let Some(login) = terminal_login else {
                cx.update(|_, cx| connection.authenticate(method, cx))
                    .map_err(StartError::from)?
                    .await?;
                return Ok(());
            };
            let login = login.await?;
            let status = this
                .update_in(cx, |this, window, cx| {
                    this.workspace.update(cx, |workspace, cx| {
                        workspace.spawn_in_terminal(login, window, cx)
                    })
                })
                .map_err(StartError::from)??
                .await
                .context("The sign-in command did not run")??;
            if !status.success() {
                return Err(anyhow!("The sign-in command failed: {status}").into());
            }
            Ok(())
        })
    }
}

/// Asks for all pages of the earlier sessions, up to [`MAX_HISTORY_PAGES`]. The latest come first.
async fn load_history(
    list: Rc<dyn AgentSessionList>,
    cwd: Option<PathBuf>,
    cx: &mut AsyncApp,
) -> Result<Vec<AgentSessionInfo>> {
    let mut sessions = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_HISTORY_PAGES {
        let request = AgentSessionListRequest {
            cwd: cwd.clone(),
            cursor: cursor.take(),
            ..Default::default()
        };
        let page = cx.update(|cx| list.list_sessions(request, cx)).await?;
        sessions.extend(page.sessions);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let mut seen = HashSet::default();
    sessions.retain(|session: &AgentSessionInfo| seen.insert(session.session_id.clone()));
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    Ok(sessions)
}
