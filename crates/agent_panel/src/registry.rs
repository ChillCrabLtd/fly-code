//! What the agent panels of all windows know about each other's sessions.
//!
//! Every window runs in the same process. A panel reports what its open sessions look like, and
//! the sessions menu, the status bar and the warning about a shared folder read the reports. They
//! never read another panel directly, as it can be in the middle of an update.

use crate::{AgentPanel, attention::SessionState, thread_view::ThreadView};
use agent_client_protocol::v2::schema as acp_v2;
use chrono::{DateTime, Utc};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, Global, SharedString,
    Subscription, WeakEntity,
};
use project::AgentId;
use std::{path::Path, sync::Arc, time::Duration};
use util::ResultExt as _;
use workspace::MultiWorkspace;

/// How long a panel collects changes before it reports them. A session that works changes many
/// times per second.
const REPORT_DELAY: Duration = Duration::from_millis(80);

/// Where an open session is, so that it can be reached from every window.
#[derive(Clone, PartialEq)]
pub(crate) struct SessionHandle {
    pub window: AnyWindowHandle,
    pub panel: WeakEntity<AgentPanel>,
    pub thread: WeakEntity<ThreadView>,
}

impl SessionHandle {
    pub(crate) fn id(&self) -> EntityId {
        self.thread.entity_id()
    }

    /// Brings the window of the session forward and shows the session in it. The window must not
    /// be in the middle of an update.
    pub(crate) fn show(&self, cx: &mut App) {
        cx.activate(true);
        self.window
            .update(cx, |root, window, cx| {
                window.activate_window();
                let Some(workspace) = self
                    .panel
                    .upgrade()
                    .and_then(|panel| panel.read(cx).workspace.upgrade())
                else {
                    return;
                };
                if let Ok(windows) = root.downcast::<MultiWorkspace>() {
                    windows.update(cx, |windows, cx| {
                        windows.activate(workspace.clone(), None, window, cx)
                    });
                }
                let Some(thread) = self.thread.upgrade() else {
                    return;
                };
                workspace.update(cx, |workspace, cx| {
                    AgentPanel::reveal_thread(workspace, thread, window, cx)
                });
            })
            .log_err();
    }

    /// Shows the session once the current update is over.
    pub(crate) fn show_soon(self, cx: &mut App) {
        cx.defer(move |cx| self.show(cx));
    }
}

/// An open session as the other windows see it.
#[derive(Clone, PartialEq)]
pub(crate) struct OpenSession {
    pub handle: SessionHandle,
    pub session_id: acp_v2::SessionId,
    pub agent: AgentId,
    pub agent_name: SharedString,
    pub agent_icon: Option<SharedString>,
    pub title: SharedString,
    pub state: Option<SessionState>,
    /// Whether the agent's process has ended.
    pub is_stopped: bool,
    /// Whether nothing was said in it yet.
    pub is_unused: bool,
    /// Whether its panel shows it.
    pub is_shown: bool,
    pub changed_files: usize,
    pub active_at: DateTime<Utc>,
    /// The name of the folder that the window has open, and of the branch in a worktree.
    pub project: SharedString,
    pub folders: Vec<Arc<Path>>,
}

impl OpenSession {
    /// Whether the agent is in the middle of a turn, even if it waits for the user.
    pub(crate) fn is_working(&self) -> bool {
        self.state
            .is_some_and(|state| state == SessionState::Working || state.is_waiting())
    }

    /// Whether it can change the same files as a session in these folders.
    fn shares_files_with(&self, folders: &[Arc<Path>]) -> bool {
        self.folders.iter().any(|own| {
            folders
                .iter()
                .any(|other| own.starts_with(other) || other.starts_with(own))
        })
    }
}

/// The reports of all panels, in the order in which the panels were opened.
#[derive(Default)]
pub(crate) struct SessionRegistry {
    panels: Vec<(EntityId, Vec<OpenSession>)>,
}

struct GlobalRegistry(Entity<SessionRegistry>);

impl Global for GlobalRegistry {}

impl SessionRegistry {
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(registry) = cx.try_global::<GlobalRegistry>() {
            return registry.0.clone();
        }
        let registry = cx.new(|_| Self::default());
        cx.set_global(GlobalRegistry(registry.clone()));
        registry
    }

    /// The registry, unless no panel was opened yet.
    pub(crate) fn read_global(cx: &App) -> Option<&Self> {
        Some(cx.try_global::<GlobalRegistry>()?.0.read(cx))
    }

    /// Whether a session is still working.
    pub(crate) fn is_working(&self, session: EntityId) -> bool {
        self.panels
            .iter()
            .flat_map(|(_, sessions)| sessions)
            .any(|open| open.handle.id() == session && open.is_working())
    }

    /// The open sessions of one panel, oldest first.
    pub(crate) fn sessions_of(&self, panel: EntityId) -> &[OpenSession] {
        self.panels
            .iter()
            .find(|(id, _)| *id == panel)
            .map(|(_, sessions)| sessions.as_slice())
            .unwrap_or_default()
    }

    /// The sessions of all other panels in which something was said.
    pub(crate) fn sessions_elsewhere(&self, panel: EntityId) -> impl Iterator<Item = &OpenSession> {
        self.panels
            .iter()
            .filter(move |(id, _)| *id != panel)
            .flat_map(|(_, sessions)| sessions)
            .filter(|session| !session.is_unused)
    }

    /// The sessions of all windows in which something is going on. The most urgent come first,
    /// and those of the given panel before others that are as urgent.
    pub(crate) fn busy_sessions(&self, panel: EntityId) -> Vec<(SessionState, &OpenSession)> {
        let own = self.sessions_of(panel).iter().rev();
        let mut sessions = own
            .chain(self.sessions_elsewhere(panel))
            .filter_map(|session| Some((session.state?, session)))
            .collect::<Vec<_>>();
        sessions.sort_by_key(|(state, _)| *state);
        sessions
    }

    /// Another session that works in one of these folders, or around or inside of them.
    pub(crate) fn working_in(
        &self,
        folders: &[Arc<Path>],
        except: EntityId,
    ) -> Option<&OpenSession> {
        self.panels
            .iter()
            .flat_map(|(_, sessions)| sessions)
            .find(|session| {
                session.handle.id() != except
                    && session.is_working()
                    && session.shares_files_with(folders)
            })
    }

    fn report(&mut self, panel: EntityId, sessions: Vec<OpenSession>, cx: &mut Context<Self>) {
        match self.panels.iter_mut().find(|(id, _)| *id == panel) {
            Some((_, reported)) if *reported == sessions => return,
            Some((_, reported)) => *reported = sessions,
            None => self.panels.push((panel, sessions)),
        }
        cx.notify();
    }

    fn forget(&mut self, panel: EntityId, cx: &mut Context<Self>) {
        self.panels.retain(|(id, _)| *id != panel);
        cx.notify();
    }
}

impl AgentPanel {
    /// Reports the sessions of this panel whenever they change.
    pub(crate) fn join_registry(
        registry: &Entity<SessionRegistry>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let id = cx.entity_id();
        let released = registry.clone();
        vec![
            cx.observe_self(Self::report_soon),
            cx.observe(registry, |_, _, cx| cx.notify()),
            cx.on_release(move |_, cx| {
                released.update(cx, |registry, cx| registry.forget(id, cx));
            }),
        ]
    }

    fn report_soon(&mut self, cx: &mut Context<Self>) {
        if self.report_task.is_some() {
            return;
        }
        self.report_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REPORT_DELAY).await;
            this.update(cx, |this, cx| {
                this.report_task = None;
                let sessions = this.open_sessions(cx);
                let id = cx.entity_id();
                this.registry
                    .update(cx, |registry, cx| registry.report(id, sessions, cx));
            })
            .ok();
        }));
    }

    fn folders(&self, cx: &App) -> Vec<Arc<Path>> {
        self.project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).abs_path())
            .collect()
    }

    /// The name of the open folder, with the branch if it is a worktree of a repository.
    fn project_name(&self, cx: &App) -> SharedString {
        let project = self.project.read(cx);
        let folder = project
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).root_name_str().to_string())
            .unwrap_or_default();
        let branch = project.active_repository(cx).and_then(|repository| {
            let repository = repository.read(cx);
            let branch = repository.branch.as_ref()?;
            repository
                .is_linked_worktree()
                .then(|| branch.name().to_string())
        });
        match branch {
            Some(branch) => format!("{folder}, {branch}").into(),
            None => folder.into(),
        }
    }

    fn open_sessions(&self, cx: &Context<Self>) -> Vec<OpenSession> {
        let window = self.connections.read(cx).window;
        let folders = self.folders(cx);
        let project = self.project_name(cx);
        self.threads
            .iter()
            .map(|thread| {
                let view = thread.read(cx);
                OpenSession {
                    handle: SessionHandle {
                        window,
                        panel: cx.weak_entity(),
                        thread: thread.downgrade(),
                    },
                    session_id: view.session_id(cx),
                    agent: view.agent().clone(),
                    agent_name: view.agent_name.clone(),
                    agent_icon: self.connections.read(cx).agent_icon(view.agent(), cx),
                    title: view.title(cx),
                    state: self.session_state(thread, cx),
                    is_stopped: view.is_disconnected(),
                    is_unused: view.is_unused(cx),
                    is_shown: self.is_shown(thread),
                    changed_files: view.changed_files(cx).len(),
                    active_at: view.active_at,
                    project: project.clone(),
                    folders: folders.clone(),
                }
            })
            .collect()
    }
}
