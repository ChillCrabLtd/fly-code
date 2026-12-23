//! Runs the agents of a workspace and answers what they ask outside of a session.

use acp_thread::{
    AcpThread, AgentConnection, AgentSessionInfo, AgentSessionListRequest, AuthRequired,
    ElicitationEntryId, ElicitationStatus, ElicitationStore, ElicitationStoreEvent, auth_methods,
};
use agent_client_protocol::v2::schema as acp_v2;
use agent_servers::{AgentServer, AgentServerDelegate, CustomAgentServer};
use anyhow::{Context as _, Result, anyhow};
use collections::HashMap;
use futures::{FutureExt as _, future::Shared};
use gpui::{
    AnyWindowHandle, App, Context, Entity, EventEmitter, PromptLevel, SharedString, Subscription,
    Task, WeakEntity, Window,
};
use project::{AgentId, Project, agent_server_store::AgentServersUpdated};
use std::rc::Rc;
use util::ResultExt as _;
use workspace::Workspace;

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
    window: AnyWindowHandle,
    project: Entity<Project>,
    connections: HashMap<AgentId, ConnectionTask>,
    open: HashMap<AgentId, OpenConnection>,
}

struct OpenConnection {
    connection: Rc<dyn AgentConnection>,
    past_sessions: Vec<AgentSessionInfo>,
    _elicitations: Option<Subscription>,
    _session_updates: Option<Task<()>>,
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
            cx.subscribe(&store, |this, store, event, cx| {
                if let ElicitationStoreEvent::ElicitationRequested(id) = event {
                    answer_elicitation(
                        ElicitationOwner::Connection(store),
                        id.clone(),
                        this.window,
                        cx,
                    );
                }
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
                _elicitations: elicitations,
                _session_updates: session_updates,
            },
        );
        self.refresh_past_sessions(&agent, cx);
    }

    /// Forgets a connection, so that the next session starts the agent again.
    pub(crate) fn disconnect(&mut self, agent: &AgentId) {
        self.connections.remove(agent);
        if let Some(open) = self.open.remove(agent) {
            open.connection.shutdown();
        }
    }

    /// Whether the agent can list earlier sessions and open them again.
    pub(crate) fn supports_history(&self, agent: &AgentId, cx: &mut App) -> bool {
        self.open.get(agent).is_some_and(|open| {
            open.connection.supports_session_history() && open.connection.session_list(cx).is_some()
        })
    }

    pub(crate) fn past_sessions(&self, agent: &AgentId) -> &[AgentSessionInfo] {
        self.open
            .get(agent)
            .map(|open| open.past_sessions.as_slice())
            .unwrap_or_default()
    }

    pub(crate) fn refresh_past_sessions(&mut self, agent: &AgentId, cx: &mut Context<Self>) {
        let Some(open) = self.open.get(agent) else {
            return;
        };
        if !open.connection.supports_session_history() {
            return;
        }
        let Some(list) = open.connection.session_list(cx) else {
            return;
        };
        let cwd = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf());
        let sessions = list.list_sessions(
            AgentSessionListRequest {
                cwd,
                ..Default::default()
            },
            cx,
        );
        let agent = agent.clone();
        cx.spawn(async move |this, cx| {
            let Some(mut response) = sessions.await.log_err() else {
                return;
            };
            response
                .sessions
                .sort_by_key(|session| std::cmp::Reverse(session.updated_at));
            this.update(cx, |this, cx| {
                if let Some(open) = this.open.get_mut(&agent) {
                    open.past_sessions = response.sessions;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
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

/// Where an agent's question is kept until it is answered.
pub(crate) enum ElicitationOwner {
    Session(Entity<AcpThread>),
    Connection(Entity<ElicitationStore>),
}

impl ElicitationOwner {
    fn pending_url(&self, id: &ElicitationEntryId, cx: &App) -> Option<(String, url::Url)> {
        let (_, elicitation) = match self {
            Self::Session(thread) => thread.read(cx).elicitation(id)?,
            Self::Connection(store) => store.read(cx).elicitation(id)?,
        };
        if !matches!(elicitation.status, ElicitationStatus::Pending { .. }) {
            return None;
        }
        let acp_v2::ElicitationMode::Url(mode) = &elicitation.request.mode else {
            return None;
        };
        let url = url::Url::parse(&mode.url).log_err()?;
        matches!(url.scheme(), "http" | "https").then(|| (elicitation.request.message.clone(), url))
    }

    fn respond(&self, id: &ElicitationEntryId, action: acp_v2::ElicitationAction, cx: &mut App) {
        let response = acp_v2::CreateElicitationResponse::new(action);
        match self {
            Self::Session(thread) => thread.update(cx, |thread, cx| {
                thread.respond_to_elicitation(id, response, cx)
            }),
            Self::Connection(store) => store.update(cx, |store, cx| {
                store.respond_to_elicitation(id, response, cx)
            }),
        }
    }
}

/// Answers a question from the agent that is not about a permission.
///
/// Asking to open a web page, which agents do to sign in, is put to the user in a dialog.
/// Forms are declined, as the panel has no way to fill them in.
pub(crate) fn answer_elicitation(
    owner: ElicitationOwner,
    id: ElicitationEntryId,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    let Some((message, url)) = owner.pending_url(&id, cx) else {
        cx.defer(move |cx| owner.respond(&id, acp_v2::ElicitationAction::Decline, cx));
        return;
    };
    cx.spawn(async move |cx| {
        let answer = window.update(cx, |_, window, cx| {
            window.prompt(
                PromptLevel::Info,
                &message,
                Some(&format!("The agent asks to open this page:\n\n{url}")),
                &["Open", "Cancel"],
                cx,
            )
        });
        let accepted = match answer {
            Ok(answer) => answer.await == Ok(0),
            Err(_) => false,
        };
        cx.update(|cx| {
            if accepted {
                cx.open_url(url.as_str());
            }
            let action = if accepted {
                acp_v2::ElicitationAction::Accept(Default::default())
            } else {
                acp_v2::ElicitationAction::Cancel
            };
            owner.respond(&id, action, cx);
        });
    })
    .detach();
}
