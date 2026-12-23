//! Lets a panel's page run ACP agents.
//!
//! The host owns the agent processes and the sessions. The page only sees JSON snapshots and
//! sends requests, so the agent's file access and terminals go through the project as usual.

use crate::session_snapshot;
use acp_thread::{
    AcpThread, AcpThreadEvent, AgentConnection, AgentThreadEntry, AuthRequired, ElicitationEntryId,
    ElicitationStatus, ElicitationStore, ElicitationStoreEvent, PermissionRequestId,
    SelectedPermissionOutcome, SubmissionResponse, auth_methods,
};
use agent_client_protocol::v2::schema as acp_v2;
use agent_servers::{AgentServer, AgentServerDelegate, CustomAgentServer};
use anyhow::{Context as _, Result, anyhow};
use collections::{BTreeSet, HashMap, IndexMap};
use editor::Editor;
use futures::{FutureExt as _, future::Shared};
use gpui::{
    AnyWindowHandle, App, Context, Entity, EventEmitter, PromptLevel, SharedString, Subscription,
    Task, WeakEntity, Window,
};
use language::Point;
use project::{AgentId, Project, agent_server_store::AgentServersUpdated};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{path::PathBuf, rc::Rc, time::Duration};
use util::ResultExt as _;
use workspace::Workspace;

/// How long changes to a session are collected before the page hears of them.
const UPDATE_INTERVAL: Duration = Duration::from_millis(50);
/// How often the output of running commands is read again.
const TERMINAL_INTERVAL: Duration = Duration::from_millis(500);

type ConnectionTask = Shared<Task<Result<Rc<dyn AgentConnection>, BridgeError>>>;
pub(crate) type AgentServerFactory =
    Rc<dyn Fn(&AgentId, &Entity<Project>, &App) -> Option<Rc<dyn AgentServer>>>;

/// An error the page can tell apart by its code.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BridgeError {
    pub code: &'static str,
    pub message: SharedString,
    pub data: Value,
}

impl BridgeError {
    fn new(code: &'static str, message: impl Into<SharedString>) -> Self {
        Self {
            code,
            message: message.into(),
            data: Value::Null,
        }
    }

    fn auth_required(error: AuthRequired, connection: &dyn AgentConnection) -> Self {
        Self {
            code: "authRequired",
            message: error
                .description
                .unwrap_or_else(|| "The agent requires you to sign in".into())
                .into(),
            data: json!({ "authMethods": auth_methods_json(connection) }),
        }
    }

    fn from_agent(error: anyhow::Error, connection: &dyn AgentConnection) -> Self {
        match AuthRequired::from_error(&error) {
            Some(error) => Self::auth_required(error, connection),
            None => error.into(),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message, "data": self.data })
    }
}

impl From<anyhow::Error> for BridgeError {
    fn from(error: anyhow::Error) -> Self {
        Self::new("failed", format!("{error:#}"))
    }
}

pub(crate) type BridgeResult = Result<Value, BridgeError>;

/// A message for the page that it did not ask for.
pub(crate) struct BridgeEvent {
    pub name: &'static str,
    pub payload: Value,
}

pub(crate) struct AgentBridge {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    project: Entity<Project>,
    allowed_agents: Vec<AgentId>,
    agent_server_factory: AgentServerFactory,
    connections: HashMap<AgentId, ConnectionTask>,
    open_connections: HashMap<AgentId, OpenConnection>,
    sessions: IndexMap<acp_v2::SessionId, Session>,
    update_task: Option<Task<()>>,
    terminal_task: Option<Task<()>>,
}

struct OpenConnection {
    connection: Rc<dyn AgentConnection>,
    _elicitations: Option<Subscription>,
}

struct Session {
    agent: AgentId,
    thread: Entity<AcpThread>,
    error: Option<SharedString>,
    changed_entries: BTreeSet<usize>,
    is_changed: bool,
    _subscription: Subscription,
}

impl EventEmitter<BridgeEvent> for AgentBridge {}

#[derive(Deserialize)]
struct AgentParams {
    agent: SharedString,
}

#[derive(Deserialize)]
struct AuthenticateParams {
    agent: SharedString,
    method: String,
}

#[derive(Deserialize)]
struct SessionParams {
    session: String,
}

#[derive(Deserialize)]
struct PromptParams {
    session: String,
    text: String,
    /// Paths of project files to send along as links.
    #[serde(default)]
    files: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct PermissionParams {
    session: String,
    permission: PermissionRequestId,
    option: String,
}

#[derive(Deserialize)]
struct ConfigOptionParams {
    session: String,
    option: String,
    value: Value,
}

#[derive(Deserialize)]
struct OpenFileParams {
    path: PathBuf,
    /// Counted from 1.
    line: Option<u32>,
}

impl AgentBridge {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        allowed_agents: Vec<AgentId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(
            &project.read(cx).agent_server_store().clone(),
            |_, _, _: &AgentServersUpdated, cx| {
                cx.emit(BridgeEvent {
                    name: "agents.changed",
                    payload: Value::Null,
                })
            },
        )
        .detach();
        cx.on_release(|this, _| {
            for open in this.open_connections.values() {
                open.connection.shutdown();
            }
        })
        .detach();
        Self {
            workspace,
            window: window.window_handle(),
            project,
            allowed_agents,
            agent_server_factory: Rc::new(|agent, project, cx| {
                let store = project.read(cx).agent_server_store().read(cx);
                store
                    .external_agents()
                    .any(|id| id == agent)
                    .then(|| Rc::new(CustomAgentServer::new(agent.clone())) as Rc<dyn AgentServer>)
            }),
            connections: HashMap::default(),
            open_connections: HashMap::default(),
            sessions: IndexMap::default(),
            update_task: None,
            terminal_task: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_agent_server_factory(&mut self, factory: AgentServerFactory) {
        self.agent_server_factory = factory;
    }

    pub(crate) fn handle_request(
        &mut self,
        method: &str,
        params: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<BridgeResult> {
        let result = match method {
            "agents.list" => Ok(Task::ready(Ok(self.list_agents(cx)))),
            "agents.openRegistry" => {
                window.dispatch_action(Box::new(flycode_actions::AcpRegistry), cx);
                Ok(Task::ready(Ok(Value::Null)))
            }
            "agent.authenticate" => {
                parse(params).map(|params| self.authenticate(params, window, cx))
            }
            "session.create" => {
                parse(params).map(|AgentParams { agent }| self.create_session(agent, cx))
            }
            "session.list" => Ok(Task::ready(Ok(self.list_sessions(cx)))),
            "session.prompt" => parse(params).map(|params| self.prompt(params, cx)),
            "session.cancel" => {
                parse(params).map(|SessionParams { session }| match self.thread(&session) {
                    Ok(thread) => {
                        let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
                        cx.spawn(async move |_, _| {
                            cancel.await?;
                            Ok(Value::Null)
                        })
                    }
                    Err(error) => Task::ready(Err(error)),
                })
            }
            "session.close" => {
                parse(params).map(|SessionParams { session }| self.close_session(&session, cx))
            }
            "session.respondToPermission" => {
                parse(params).map(|params| Task::ready(self.respond_to_permission(params, cx)))
            }
            "session.setConfigOption" => {
                parse(params).map(|params| self.set_config_option(params, cx))
            }
            "workspace.activeFile" => Ok(Task::ready(self.active_file(cx))),
            "workspace.openFile" => parse(params).map(|params| self.open_file(params, window, cx)),
            _ => Err(BridgeError::new(
                "unknownMethod",
                format!("Unknown method `{method}`"),
            )),
        };
        result.unwrap_or_else(|error| Task::ready(Err(error)))
    }

    /// The agents that the extension may run and the user has set up.
    fn list_agents(&self, cx: &App) -> Value {
        let store = self.project.read(cx).agent_server_store().read(cx);
        let agents = self
            .allowed_agents
            .iter()
            .filter(|agent| (self.agent_server_factory)(agent, &self.project, cx).is_some())
            .map(|agent| {
                json!({
                    "id": agent,
                    "name": store.agent_display_name(agent).unwrap_or_else(|| agent.0.clone()),
                })
            })
            .collect::<Vec<_>>();
        json!({ "agents": agents })
    }

    fn connect(&mut self, agent: SharedString, cx: &mut Context<Self>) -> ConnectionTask {
        let agent = AgentId::new(agent);
        if let Some(connection) = self.connections.get(&agent) {
            return connection.clone();
        }
        let server = if !self.allowed_agents.contains(&agent) {
            Err(BridgeError::new(
                "notAllowed",
                format!("The extension does not declare the agent `{agent}`"),
            ))
        } else {
            (self.agent_server_factory)(&agent, &self.project, cx).ok_or_else(|| {
                BridgeError::new(
                    "notConfigured",
                    format!("The agent `{agent}` is not in the `agent_servers` setting"),
                )
            })
        };
        let server = match server {
            Ok(server) => server,
            Err(error) => return Task::ready(Err(error)).shared(),
        };

        let (status_tx, mut status_rx) = watch::channel(None);
        let delegate = AgentServerDelegate::new(
            self.project.read(cx).agent_server_store().clone(),
            None,
            Some(status_tx),
        );
        cx.spawn({
            let agent = agent.clone();
            async move |this, cx| {
                while let Ok(status) = status_rx.recv().await {
                    let sent = this.update(cx, |_, cx| {
                        cx.emit(BridgeEvent {
                            name: "agent.status",
                            payload: json!({ "agent": agent, "message": status }),
                        })
                    });
                    if sent.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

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
        self.connections.insert(agent, task.clone());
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
                    this.answer_elicitation(ElicitationOwner::Connection(store), id.clone(), cx);
                }
            })
        });
        self.open_connections.insert(
            agent,
            OpenConnection {
                connection,
                _elicitations: elicitations,
            },
        );
    }

    /// Forgets a connection whose agent has exited, so that the next session starts it again.
    fn connection_lost(&mut self, agent: &AgentId) {
        self.connections.remove(agent);
        if let Some(open) = self.open_connections.remove(agent) {
            open.connection.shutdown();
        }
    }

    fn authenticate(
        &mut self,
        params: AuthenticateParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<BridgeResult> {
        let connection = self.connect(params.agent, cx);
        let method = acp_v2::AuthMethodId::new(params.method);
        cx.spawn_in(window, async move |this, cx| {
            let connection = connection.await?;
            if !connection.auth_methods().iter().any(|advertised| {
                advertised.method_id() == &method && auth_methods::is_supported(advertised)
            }) {
                return Err(anyhow!("The agent does not offer this way to sign in").into());
            }

            let terminal_login = cx
                .update(|_, cx| connection.terminal_auth_task(&method, cx))
                .map_err(BridgeError::from)?;
            if let Some(login) = terminal_login {
                let login = login.await?;
                let status = this
                    .update_in(cx, |this, window, cx| {
                        this.workspace.update(cx, |workspace, cx| {
                            workspace.spawn_in_terminal(login, window, cx)
                        })
                    })
                    .map_err(BridgeError::from)??
                    .await
                    .context("The sign-in command did not run")??;
                if !status.success() {
                    return Err(anyhow!("The sign-in command failed: {status}").into());
                }
            } else {
                cx.update(|_, cx| connection.authenticate(method, cx))
                    .map_err(BridgeError::from)?
                    .await?;
            }
            Ok(Value::Null)
        })
    }

    fn create_session(
        &mut self,
        agent: SharedString,
        cx: &mut Context<Self>,
    ) -> Task<BridgeResult> {
        if self.project.read(cx).visible_worktrees(cx).next().is_none() {
            return Task::ready(Err(BridgeError::new(
                "noProject",
                "Open a folder before starting a session",
            )));
        }

        let connection = self.connect(agent.clone(), cx);
        cx.spawn(async move |this, cx| {
            let connection = connection.await?;
            let thread = this
                .update(cx, |this, cx| {
                    let project = this.project.clone();
                    let work_dirs = project.read(cx).default_path_list(cx);
                    connection.clone().new_session(project, work_dirs, cx)
                })
                .map_err(BridgeError::from)?
                .await
                .map_err(|error| BridgeError::from_agent(error, connection.as_ref()))?;
            this.update(cx, |this, cx| {
                this.add_session(AgentId::new(agent), thread, cx)
            })
            .map_err(BridgeError::from)
        })
    }

    fn add_session(
        &mut self,
        agent: AgentId,
        thread: Entity<AcpThread>,
        cx: &mut Context<Self>,
    ) -> Value {
        let id = thread.read(cx).session_id().clone();
        let subscription = cx.subscribe(&thread, {
            let id = id.clone();
            move |this, _, event, cx| this.handle_thread_event(&id, event, cx)
        });
        let session = Session {
            agent,
            thread,
            error: None,
            changed_entries: BTreeSet::default(),
            is_changed: false,
            _subscription: subscription,
        };
        let snapshot = session.snapshot(None, cx);
        self.sessions.insert(id, session);
        snapshot
    }

    fn list_sessions(&self, cx: &App) -> Value {
        json!({
            "sessions": self
                .sessions
                .values()
                .map(|session| session.snapshot(None, cx))
                .collect::<Vec<_>>(),
        })
    }

    fn thread(&self, session: &str) -> Result<Entity<AcpThread>, BridgeError> {
        self.sessions
            .get(&acp_v2::SessionId::new(session))
            .map(|session| session.thread.clone())
            .ok_or_else(|| BridgeError::new("unknownSession", "The session is not open"))
    }

    fn prompt(&mut self, params: PromptParams, cx: &mut Context<Self>) -> Task<BridgeResult> {
        let thread = match self.thread(&params.session) {
            Ok(thread) => thread,
            Err(error) => return Task::ready(Err(error)),
        };
        let mut content = vec![acp_v2::ContentBlock::from(params.text)];
        for path in params.files {
            match self.file_link(&path, cx) {
                Ok(link) => content.push(acp_v2::ContentBlock::ResourceLink(link)),
                Err(error) => return Task::ready(Err(error.into())),
            }
        }
        if let Some(session) = self
            .sessions
            .get_mut(&acp_v2::SessionId::new(params.session))
        {
            session.error = None;
        }

        let connection = thread.read(cx).connection().clone();
        let id = thread.read(cx).session_id().clone();
        let submission = thread.update(cx, |thread, cx| thread.send(content, cx));
        cx.spawn(async move |this, cx| {
            let response = match submission.await {
                Ok(response) => response,
                Err(error) => {
                    let error = BridgeError::from_agent(error, connection.as_ref());
                    this.update(cx, |this, cx| {
                        if let Some(session) = this.sessions.get_mut(&id) {
                            session.error.get_or_insert(error.message.clone());
                        }
                        this.session_changed(&id, None, cx);
                    })
                    .ok();
                    return Err(error);
                }
            };
            let stop_reason = match response {
                Some(SubmissionResponse::LegacyCompleted(response)) => {
                    serde_json::to_value(response.stop_reason).log_err()
                }
                Some(SubmissionResponse::Accepted(_)) | None => None,
            };
            Ok(json!({ "stopReason": stop_reason }))
        })
    }

    fn file_link(&self, path: &PathBuf, cx: &App) -> Result<acp_v2::ResourceLink> {
        self.project
            .read(cx)
            .project_path_for_absolute_path(path, cx)
            .with_context(|| format!("{path:?} is not in the project"))?;
        let uri = url::Url::from_file_path(path)
            .map_err(|()| anyhow!("{path:?} is not an absolute path"))?;
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        Ok(acp_v2::ResourceLink::new(name, uri.to_string()))
    }

    fn close_session(&mut self, session: &str, cx: &mut Context<Self>) -> Task<BridgeResult> {
        let Some(session) = self.sessions.shift_remove(&acp_v2::SessionId::new(session)) else {
            return Task::ready(Ok(Value::Null));
        };
        let connection = session.thread.read(cx).connection().clone();
        let id = session.thread.read(cx).session_id().clone();
        let cancel = session.thread.update(cx, |thread, cx| thread.cancel(cx));
        let close = connection
            .supports_close_session()
            .then(|| connection.close_session(&id, cx));
        cx.spawn(async move |_, _| {
            cancel.await.log_err();
            if let Some(close) = close {
                close.await.log_err();
            }
            Ok(Value::Null)
        })
    }

    fn respond_to_permission(
        &mut self,
        params: PermissionParams,
        cx: &mut Context<Self>,
    ) -> BridgeResult {
        let thread = self.thread(&params.session)?;
        let option_id = acp_v2::PermissionOptionId::new(params.option);
        thread.update(cx, |thread, cx| {
            let request = thread
                .permission_request(params.permission)
                .context("The permission request was already answered")?;
            if let Some(options) = request.legacy_options() {
                let kind = options
                    .option_for_id(&option_id)
                    .context("The agent did not offer this option")?
                    .kind
                    .clone();
                thread.authorize_permission_request(
                    params.permission,
                    SelectedPermissionOutcome::new(option_id, kind),
                    cx,
                );
            } else {
                thread.select_permission_option(params.permission, option_id, cx);
            }
            anyhow::Ok(())
        })?;
        Ok(Value::Null)
    }

    fn set_config_option(
        &mut self,
        params: ConfigOptionParams,
        cx: &mut Context<Self>,
    ) -> Task<BridgeResult> {
        let thread = match self.thread(&params.session) {
            Ok(thread) => thread,
            Err(error) => return Task::ready(Err(error)),
        };
        let value = match params.value {
            Value::Bool(value) => acp_v2::SessionConfigOptionValue::Boolean { value },
            Value::String(value) => acp_v2::SessionConfigOptionValue::Id {
                value: acp_v2::SessionConfigValueId::new(value),
            },
            _ => {
                return Task::ready(Err(BridgeError::new(
                    "invalidParams",
                    "The value must be a string or a boolean",
                )));
            }
        };
        let session_id = thread.read(cx).session_id().clone();
        let Some(options) = thread
            .read(cx)
            .connection()
            .clone()
            .session_config_options(&session_id, cx)
        else {
            return Task::ready(Err(anyhow!("The agent has no options to change").into()));
        };
        let update =
            options.set_config_option(acp_v2::SessionConfigId::new(params.option), value, cx);
        cx.spawn(async move |this, cx| {
            update.await?;
            this.update(cx, |this, cx| {
                this.session_changed(&session_id, None, cx);
            })
            .map_err(BridgeError::from)?;
            Ok(Value::Null)
        })
    }

    fn active_file(&self, cx: &App) -> BridgeResult {
        let path = self
            .workspace
            .read_with(cx, |workspace, cx| {
                let path = workspace.active_item(cx)?.project_path(cx)?;
                workspace.project().read(cx).absolute_path(&path, cx)
            })
            .map_err(BridgeError::from)?;
        Ok(json!({ "path": path }))
    }

    fn open_file(
        &self,
        params: OpenFileParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<BridgeResult> {
        let Some(path) = self
            .project
            .read(cx)
            .project_path_for_absolute_path(&params.path, cx)
        else {
            return Task::ready(Err(
                anyhow!("{:?} is not in the project", params.path).into()
            ));
        };
        let open = self.workspace.update(cx, |workspace, cx| {
            workspace.open_path(path, None, true, window, cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            let item = open.map_err(BridgeError::from)?.await?;
            if let Some(line) = params.line
                && let Some(editor) = item.downcast::<Editor>()
            {
                editor
                    .update_in(cx, |editor, window, cx| {
                        let point = Point::new(line.saturating_sub(1), 0);
                        editor.go_to_singleton_buffer_point(point, window, cx);
                    })
                    .map_err(BridgeError::from)?;
            }
            Ok(Value::Null)
        })
    }

    fn handle_thread_event(
        &mut self,
        id: &acp_v2::SessionId,
        event: &AcpThreadEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        let entry_count = session.thread.read(cx).entries().len();
        match event {
            AcpThreadEvent::NewEntry => {
                session.changed_entries.extend(entry_count.checked_sub(1));
            }
            AcpThreadEvent::EntryUpdated(index) => {
                session.changed_entries.insert(*index);
            }
            AcpThreadEvent::EntriesRemoved(range) => {
                session.changed_entries.extend(range.start..entry_count);
            }
            AcpThreadEvent::LoadError(error) => {
                session.error = Some(error.to_string().into());
                let agent = session.agent.clone();
                self.connection_lost(&agent);
            }
            AcpThreadEvent::ConnectionLost => {
                session.error = Some("The agent has stopped".into());
                let agent = session.agent.clone();
                self.connection_lost(&agent);
            }
            AcpThreadEvent::Refusal => {
                session.error = Some("The agent refused to answer".into());
            }
            AcpThreadEvent::ElicitationRequested(elicitation) => {
                let owner = ElicitationOwner::Session(session.thread.clone());
                self.answer_elicitation(owner, elicitation.clone(), cx);
            }
            _ => {}
        }
        self.session_changed(id, None, cx);
    }

    fn session_changed(
        &mut self,
        id: &acp_v2::SessionId,
        entry: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.sessions.get_mut(id) {
            session.is_changed = true;
            session.changed_entries.extend(entry);
        }
        if self.update_task.is_none() {
            self.update_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UPDATE_INTERVAL).await;
                this.update(cx, |this, cx| this.send_updates(cx)).ok();
            }));
        }
    }

    fn send_updates(&mut self, cx: &mut Context<Self>) {
        self.update_task = None;
        let mut has_running_terminal = false;
        for session in self.sessions.values_mut() {
            has_running_terminal |= session.running_terminals(cx).next().is_some();
            if !std::mem::take(&mut session.is_changed) {
                continue;
            }
            let changed_entries = std::mem::take(&mut session.changed_entries);
            cx.emit(BridgeEvent {
                name: "session.updated",
                payload: session.snapshot(Some(&changed_entries), cx),
            });
        }
        if has_running_terminal && self.terminal_task.is_none() {
            self.terminal_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TERMINAL_INTERVAL).await;
                this.update(cx, |this, cx| {
                    this.terminal_task = None;
                    let running = this
                        .sessions
                        .iter()
                        .flat_map(|(id, session)| {
                            session
                                .running_terminals(cx)
                                .map(|entry| (id.clone(), entry))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    for (id, entry) in running {
                        this.session_changed(&id, Some(entry), cx);
                    }
                })
                .ok();
            }));
        }
    }

    /// Answers a question from the agent that is not about a permission.
    ///
    /// Asking to open a web page, which agents do to sign in, is put to the user in a dialog of
    /// the editor and not in the page. Forms are declined, as no part of the panel can show one.
    fn answer_elicitation(
        &mut self,
        owner: ElicitationOwner,
        id: ElicitationEntryId,
        cx: &mut Context<Self>,
    ) {
        let Some((message, url)) = owner.pending_url(&id, cx) else {
            cx.defer(move |cx| owner.respond(&id, acp_v2::ElicitationAction::Decline, cx));
            return;
        };
        let window = self.window;
        cx.spawn(async move |_, cx| {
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
}

impl Session {
    /// `entries` limits the snapshot to the entries that changed.
    fn snapshot(&self, entries: Option<&BTreeSet<usize>>, cx: &App) -> Value {
        let thread = self.thread.read(cx);
        let mut value = session_snapshot::session_state(thread, cx);
        value["agent"] = json!(self.agent);
        value["error"] = json!(self.error);
        value["entries"] = match entries {
            Some(entries) => entries
                .iter()
                .filter_map(|index| session_snapshot::entry(thread, *index, cx))
                .collect(),
            None => (0..thread.entries().len())
                .filter_map(|index| session_snapshot::entry(thread, index, cx))
                .collect(),
        };
        value
    }

    fn running_terminals<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = usize> + 'a {
        self.thread
            .read(cx)
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                matches!(entry, AgentThreadEntry::ToolCall(_))
                    && session_snapshot::has_running_terminal(entry, cx)
            })
            .map(|(index, _)| index)
    }
}

/// Where an agent's question is kept until it is answered.
enum ElicitationOwner {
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

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, BridgeError> {
    serde_json::from_value(params)
        .map_err(|error| BridgeError::new("invalidParams", error.to_string()))
}

fn auth_methods_json(connection: &dyn AgentConnection) -> Value {
    connection
        .auth_methods()
        .iter()
        .filter(|method| auth_methods::is_supported(method))
        .map(|method| {
            let (name, description) = match method {
                acp_v2::AuthMethod::Agent(method) => (&method.name, &method.description),
                acp_v2::AuthMethod::Terminal(method) => (&method.name, &method.description),
                _ => return Value::Null,
            };
            json!({
                "id": method.method_id(),
                "name": name,
                "description": description,
            })
        })
        .collect()
}
