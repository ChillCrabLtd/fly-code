mod auth_status;
mod debug_log;
mod protocol_log;
mod runtime;
mod transport;
mod v1;

use debug_log::AcpDebugLog;
pub use debug_log::{AcpDebugMessage, AcpDebugMessageContent, AcpDebugMessageDirection};
pub use protocol_log::{AgentRun, LogEntry, LogEntryKind, LogReader, agent_runs};
#[cfg(any(test, feature = "test-support"))]
pub use v1::test_support;
pub use v1::{AcpConnection, AcpSessionList, GEMINI_TERMINAL_AUTH_METHOD_ID};

use acp_thread::{
    AcpThread, AuthRequired, ElicitationStore, LoadError, elicitation::ElicitationRequest,
};
use action_log::ActionLog;
use agent_client_protocol::{JsonRpcResponse, Protocol, Responder};
use agent_client_protocol::{
    v1::schema::{self as acp, ErrorCode},
    v2::schema as acp_v2,
};
use anyhow::{Context as _, Result, anyhow};
use collections::{HashMap, HashSet};
use futures::{Future, channel::mpsc};
use gpui::{App, AppContext as _, AsyncApp, Entity, SharedString, Subscription, Task, WeakEntity};
use project::agent_server_store::{
    AgentServerCommand, AgentServerStore, ResolvedAgentServerCommand,
};
use project::context_server_store::ContextServerConfiguration;
use project::{AgentId, Project, trusted_worktrees::TrustedWorktrees};
use std::{cell::RefCell, path::PathBuf, process::ExitStatus, rc::Rc, sync::Arc};
use task::SpawnInTerminal;
use thiserror::Error;
use util::ResultExt as _;
use util::path_list::PathList;

const EXIT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// The enabled MCP servers that an agent of this project can start or reach, ordered by name.
///
/// They come from the settings, so that an agent also gets the servers that Fly Code has not
/// started yet or could not start itself. Only commands for the host of a remote project come
/// from the running servers, because the host resolves them. In a project that is not trusted,
/// there are no commands, as they run in its folder.
fn mcp_configurations_for_project(
    project: &Entity<Project>,
    cx: &App,
) -> Vec<(String, Arc<ContextServerConfiguration>)> {
    let store = project.read(cx).context_server_store().read(cx);
    let is_local = project.read(cx).is_local();
    let is_restricted =
        TrustedWorktrees::has_restricted_worktrees(&project.read(cx).worktree_store(), cx);
    let mut configurations = store
        .configured_server_ids()
        .iter()
        .filter_map(|id| {
            let settings = store.settings_for_server(id)?.clone();
            let configuration = Arc::new(ContextServerConfiguration::from_settings(settings)?);
            let configuration = match &*configuration {
                ContextServerConfiguration::Custom { .. } if is_restricted => return None,
                ContextServerConfiguration::Custom { remote, .. } if !is_local => {
                    if !remote {
                        return None;
                    }
                    store.configuration_for_server(id)?
                }
                _ => configuration,
            };
            Some((id.0.to_string(), configuration))
        })
        .collect::<Vec<_>>();
    configurations.sort_by(|(a, _), (b, _)| a.cmp(b));
    configurations
}

fn work_dirs_from_session_info(cwd: PathBuf, additional_directories: Vec<PathBuf>) -> PathList {
    let mut seen_paths = HashSet::default();
    let mut paths = Vec::with_capacity(1 + additional_directories.len());

    seen_paths.insert(cwd.clone());
    paths.push(cwd);

    for path in additional_directories {
        if seen_paths.insert(path.clone()) {
            paths.push(path);
        }
    }

    PathList::new(&paths)
}

async fn exited_load_error_after_drain(
    status: ExitStatus,
    drained: impl Future<Output = ()>,
    debug_log: &AcpDebugLog,
    cx: &AsyncApp,
) -> LoadError {
    let timeout = cx.background_executor().timer(EXIT_DRAIN_TIMEOUT);
    futures::pin_mut!(drained, timeout);
    if let futures::future::Either::Right(_) = futures::future::select(drained, timeout).await {
        log::warn!("Timed out draining ACP output after agent exit");
    }

    LoadError::Exited {
        status,
        stderr: debug_log.trailing_stderr().map(SharedString::from),
    }
}

#[derive(Debug, Error)]
#[error("Unsupported version")]
pub struct UnsupportedVersion;

pub async fn connect(
    agent_id: AgentId,
    project: Entity<Project>,
    command: ResolvedAgentServerCommand,
    agent_server_store: WeakEntity<AgentServerStore>,
    default_mode: Option<acp_v2::SessionConfigValueId>,
    default_config_options: HashMap<String, settings::AgentConfigOptionValue>,
    cx: &mut AsyncApp,
) -> Result<Rc<dyn acp_thread::AgentConnection>> {
    v1::connect(
        agent_id,
        project,
        command,
        agent_server_store,
        default_mode,
        default_config_options,
        cx,
    )
    .await
}

/// Helper for flattening the nested `Result` shapes that come out of
/// `entity.update(cx, |_, cx| fallible_op(cx))` into a single `Result<T,
/// agent_client_protocol::Error>`.
///
/// `anyhow::Error` values get converted via `agent_client_protocol::Error::from`, which
/// downcasts an `agent_client_protocol::Error` back out of `anyhow` when present, so typed
/// errors like auth-required survive the trip.
trait FlattenAcpResult<T> {
    fn flatten_acp(self) -> Result<T, agent_client_protocol::Error>;
}

impl<T, E> FlattenAcpResult<T> for Result<Result<T, E>, anyhow::Error>
where
    E: Into<agent_client_protocol::Error>,
{
    fn flatten_acp(self) -> Result<T, agent_client_protocol::Error> {
        match self {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(err.into()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Holds state needed by foreground work dispatched from background handler closures.
struct ClientContext {
    auth_status: std::rc::Weak<auth_status::ConnectionAuthStatus>,
    sessions: Rc<RefCell<HashMap<acp_v2::SessionId, AcpSession>>>,
    session_list: Rc<RefCell<Option<Rc<AcpSessionList>>>>,
    request_elicitations: Entity<ElicitationStore>,
    /// A v1 agent may only send `subagent_update` after Fly Code advertises the `subagents`
    /// client capability. v2 includes subagents in every session.
    accepts_subagent_updates: bool,
}

fn dispatch_queue_closed_error() -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data("ACP foreground dispatch queue closed")
}

/// Work items sent from `Send` handler closures to the `!Send` foreground thread.
trait ForegroundWorkItem: Send {
    fn run(self: Box<Self>, cx: &mut AsyncApp, ctx: &ClientContext);
    fn reject(self: Box<Self>);
}

type ForegroundWork = Box<dyn ForegroundWorkItem>;

struct ForegroundBarrier {
    acknowledgment: futures::channel::oneshot::Sender<()>,
}

impl ForegroundWorkItem for ForegroundBarrier {
    fn run(self: Box<Self>, _cx: &mut AsyncApp, _context: &ClientContext) {
        if self.acknowledgment.send(()).is_err() {
            log::debug!("ACP foreground barrier was cancelled before acknowledgment");
        }
    }

    fn reject(self: Box<Self>) {
        log::debug!("ACP foreground dispatch queue closed before acknowledgment");
    }
}

struct ClientDisconnectWork {
    acknowledgment: futures::channel::oneshot::Sender<()>,
}

impl ForegroundWorkItem for ClientDisconnectWork {
    fn run(self: Box<Self>, cx: &mut AsyncApp, context: &ClientContext) {
        if let Some(status) = context.auth_status.upgrade() {
            status.disconnect();
        }
        let threads = context
            .sessions
            .borrow()
            .values()
            .map(|session| session.thread.clone())
            .collect::<Vec<_>>();
        for thread in threads {
            if let Some(thread) = thread.upgrade() {
                thread.update(cx, |thread, cx| {
                    thread.cancel_outstanding_elicitations(cx);
                    thread.handle_connection_lost(cx);
                    cx.notify();
                });
            }
        }
        context.request_elicitations.update(cx, |store, cx| {
            store.cancel_all(cx);
        });
        if self.acknowledgment.send(()).is_err() {
            log::debug!("ACP disconnect cleanup waiter was cancelled before acknowledgment");
        }
    }

    fn reject(self: Box<Self>) {
        log::debug!("ACP foreground dispatch queue closed before disconnect cleanup");
    }
}

async fn settle_after_disconnect(
    dispatch_tx: mpsc::UnboundedSender<ForegroundWork>,
) -> Result<(), agent_client_protocol::Error> {
    let (acknowledgment, received) = futures::channel::oneshot::channel();
    let work: ForegroundWork = Box::new(ClientDisconnectWork { acknowledgment });
    if let Err(error) = dispatch_tx.unbounded_send(work) {
        error.into_inner().reject();
        return Err(dispatch_queue_closed_error());
    }
    received.await.map_err(|_| dispatch_queue_closed_error())
}

async fn drain_foreground_queue(dispatch_tx: &mpsc::UnboundedSender<ForegroundWork>) -> Result<()> {
    let (acknowledgment, received) = futures::channel::oneshot::channel();
    let barrier: ForegroundWork = Box::new(ForegroundBarrier { acknowledgment });
    if let Err(error) = dispatch_tx.unbounded_send(barrier) {
        error.into_inner().reject();
        return Err(anyhow!(dispatch_queue_closed_error()));
    }
    received
        .await
        .context("ACP foreground dispatch queue closed")
}

struct RequestForegroundWork<Req, Res, P>
where
    Req: Send + 'static,
    Res: JsonRpcResponse + Send + 'static,
    P: Protocol,
{
    request: Req,
    responder: Responder<Res, P>,
    handler: fn(Req, Responder<Res, P>, &mut AsyncApp, &ClientContext),
}

impl<Req, Res, P> ForegroundWorkItem for RequestForegroundWork<Req, Res, P>
where
    Req: Send + 'static,
    Res: JsonRpcResponse + Send + 'static,
    P: Protocol,
{
    fn run(self: Box<Self>, cx: &mut AsyncApp, ctx: &ClientContext) {
        let Self {
            request,
            responder,
            handler,
        } = *self;
        handler(request, responder, cx, ctx);
    }

    fn reject(self: Box<Self>) {
        let Self { responder, .. } = *self;
        log::error!("ACP foreground dispatch queue closed while handling inbound request");
        responder
            .respond_with_error(dispatch_queue_closed_error())
            .log_err();
    }
}

struct NotificationForegroundWork<Notif>
where
    Notif: Send + 'static,
{
    notification: Notif,
    handler: fn(Notif, &mut AsyncApp, &ClientContext),
}

impl<Notif> ForegroundWorkItem for NotificationForegroundWork<Notif>
where
    Notif: Send + 'static,
{
    fn run(self: Box<Self>, cx: &mut AsyncApp, ctx: &ClientContext) {
        let Self {
            notification,
            handler,
        } = *self;
        handler(notification, cx, ctx);
    }

    fn reject(self: Box<Self>) {
        log::error!("ACP foreground dispatch queue closed while handling inbound notification");
    }
}

fn enqueue_request<Req, Res, P>(
    dispatch_tx: &mpsc::UnboundedSender<ForegroundWork>,
    request: Req,
    responder: Responder<Res, P>,
    handler: fn(Req, Responder<Res, P>, &mut AsyncApp, &ClientContext),
) where
    Req: Send + 'static,
    Res: JsonRpcResponse + Send + 'static,
    P: Protocol,
{
    let work: ForegroundWork = Box::new(RequestForegroundWork {
        request,
        responder,
        handler,
    });
    if let Err(err) = dispatch_tx.unbounded_send(work) {
        err.into_inner().reject();
    }
}

fn enqueue_notification<Notif>(
    dispatch_tx: &mpsc::UnboundedSender<ForegroundWork>,
    notification: Notif,
    handler: fn(Notif, &mut AsyncApp, &ClientContext),
) where
    Notif: Send + 'static,
{
    let work: ForegroundWork = Box::new(NotificationForegroundWork {
        notification,
        handler,
    });
    if let Err(err) = dispatch_tx.unbounded_send(work) {
        err.into_inner().reject();
    }
}

#[derive(Clone)]
struct ConfigOptions {
    config_options: Rc<RefCell<Vec<acp_v2::SessionConfigOption>>>,
    tx: Rc<RefCell<watch::Sender<()>>>,
    rx: watch::Receiver<()>,
}

impl ConfigOptions {
    fn new(config_options: Rc<RefCell<Vec<acp_v2::SessionConfigOption>>>) -> Self {
        let (tx, rx) = watch::channel(());
        Self {
            config_options,
            tx: Rc::new(RefCell::new(tx)),
            rx,
        }
    }
}

struct ReadOnlyConfigOptions(ConfigOptions, acp_thread::AgentDescriptionFormat);

impl acp_thread::AgentSessionConfigOptions for ReadOnlyConfigOptions {
    fn description_format(&self) -> acp_thread::AgentDescriptionFormat {
        self.1
    }

    fn config_options(&self) -> Vec<acp_v2::SessionConfigOption> {
        self.0.config_options.borrow().clone()
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn set_config_option(
        &self,
        _config_id: acp_v2::SessionConfigId,
        _value: acp_v2::SessionConfigOptionValue,
        _cx: &mut App,
    ) -> Task<Result<Vec<acp_v2::SessionConfigOption>>> {
        Task::ready(Err(anyhow!("Subagent configuration is read-only")))
    }

    fn watch(&self, _cx: &mut App) -> Option<watch::Receiver<()>> {
        Some(self.0.rx.clone())
    }
}

pub struct AcpSession {
    thread: WeakEntity<AcpThread>,
    /// The root of an announced child session controls when the child is addressable.
    subagent_root: Option<acp_v2::SessionId>,
    replay: Option<Rc<RefCell<SessionReplay>>>,
    suppress_abort_err: bool,
    session_modes: Option<Rc<RefCell<acp::SessionModeState>>>,
    config_options: Option<ConfigOptions>,
    default_config_task: Option<Task<()>>,
    _release_subscription: Subscription,
}

#[derive(Default)]
struct SessionReplay {
    /// In v2 each session, including each child, has its own replay_complete marker.
    /// In v1 only the load response separates history from current updates.
    completed: HashSet<acp_v2::SessionId>,
    finished: bool,
}

impl AcpSession {
    fn is_replaying(&self, id: &acp_v2::SessionId) -> bool {
        self.replay.as_ref().is_some_and(|replay| {
            let replay = replay.borrow();
            !replay.finished && !replay.completed.contains(id)
        })
    }
}

fn terminal_auth_task_id(agent_id: &AgentId, method_id: &acp_v2::AuthMethodId) -> String {
    format!("external-agent-{}-{}-login", agent_id.0, method_id.0)
}

fn terminal_auth_task(
    command: &AgentServerCommand,
    agent_id: &AgentId,
    method: &acp_v2::AuthMethodTerminal,
) -> SpawnInTerminal {
    acp_thread::build_terminal_auth_task(
        terminal_auth_task_id(agent_id, &method.method_id),
        method.name.clone(),
        command.path.to_string_lossy().into_owned(),
        command.args.clone(),
        command.env.clone().unwrap_or_default(),
    )
}

fn first_class_terminal_auth_task(
    agent_id: AgentId,
    store: WeakEntity<AgentServerStore>,
    terminal: acp_v2::AuthMethodTerminal,
    cx: &App,
) -> Task<Result<SpawnInTerminal>> {
    cx.spawn(async move |cx| {
        let ResolvedAgentServerCommand { command, .. } = store
            .update(cx, |store, cx| {
                let agent = store
                    .get_external_agent(&agent_id)
                    .context("Agent server not found")?;
                let environment = terminal
                    .env
                    .iter()
                    .map(|variable| (variable.name.clone(), variable.value.clone()))
                    .collect();
                anyhow::Ok(agent.get_command(
                    terminal.args.clone(),
                    environment,
                    &mut cx.to_async(),
                ))
            })?
            .context("Failed to get agent command")?
            .await?;
        Ok(terminal_auth_task(&command, &agent_id, &terminal))
    })
}

fn map_acp_error(err: agent_client_protocol::Error) -> anyhow::Error {
    let error = anyhow!(err);
    match AuthRequired::from_error(&error) {
        Some(auth_required) => error.context(auth_required),
        None => error,
    }
}

fn session_thread(
    ctx: &ClientContext,
    session_id: &acp_v2::SessionId,
) -> Result<WeakEntity<AcpThread>, agent_client_protocol::Error> {
    let sessions = ctx.sessions.borrow();
    sessions
        .get(session_id)
        .map(|session| session.thread.clone())
        .ok_or_else(|| acp_v2::Error::session_not_found(session_id.clone()).into())
}

/// Applies a `subagent_update` received on `parent`'s stream. The first update for a
/// session announces it: Fly Code creates its thread, routes the session's traffic on this
/// connection, and hands the thread to the parent. Later updates patch the association.
/// The update's `state` is left to the caller because v2 separates history from live
/// state per session, whereas v1 uses the response as the boundary.
fn apply_subagent_update(
    parent: &Entity<AcpThread>,
    update: &acp_v2::SubagentUpdate,
    sessions: &Rc<RefCell<HashMap<acp_v2::SessionId, AcpSession>>>,
    cx: &mut App,
) -> Result<Entity<AcpThread>> {
    let parent_session_id = parent.read(cx).session_id().clone();
    let session_id = update.session_id.clone();
    let parent_work_dirs = parent.read(cx).work_dirs().cloned();
    if let Some(subagent) = parent.read(cx).subagent(&session_id).cloned() {
        subagent.update(cx, |subagent, cx| {
            subagent.update_subagent_association(update, cx)?;
            subagent.inherit_subagent_work_dirs(parent_work_dirs.as_ref(), cx);
            anyhow::Ok(())
        })?;
        return Ok(subagent);
    }
    anyhow::ensure!(
        !sessions.borrow().contains_key(&session_id),
        "Session {session_id} cannot become a subagent of {parent_session_id}"
    );
    let (subagent_root, replay) = {
        let sessions = sessions.borrow();
        let parent = sessions
            .get(&parent_session_id)
            .context("Parent session was released")?;
        (
            parent
                .subagent_root
                .clone()
                .unwrap_or_else(|| parent_session_id.clone()),
            parent
                .replay
                .as_ref()
                .filter(|replay| !replay.borrow().finished)
                .cloned(),
        )
    };

    let (connection, project, parent_action_log) = {
        let parent = parent.read(cx);
        (
            parent.connection().clone(),
            parent.project().clone(),
            parent.action_log().clone(),
        )
    };
    let action_log =
        cx.new(|_| ActionLog::new(project.clone()).with_linked_action_log(parent_action_log));
    let subagent = cx.new(|cx| {
        AcpThread::new(
            Some(parent_session_id),
            None,
            None,
            connection,
            project,
            action_log,
            session_id.clone(),
            watch::Receiver::constant(acp_v2::PromptCapabilities::default()),
            cx,
        )
        .agent_owned()
    });
    subagent.update(cx, |subagent, cx| {
        subagent.update_subagent_association(update, cx)?;
        subagent.inherit_subagent_work_dirs(parent_work_dirs.as_ref(), cx);
        anyhow::Ok(())
    })?;
    let release_subscription = cx.observe_release(&subagent, {
        let sessions = Rc::downgrade(sessions);
        let session_id = session_id.clone();
        let thread_id = subagent.entity_id();
        move |_, _| {
            let Some(sessions) = sessions.upgrade() else {
                return;
            };
            let mut sessions = sessions.borrow_mut();
            if sessions
                .get(&session_id)
                .is_some_and(|session| session.thread.entity_id() == thread_id)
            {
                sessions.remove(&session_id);
            }
        }
    });
    sessions.borrow_mut().insert(
        session_id,
        AcpSession {
            thread: subagent.downgrade(),
            subagent_root: Some(subagent_root),
            replay,
            suppress_abort_err: false,
            session_modes: None,
            config_options: Some(ConfigOptions::new(Rc::new(RefCell::new(Vec::new())))),
            default_config_task: None,
            _release_subscription: release_subscription,
        },
    );
    parent.update(cx, |parent, cx| {
        parent.register_subagent(subagent.clone(), cx)
    });
    Ok(subagent)
}

fn respond_err<T: JsonRpcResponse, P: Protocol>(
    responder: Responder<T, P>,
    err: impl Into<agent_client_protocol::Error>,
) {
    let err = err.into();
    log::warn!(
        "Responding to ACP request `{method}` with error: {err:?}",
        method = responder.method()
    );
    responder.respond_with_error(err).log_err();
}

fn respond_result<T: JsonRpcResponse, P: Protocol>(
    responder: Responder<T, P>,
    result: Result<T, agent_client_protocol::Error>,
) {
    match result {
        Ok(response) => {
            responder.respond(response).log_err();
        }
        Err(err) => respond_err(responder, err),
    }
}

fn handle_elicitation<P: Protocol>(
    args: ElicitationRequest,
    responder: Responder<acp_v2::CreateElicitationResponse, P>,
    respond_with_cancel_action: bool,
    cx: &mut AsyncApp,
    ctx: &ClientContext,
) {
    let cancelled = move || {
        if respond_with_cancel_action {
            Ok(acp_v2::CreateElicitationResponse::new(
                acp_v2::ElicitationAction::Cancel,
            ))
        } else {
            Err(agent_client_protocol::Error::request_cancelled())
        }
    };
    let cancellation = responder.cancellation();
    if cancellation.is_cancelled() {
        return respond_result(responder, cancelled());
    }
    match args.request.scope() {
        acp_v2::ElicitationScope::Session(scope) => {
            let thread = match session_thread(ctx, &scope.session_id) {
                Ok(t) => t,
                Err(e) => return respond_err(responder, e),
            };

            let (elicitation_id, task) = match thread
                .update(cx, |thread, cx| {
                    thread
                        .request_elicitation_with_id(args, cx)
                        .map_err(agent_client_protocol::Error::from)
                })
                .flatten_acp()
            {
                Ok(task) => task,
                Err(e) => return respond_err(responder, e),
            };

            cx.spawn(async move |cx| {
                let result: Result<_, agent_client_protocol::Error> = cancellation
                    .run_until_cancelled(async { Ok(task.await) })
                    .await;

                match result {
                    Ok(response) => {
                        responder.respond(response).log_err();
                    }
                    Err(e) => {
                        if e.code == ErrorCode::RequestCancelled {
                            thread
                                .update(cx, |thread, cx| {
                                    thread.cancel_elicitation(&elicitation_id, cx)
                                })
                                .log_err();
                            respond_result(responder, cancelled());
                        } else {
                            respond_err(responder, e);
                        }
                    }
                }
            })
            .detach();
        }
        acp_v2::ElicitationScope::Request(_) => {
            let store = ctx.request_elicitations.clone();
            let (elicitation_id, task) = match store.update(cx, |store, cx| {
                store
                    .request_elicitation_with_id(args, cx)
                    .map_err(agent_client_protocol::Error::from)
            }) {
                Ok(task) => task,
                Err(e) => return respond_err(responder, e),
            };
            let store = store.downgrade();

            cx.spawn(async move |cx| {
                let result: Result<_, agent_client_protocol::Error> = cancellation
                    .run_until_cancelled(async { Ok(task.await) })
                    .await;

                match result {
                    Ok(response) => {
                        responder.respond(response).log_err();
                    }
                    Err(e) => {
                        if e.code == ErrorCode::RequestCancelled {
                            store
                                .update(cx, |store, cx| {
                                    store.cancel_elicitation(&elicitation_id, cx)
                                })
                                .log_err();
                            respond_result(responder, cancelled());
                        } else {
                            respond_err(responder, e);
                        }
                    }
                }
            })
            .detach();
        }
        _ => {
            respond_err(
                responder,
                agent_client_protocol::Error::invalid_params().data("unknown elicitation scope"),
            );
        }
    }
}

fn handle_v2_complete_elicitation(
    args: acp_v2::CompleteElicitationNotification,
    cx: &mut AsyncApp,
    ctx: &ClientContext,
) {
    let threads = ctx
        .sessions
        .borrow()
        .values()
        .map(|session| session.thread.clone())
        .collect::<Vec<_>>();
    let elicitation_id = args.elicitation_id;

    for thread in threads {
        if let Some(thread) = thread.upgrade() {
            thread.update(cx, |thread, cx| {
                thread.complete_url_elicitation(&elicitation_id, cx);
            });
        }
    }
    ctx.request_elicitations.update(cx, |store, cx| {
        store.complete_url_elicitation(&elicitation_id, cx);
    })
}
