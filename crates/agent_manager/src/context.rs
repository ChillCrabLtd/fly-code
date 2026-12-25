//! What the agents of a project have to work with, kept up to date in the background.

use crate::{
    instructions::{self, InstructionFile},
    servers,
    skills::{self, Roots, Skill},
};
use collections::{HashMap, HashSet};
use context_server::{
    ContextServerId,
    client::NotificationSubscription,
    protocol::ServerCapability,
    types::{Notification as _, notifications::ToolsListChanged, requests::ListTools},
};
use fs::Fs;
use futures::{StreamExt as _, stream};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, Global, SharedString, Subscription, Task,
    WeakEntity,
};
use project::{
    Project,
    context_server_store::{ContextServerStatus, ContextServerStore, ServerStatusChangedEvent},
};
use settings::SettingsStore;
use std::{path::PathBuf, sync::Arc, time::Duration};

const WATCH_LATENCY: Duration = Duration::from_millis(200);

#[derive(Default)]
struct AgentContexts(HashMap<EntityId, WeakEntity<AgentContext>>);

impl Global for AgentContexts {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: SharedString,
    pub description: Option<SharedString>,
}

/// The tools that a running server reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolList {
    pub tools: Vec<Tool>,
    /// The server has more tools than it returned at once.
    pub has_more: bool,
    pub error: Option<SharedString>,
}

impl ToolList {
    pub fn label(&self) -> SharedString {
        match (self.tools.len(), self.has_more) {
            (0, _) => "No tools".into(),
            (1, false) => "1 tool".into(),
            (count, false) => format!("{count} tools").into(),
            (count, true) => format!("{count}+ tools").into(),
        }
    }
}

/// Whether a change of this path in the project can add or remove a skill or instructions.
fn can_hold_context(path: &str) -> bool {
    let is_in_dot_directory = path.starts_with('.') && !path.starts_with(".git/");
    is_in_dot_directory || instructions::is_project_file(path)
}

/// The skills, the instruction files and the tools of the MCP servers of a project.
pub struct AgentContext {
    project: WeakEntity<Project>,
    fs: Arc<dyn Fs>,
    is_local: bool,
    skills: Vec<Skill>,
    instructions: Vec<InstructionFile>,
    has_scanned: bool,
    tools: HashMap<ContextServerId, ToolList>,
    tool_subscriptions: HashMap<ContextServerId, NotificationSubscription>,
    watched: HashSet<PathBuf>,
    scan: Option<Task<()>>,
    needs_scan: bool,
    _watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AgentContext {
    /// Returns the context that everything that shows this project shares.
    pub fn for_project(project: &Entity<Project>, cx: &mut App) -> Entity<Self> {
        let contexts = &mut cx.default_global::<AgentContexts>().0;
        contexts.retain(|_, context| context.upgrade().is_some());
        if let Some(context) = contexts
            .get(&project.entity_id())
            .and_then(WeakEntity::upgrade)
        {
            return context;
        }
        let context = cx.new(|cx| Self::new(project, cx));
        cx.default_global::<AgentContexts>()
            .0
            .insert(project.entity_id(), context.downgrade());
        context
    }

    fn new(project: &Entity<Project>, cx: &mut Context<Self>) -> Self {
        let server_store = project.read(cx).context_server_store();
        let subscriptions = vec![
            cx.subscribe(&server_store, |this, store, event, cx| {
                this.server_status_changed(&store, event, cx);
            }),
            cx.observe(&server_store, |_, _, cx| cx.notify()),
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
            cx.subscribe(project, |this, _, event, cx| {
                let is_relevant = match event {
                    project::Event::WorktreeAdded(_) | project::Event::WorktreeRemoved(_) => true,
                    project::Event::WorktreeUpdatedEntries(_, changes) => changes
                        .iter()
                        .any(|(path, _, _)| can_hold_context(path.as_unix_str())),
                    _ => false,
                };
                if is_relevant {
                    this.rescan(cx);
                }
            }),
        ];
        let mut this = Self {
            project: project.downgrade(),
            fs: project.read(cx).fs().clone(),
            is_local: project.read(cx).is_local(),
            skills: Vec::new(),
            instructions: Vec::new(),
            has_scanned: false,
            tools: HashMap::default(),
            tool_subscriptions: HashMap::default(),
            watched: HashSet::default(),
            scan: None,
            needs_scan: false,
            _watch: Task::ready(()),
            _subscriptions: subscriptions,
        };
        for id in server_store.read(cx).server_ids().to_vec() {
            this.load_tools(id, &server_store, cx);
        }
        this.rescan(cx);
        this
    }

    /// Whether the agents of the project run on this computer, so that its files are theirs.
    pub fn is_local(&self) -> bool {
        self.is_local
    }

    /// Whether the first search for skills and instructions has finished.
    pub fn has_scanned(&self) -> bool {
        self.has_scanned
    }

    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn instructions(&self) -> &[InstructionFile] {
        &self.instructions
    }

    pub fn tools(&self, id: &ContextServerId) -> Option<&ToolList> {
        self.tools.get(id)
    }

    /// The servers that Fly Code passes to an agent when a session starts.
    pub fn passed_servers(&self, cx: &App) -> Vec<servers::Server> {
        let Some(project) = self.project.upgrade() else {
            return Vec::new();
        };
        servers::configured(&project, cx)
            .into_iter()
            .filter(|server| {
                server.is_enabled()
                    && server.reaches_agents(project.read(cx))
                    && !matches!(
                        server.state(self, project.read(cx), cx),
                        servers::ServerState::Overridden | servers::ServerState::NotTrusted
                    )
            })
            .collect()
    }

    pub fn roots(&self, cx: &App) -> Roots {
        if !self.is_local {
            return Roots::default();
        }
        let project = self
            .project
            .read_with(cx, |project, cx| {
                project
                    .visible_worktrees(cx)
                    .filter_map(|worktree| worktree.read(cx).root_dir())
                    .map(|root| root.to_path_buf())
                    .collect()
            })
            .unwrap_or_default();
        Roots {
            project,
            home: Some(util::paths::home_dir().clone()),
        }
    }

    /// Searches again for skills and instructions.
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scan.is_some() {
            self.needs_scan = true;
            return;
        }
        self.needs_scan = false;
        let fs = self.fs.clone();
        let roots = self.roots(cx);
        let scan = cx.background_spawn(async move {
            let skills = skills::scan(fs.as_ref(), &roots).await;
            let instructions = instructions::scan(fs.as_ref(), &roots).await;
            (skills, instructions)
        });
        self.scan = Some(cx.spawn(async move |this, cx| {
            let (skills, instructions) = scan.await;
            this.update(cx, |this, cx| {
                this.scan = None;
                let watched = skills
                    .directories
                    .into_iter()
                    .chain(
                        instructions
                            .iter()
                            .filter(|file| file.contents.is_some())
                            .map(|file| file.path.clone()),
                    )
                    .collect();
                this.watch(watched, cx);
                if !this.has_scanned
                    || this.skills != skills.skills
                    || this.instructions != instructions
                {
                    this.has_scanned = true;
                    this.skills = skills.skills;
                    this.instructions = instructions;
                    cx.notify();
                }
                if this.needs_scan {
                    this.rescan(cx);
                }
            })
            .ok();
        }));
    }

    fn watch(&mut self, paths: HashSet<PathBuf>, cx: &mut Context<Self>) {
        if self.watched == paths {
            return;
        }
        self.watched = paths.clone();
        let fs = self.fs.clone();
        self._watch = cx.spawn(async move |this, cx| {
            let mut events = Vec::new();
            let mut watchers = Vec::new();
            for path in &paths {
                let (path_events, watcher) = fs.watch(path, WATCH_LATENCY).await;
                events.push(path_events);
                watchers.push(watcher);
            }
            let mut events = stream::select_all(events);
            while events.next().await.is_some() {
                if this.update(cx, |this, cx| this.rescan(cx)).is_err() {
                    break;
                }
            }
        });
    }

    fn server_status_changed(
        &mut self,
        store: &Entity<ContextServerStore>,
        event: &ServerStatusChangedEvent,
        cx: &mut Context<Self>,
    ) {
        if event.status == ContextServerStatus::Running {
            self.load_tools(event.server_id.clone(), store, cx);
        } else {
            self.tools.remove(&event.server_id);
            self.tool_subscriptions.remove(&event.server_id);
            cx.notify();
        }
    }

    fn load_tools(
        &mut self,
        id: ContextServerId,
        store: &Entity<ContextServerStore>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = store
            .read(cx)
            .get_running_server(&id)
            .and_then(|server| server.client())
        else {
            return;
        };
        if !client.capable(ServerCapability::Tools) {
            let tools = ToolList {
                tools: Vec::new(),
                has_more: false,
                error: None,
            };
            self.tools.insert(id, tools);
            cx.notify();
            return;
        }
        let this = cx.weak_entity();
        let store = store.downgrade();
        let subscription = client.on_notification(ToolsListChanged::METHOD, {
            let (id, store) = (id.clone(), store.clone());
            Box::new(move |_, mut cx| {
                let Some(store) = store.upgrade() else {
                    return;
                };
                this.update(&mut cx, |this, cx| this.load_tools(id.clone(), &store, cx))
                    .ok();
            })
        });
        self.tool_subscriptions.insert(id.clone(), subscription);
        let configuration = store
            .upgrade()
            .and_then(|store| store.read(cx).configuration_for_server(&id));
        cx.spawn(async move |this, cx| {
            let tools = match client.request::<ListTools>(()).await {
                Ok(response) => ToolList {
                    has_more: response.next_cursor.is_some(),
                    tools: response
                        .tools
                        .into_iter()
                        .map(|tool| Tool {
                            name: tool.name.into(),
                            description: tool
                                .description
                                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                                .filter(|text| !text.is_empty())
                                .map(Into::into),
                        })
                        .collect(),
                    error: None,
                },
                Err(error) => ToolList {
                    tools: Vec::new(),
                    has_more: false,
                    error: Some(match &configuration {
                        Some(configuration) => configuration.redact(&format!("{error:#}")).into(),
                        None => format!("{error:#}").into(),
                    }),
                },
            };
            this.update(cx, |this, cx| {
                this.tools.insert(id, tools);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
