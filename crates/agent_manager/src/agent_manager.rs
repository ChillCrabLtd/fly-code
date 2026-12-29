//! The place to manage agents and what they work with: MCP servers, skills and instructions.
//!
//! [`AgentContext`] holds what a project has, and [`AgentManager`] is the tab that shows it.

mod agent_form;
mod agents_section;
mod claude_plugins;
mod context;
mod form;
mod instructions;
mod instructions_section;
mod owners;
mod server_form;
mod servers;
mod servers_section;
mod skill_form;
mod skills;
mod skills_section;

pub use context::{AgentContext, Tool, ToolList};
pub use instructions::{Contents, InstructionFile};
pub use servers::{Server, ServerKey, ServerState, SettingsTarget};
pub use servers_section::{state_label, status_dot};
pub use skills::{Problem, Skill};

use agent_form::AgentForm;
use agents_section::Progress;
use collections::{HashMap, HashSet};
use editor::{Editor, EditorEvent};
use flycode_actions::agent_manager::{
    Add, Edit, FocusSearch, Open, Remove, Restart, Section, ToggleEnabled,
};
use form::{Form, FormEvent};
use gpui::{
    AnyView, App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    PromptLevel, ScrollHandle, Subscription, Task, WeakEntity, Window, canvas, point,
};
use notifications::status_toast::StatusToast;
use project::{AgentId, AgentRegistryStore, Project};
use server_form::ServerForm;
use settings::SettingsStore;
use skill_form::SkillForm;
use std::path::{Path, PathBuf};
use ui::{
    ContextMenu, ListItem, ListItemSpacing, PopoverMenu, Tooltip, WithScrollbar as _, prelude::*,
    right_click_menu,
};
use util::ResultExt as _;
use workspace::{
    OpenOptions, OpenVisible, Workspace,
    item::{Item, ItemEvent},
};

const SIDEBAR_WIDTH: Pixels = px(196.);
/// Below this width the list of pages becomes a row above the page.
const COMPACT_WIDTH: Pixels = px(620.);
const CONTENT_WIDTH: Pixels = px(800.);
const TITLE_HEIGHT: Rems = Rems(1.375);

/// Where something applies: in this project, or in every project of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    Project,
    Global,
}

impl Scope {
    pub const ALL: [Self; 2] = [Self::Project, Self::Global];

    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "This Project",
            Self::Global => "All Projects",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Project => Self::Global,
            Self::Global => Self::Project,
        }
    }
}

const SECTIONS: [Section; 4] = [
    Section::Agents,
    Section::McpServers,
    Section::Skills,
    Section::Instructions,
];

fn section_label(section: Section) -> &'static str {
    match section {
        Section::Agents => "Agents",
        Section::McpServers => "MCP Servers",
        Section::Skills => "Skills",
        Section::Instructions => "Instructions",
    }
}

fn section_icon(section: Section) -> IconName {
    match section {
        Section::Agents => IconName::Sparkle,
        Section::McpServers => IconName::Server,
        Section::Skills => IconName::Book,
        Section::Instructions => IconName::FileTextOutlined,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowId {
    Agent(AgentId),
    /// An agent of the registry that is not installed.
    Registry(AgentId),
    Server(ServerKey),
    /// The folder of a skill.
    Skill(PathBuf),
    Instruction(PathBuf),
}

impl RowId {
    fn element_id(&self, prefix: &str) -> ElementId {
        ElementId::Name(format!("{prefix}-{self:?}").into())
    }
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, window, _| {
        if window.is_none() {
            return;
        }
        workspace.register_action(|workspace, action: &Open, window, cx| {
            open(workspace, action.section, window, cx);
        });
    })
    .detach();
}

fn open(
    workspace: &mut Workspace,
    section: Option<Section>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = workspace.items_of_type::<AgentManager>(cx).next();
    if let Some(manager) = existing {
        manager.update(cx, |manager, cx| {
            if let Some(section) = section {
                manager.show_section(section, window, cx);
            }
            manager.refresh(cx);
        });
        workspace.activate_item(&manager, true, true, window, cx);
        return;
    }
    let project = workspace.project().clone();
    let handle = cx.weak_entity();
    let manager =
        cx.new(|cx| AgentManager::new(handle, project, section.unwrap_or_default(), window, cx));
    workspace.add_item_to_active_pane(Box::new(manager), None, true, window, cx);
}

struct OpenForm {
    view: AnyView,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

/// The tab that shows the pages.
pub struct AgentManager {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    context: Entity<AgentContext>,
    registry: Option<Entity<AgentRegistryStore>>,
    /// Has the focus while the user moves through the rows.
    list_focus: FocusHandle,
    section: Section,
    search: Entity<Editor>,
    selected: Option<RowId>,
    /// The servers whose details are shown.
    expanded: HashSet<ServerKey>,
    client_secrets: HashMap<ServerKey, Entity<Editor>>,
    /// Downloads of registry agents that are running or have failed.
    progress: HashMap<AgentId, Progress>,
    /// The version of each registry agent that is on the disk.
    installed_versions: HashMap<AgentId, SharedString>,
    form: Option<OpenForm>,
    /// The pages with changes that open sessions do not pick up.
    needs_new_session: HashSet<Section>,
    is_compact: bool,
    scroll_handle: ScrollHandle,
    /// The selection moved with the keyboard and may be out of view.
    reveals_selection: bool,
    _versions_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AgentManager {
    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let context = AgentContext::for_project(&project, cx);
        let registry = AgentRegistryStore::try_global(cx);
        let search = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search", window, cx);
            editor
        });
        let mut subscriptions = vec![
            cx.observe(&context, |_, _, cx| cx.notify()),
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
            cx.subscribe(&search, |this, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.selected = None;
                    this.scroll_handle.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.context.update(cx, |context, cx| context.rescan(cx));
                }
            }),
        ];
        if let Some(registry) = &registry {
            subscriptions.push(cx.observe(registry, |this, _, cx| {
                this.find_installed_versions(cx);
                cx.notify();
            }));
        }
        let mut this = Self {
            workspace,
            project,
            context,
            registry,
            list_focus: cx.focus_handle(),
            section,
            search,
            selected: None,
            expanded: HashSet::default(),
            client_secrets: HashMap::default(),
            progress: HashMap::default(),
            installed_versions: HashMap::default(),
            form: None,
            needs_new_session: HashSet::default(),
            is_compact: false,
            scroll_handle: ScrollHandle::new(),
            reveals_selection: false,
            _versions_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.update_search_placeholder(window, cx);
        this.find_installed_versions(cx);
        this.refresh(cx);
        this
    }

    /// Looks again at what can change without a notification.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.context.update(cx, |context, cx| context.rescan(cx));
        if let Some(registry) = &self.registry {
            registry.update(cx, |registry, cx| registry.refresh_if_stale(cx));
        }
    }

    fn show_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let had_form = self.form.take().is_some();
        if self.section == section && !had_form {
            return;
        }
        self.section = section;
        self.selected = None;
        self.search
            .update(cx, |search, cx| search.set_text("", window, cx));
        self.update_search_placeholder(window, cx);
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    fn update_search_placeholder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match self.section {
            Section::Agents => "Search agents…",
            Section::McpServers => "Search servers and tools…",
            Section::Skills => "Search skills…",
            Section::Instructions => "Search files…",
        };
        self.search.update(cx, |search, cx| {
            search.set_placeholder_text(placeholder, window, cx)
        });
    }

    fn matches(&self, texts: &[&str], cx: &App) -> bool {
        let query = self.search.read(cx).text(cx).to_lowercase();
        query
            .split_whitespace()
            .all(|word| texts.iter().any(|text| text.to_lowercase().contains(word)))
    }

    fn is_searching(&self, cx: &App) -> bool {
        !self.search.read(cx).text(cx).trim().is_empty()
    }

    fn row_ids(&self, cx: &App) -> Vec<RowId> {
        match self.section {
            Section::Agents => self.agent_row_ids(cx),
            Section::McpServers => self
                .visible_servers(cx)
                .into_iter()
                .map(|server| RowId::Server(server.key))
                .collect(),
            Section::Skills => self
                .visible_skills(cx)
                .map(|skill| RowId::Skill(skill.folder.clone()))
                .collect(),
            Section::Instructions => self
                .visible_instructions(cx)
                .map(|file| RowId::Instruction(file.path.clone()))
                .collect(),
        }
    }

    fn select(&mut self, row: RowId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(row);
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    /// Selects the row that is `find` steps away, or the nearest end of the list.
    fn move_selection(
        &mut self,
        find: impl FnOnce(Option<usize>, usize) -> usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.row_ids(cx);
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|selected| rows.iter().position(|row| row == selected));
        let index = find(current, rows.len()).min(rows.len() - 1);
        self.reveals_selection = true;
        self.select(rows[index].clone(), window, cx);
    }

    fn select_next(&mut self, _: &menu::SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(|index, _| index.map_or(0, |index| index + 1), window, cx);
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(
            |index, count| index.map_or(count, |index| index.saturating_sub(1)),
            window,
            cx,
        );
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(row) => self.activate(row, window, cx),
            None => self.move_selection(|_, _| 0, window, cx),
        }
    }

    /// Whether activating the row installs an agent or creates a file. That takes its button or
    /// the Enter key, so that a stray click changes nothing.
    fn creates_something(&self, row: &RowId, cx: &App) -> bool {
        match row {
            RowId::Registry(_) => true,
            RowId::Instruction(path) => self
                .context
                .read(cx)
                .instructions()
                .iter()
                .any(|file| file.path == *path && file.contents.is_none()),
            RowId::Agent(_) | RowId::Server(_) | RowId::Skill(_) => false,
        }
    }

    /// Does what the Enter key does for the row.
    fn activate(&mut self, row: RowId, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            RowId::Agent(_) => self.edit(&Edit, window, cx),
            RowId::Registry(id) => self.install_agent(id, cx),
            RowId::Server(key) => {
                if !self.expanded.remove(&key) {
                    self.expanded.insert(key);
                }
                cx.notify();
            }
            RowId::Skill(folder) => self.open_file(folder.join(skills::SKILL_FILE), window, cx),
            RowId::Instruction(path) => self.open_or_create_instructions(path, window, cx),
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_searching(cx) {
            self.search
                .update(cx, |search, cx| search.set_text("", window, cx));
        } else if self.selected.take().is_none() {
            cx.propagate();
        }
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    fn set_expanded(&mut self, is_expanded: bool, cx: &mut Context<Self>) {
        let Some(RowId::Server(key)) = self.selected.clone() else {
            return;
        };
        if is_expanded {
            self.expanded.insert(key);
        } else {
            self.expanded.remove(&key);
        }
        cx.notify();
    }

    fn add(&mut self, _: &Add, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.selected = None;
        match self.section {
            Section::Agents => {
                let form = cx.new(|cx| AgentForm::new(None, None, window, cx));
                self.show_form(form, window, cx);
            }
            Section::McpServers => {
                let project = self.project.clone();
                let form = cx.new(|cx| ServerForm::new(project, None, window, cx));
                self.show_form(form, window, cx);
            }
            Section::Skills => {
                if !self.context.read(cx).is_local() {
                    return;
                }
                let roots = self.context.read(cx).roots(cx);
                let fs = self.project.read(cx).fs().clone();
                let form = cx.new(|cx| SkillForm::new(fs, roots, window, cx));
                self.show_form(form, window, cx);
            }
            Section::Instructions => {}
        }
    }

    fn edit(&mut self, _: &Edit, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(RowId::Agent(id)) => self.edit_agent(id, window, cx),
            Some(RowId::Server(key)) => {
                let server = servers::configured(&self.project, cx)
                    .into_iter()
                    .find(|server| server.key == key);
                if let Some(server) = server {
                    let project = self.project.clone();
                    let form = cx.new(|cx| ServerForm::new(project, Some(server), window, cx));
                    self.show_form(form, window, cx);
                }
            }
            Some(row @ (RowId::Skill(_) | RowId::Instruction(_))) => self.activate(row, window, cx),
            Some(RowId::Registry(_)) | None => {}
        }
    }

    fn remove(&mut self, _: &Remove, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(RowId::Agent(id)) => self.remove_agent(id, window, cx),
            Some(RowId::Server(key)) => self.remove_server(key, window, cx),
            Some(RowId::Skill(folder)) => self.delete_skill(folder, window, cx),
            Some(RowId::Registry(_) | RowId::Instruction(_)) | None => {}
        }
    }

    fn show_form<F: Form>(&mut self, form: Entity<F>, window: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.subscribe_in(&form, window, |this, _, event, window, cx| {
            this.form = None;
            if let FormEvent::Saved(row) = event {
                this.form_saved(row.clone(), window, cx);
            }
            this.list_focus.focus(window, cx);
            cx.notify();
        });
        let focus_handle = form.focus_handle(cx);
        focus_handle.focus(window, cx);
        self.form = Some(OpenForm {
            view: form.into(),
            focus_handle,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn form_saved(&mut self, row: RowId, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_text("", window, cx));
        match &row {
            RowId::Server(key) => {
                self.expanded.insert(key.clone());
                self.needs_new_session.insert(Section::McpServers);
            }
            RowId::Agent(_) => {
                let has_edited_agent = self.selected.is_some();
                if has_edited_agent {
                    self.needs_new_session.insert(Section::Agents);
                }
            }
            RowId::Skill(folder) => {
                self.context.update(cx, |context, cx| context.rescan(cx));
                self.open_file(folder.join(skills::SKILL_FILE), window, cx);
            }
            RowId::Registry(_) | RowId::Instruction(_) => {}
        }
        self.selected = Some(row);
        self.reveals_selection = true;
    }

    fn open_file(&self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    let options = OpenOptions {
                        visible: Some(OpenVisible::None),
                        focus: Some(true),
                        ..Default::default()
                    };
                    let opened = workspace.open_abs_path(path, options, window, cx);
                    cx.spawn(async move |workspace, cx| {
                        if let Err(error) = opened.await {
                            workspace
                                .update(cx, |workspace, cx| workspace.show_error(error, cx))
                                .log_err();
                        }
                    })
                    .detach();
                })
                .log_err();
        });
    }

    /// Opens the settings file that a server is defined in. It is created if it is missing.
    fn open_settings(&self, target: SettingsTarget, window: &mut Window, cx: &mut Context<Self>) {
        let action = match target {
            SettingsTarget::User => "flycode::OpenSettingsFile",
            SettingsTarget::Project(_) => "flycode::OpenProjectSettingsFile",
        };
        if let Some(action) = cx.build_action(action, None).log_err() {
            window.dispatch_action(action, cx);
        }
    }

    fn show_error(&self, error: anyhow::Error, cx: &mut App) {
        self.workspace
            .update(cx, |workspace, cx| workspace.show_error(error, cx))
            .log_err();
    }

    fn show_message(&self, message: impl Into<SharedString>, cx: &mut App) {
        self.workspace
            .update(cx, |workspace, cx| {
                let toast = StatusToast::new(message, cx, |toast, _| {
                    toast.icon(
                        Icon::new(IconName::Check)
                            .size(IconSize::Small)
                            .color(Color::Success),
                    )
                });
                workspace.toggle_status_toast(toast, cx);
            })
            .log_err();
    }

    /// Runs a change and shows an error if it fails.
    fn run(
        &self,
        task: Task<anyhow::Result<()>>,
        cx: &mut Context<Self>,
        on_success: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => on_success(this, cx),
                Err(error) => this.show_error(error, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Asks before something is removed.
    fn confirm_removal(
        &self,
        message: String,
        detail: String,
        button: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_confirm: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &[button, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |this, window, cx| on_confirm(this, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn row_menu(
        &self,
        row: &RowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        match row {
            RowId::Agent(id) => self.agent_menu(id, window, cx),
            RowId::Registry(id) => self.registry_menu(id, window, cx),
            RowId::Server(key) => self.server_menu(key, window, cx),
            RowId::Skill(folder) => self.skill_menu(folder, window, cx),
            RowId::Instruction(path) => self.instruction_menu(path, window, cx),
        }
    }

    /// Wraps a method so that a menu entry can call it for the row of the menu.
    fn menu_handler(
        &self,
        row: &RowId,
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        let row = row.clone();
        move |window, cx| {
            this.update(cx, |this, cx| {
                this.select(row.clone(), window, cx);
                handler(this, window, cx);
            })
            .ok();
        }
    }

    fn render_menu_button(&self, row: &RowId, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let id = row.clone();
        PopoverMenu::new(row.element_id("more"))
            .anchor(gpui::Anchor::TopRight)
            .trigger_with_tooltip(
                IconButton::new(row.element_id("more-trigger"), IconName::Ellipsis)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .aria_label("More Actions"),
                Tooltip::text("More Actions"),
            )
            .menu(move |window, cx| {
                this.update(cx, |this, cx| {
                    this.selected = Some(id.clone());
                    cx.notify();
                    this.row_menu(&id, window, cx)
                })
                .ok()
                .flatten()
            })
    }

    /// A row of a group. `controls` are buttons that keep their own clicks.
    fn render_row(
        &self,
        row: RowId,
        content: impl IntoElement,
        controls: impl IntoElement,
        details: Option<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let is_selected = self.selected.as_ref() == Some(&row);
        let is_focused = is_selected && self.list_focus.is_focused(window);
        let (selected_background, hover_background) =
            (colors.ghost_element_selected, colors.ghost_element_hover);
        let this = cx.weak_entity();
        let reveal = (is_selected && self.reveals_selection).then(|| {
            let this = this.clone();
            let scroll_handle = self.scroll_handle.clone();
            canvas(
                move |bounds, window, cx| {
                    reveal(&scroll_handle, bounds);
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.reveals_selection = false;
                            cx.notify();
                        })
                        .ok();
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        });
        let header = h_flex()
            .id(row.element_id("row"))
            .w_full()
            .min_w_0()
            .relative()
            .px(px(7.))
            .py(px(3.))
            .gap_3()
            .rounded_md()
            .border_1()
            .border_color(if is_focused {
                colors.border_focused
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .when(is_selected, |this| this.bg(selected_background))
            .when(!is_selected, |this| {
                this.hover(|style| style.bg(hover_background))
            })
            .on_click(cx.listener({
                let row = row.clone();
                move |this, _, window, cx| {
                    this.select(row.clone(), window, cx);
                    if !this.creates_something(&row, cx) {
                        this.activate(row.clone(), window, cx);
                    }
                }
            }))
            .child(content)
            .child(
                h_flex()
                    .id(row.element_id("controls"))
                    .flex_none()
                    .gap_1p5()
                    .cursor_default()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(controls),
            )
            .children(reveal);
        v_flex()
            .w_full()
            .min_w_0()
            .p_1()
            .child(
                right_click_menu(row.element_id("context-menu"))
                    .trigger(move |_, _, _| header)
                    .maybe_menu({
                        move |window, cx| {
                            this.update(cx, |this, cx| {
                                this.selected = Some(row.clone());
                                cx.notify();
                                this.row_menu(&row, window, cx)
                            })
                            .ok()
                            .flatten()
                        }
                    }),
            )
            .children(details)
            .into_any_element()
    }

    /// The icon, the name and the line below it, as most rows start.
    fn render_title(
        &self,
        icon: impl IntoElement,
        title: impl IntoElement,
        subtitle: Option<AnyElement>,
    ) -> Div {
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .items_start()
            .child(
                h_flex()
                    .flex_none()
                    .h(TITLE_HEIGHT)
                    .w_4()
                    .justify_center()
                    .child(icon),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .h(TITLE_HEIGHT)
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(title),
                    )
                    .children(subtitle),
            )
    }

    /// The name of a row, with a tooltip where there may be no room for all of it.
    fn render_name(
        &self,
        row: &RowId,
        name: SharedString,
        color: Color,
    ) -> impl IntoElement + use<> {
        const MAX_VISIBLE_LENGTH: usize = 48;
        let may_be_cut = name.len()
            > if self.is_compact {
                14
            } else {
                MAX_VISIBLE_LENGTH
            };
        div()
            .id(row.element_id("name"))
            .min_w_0()
            .child(Label::new(name.clone()).color(color).truncate())
            .when(may_be_cut, |this| this.tooltip(Tooltip::text(name)))
    }

    fn render_group(
        &self,
        title: impl Into<SharedString>,
        end: Option<AnyElement>,
        rows: Vec<AnyElement>,
        cx: &App,
    ) -> Div {
        let colors = cx.theme().colors();
        let border = colors.border_variant;
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h_5()
                    .gap_2()
                    .justify_between()
                    .child(
                        Label::new(title)
                            .size(LabelSize::Small)
                            .weight(gpui::FontWeight::SEMIBOLD)
                            .flex_none(),
                    )
                    .children(end),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(colors.surface_background)
                    .overflow_hidden()
                    .children(rows.into_iter().enumerate().map(|(index, row)| {
                        div()
                            .w_full()
                            .min_w_0()
                            .when(index > 0, |this| this.border_t_1().border_color(border))
                            .child(row)
                    })),
            )
    }

    /// What a group shows when it has no rows.
    fn render_empty_row(
        &self,
        text: impl Into<SharedString>,
        action: Option<Button>,
    ) -> AnyElement {
        h_flex()
            .w_full()
            .min_w_0()
            .px_3()
            .py_2p5()
            .gap_3()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(text).size(LabelSize::Small).color(Color::Muted)),
            )
            .children(action)
            .into_any_element()
    }

    /// Something that went wrong with the whole group.
    fn render_warning_row(&self, text: impl Into<SharedString>) -> AnyElement {
        h_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .px_3()
            .py_2p5()
            .gap_3()
            .child(
                h_flex().flex_none().h_5().w_4().justify_center().child(
                    Icon::new(IconName::Warning)
                        .size(IconSize::Small)
                        .color(Color::Warning),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(text).size(LabelSize::Small)),
            )
            .into_any_element()
    }

    /// A message about the whole page, with what can be done about it.
    fn render_notice(
        &self,
        icon: Icon,
        text: impl Into<SharedString>,
        actions: impl IntoIterator<Item = AnyElement>,
        cx: &App,
    ) -> Div {
        let colors = cx.theme().colors();
        h_flex()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .px_3()
            .py_1p5()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.element_background)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(rems_from_px(180_f32))
                    .gap_2()
                    .child(h_flex().flex_none().child(icon.size(IconSize::Small)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(text).size(LabelSize::Small)),
                    ),
            )
            .child(h_flex().flex_none().gap_1().children(actions))
    }

    fn render_session_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let section = self.section;
        if !self.needs_new_session.contains(&section) {
            return None;
        }
        let new_session = cx.build_action("agent_panel::NewSession", None).ok()?;
        let actions = [
            Button::new("new-session", "New Session")
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Outlined)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.needs_new_session.clear();
                    window.dispatch_action(new_session.boxed_clone(), cx);
                    cx.notify();
                }))
                .into_any_element(),
            IconButton::new("dismiss-notice", IconName::Close)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .aria_label("Dismiss")
                .tooltip(Tooltip::text("Dismiss"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.needs_new_session.remove(&section);
                    cx.notify();
                }))
                .into_any_element(),
        ];
        Some(self.render_notice(
            Icon::new(IconName::Info).color(Color::Info),
            "Open sessions keep what they started with. The change applies to new ones.",
            actions,
            cx,
        ))
    }

    /// Says that files of this computer are not what the agents of a remote project read.
    fn render_remote_message(&self, what: &str) -> Div {
        self.render_page_message(
            IconName::Server,
            "This project is on another computer",
            format!(
                "Its agents run there and read {what} from that computer. Connect with the \
                 terminal, or open the files in the project panel, to change them."
            ),
        )
    }

    fn render_page_message(
        &self,
        icon: IconName,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Div {
        v_flex()
            .w_full()
            .py_12()
            .gap_2()
            .items_center()
            .child(Icon::new(icon).size(IconSize::XLarge).color(Color::Muted))
            .child(Label::new(title))
            .child(
                div().max_w(rems_from_px(420_f32)).text_center().child(
                    Label::new(description)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            )
    }

    fn render_no_matches(&self, cx: &mut Context<Self>) -> Div {
        let query = self.search.read(cx).text(cx);
        self.render_page_message(
            IconName::MagnifyingGlass,
            format!("Nothing matches “{}”", query.trim()),
            "",
        )
        .child(
            Button::new("clear-search", "Clear Search")
                .style(ButtonStyle::Outlined)
                .label_size(LabelSize::Small)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cancel(&menu::Cancel, window, cx);
                })),
        )
    }

    fn section_count(&self, section: Section, cx: &App) -> usize {
        let context = self.context.read(cx);
        match section {
            Section::Agents => self.installed_agents(cx).len(),
            Section::McpServers => servers::configured(&self.project, cx).len(),
            Section::Skills => context.skills().len(),
            Section::Instructions => context
                .instructions()
                .iter()
                .filter(|file| file.contents.is_some())
                .count(),
        }
    }

    /// Whether something on the page needs the attention of the user.
    fn section_needs_attention(&self, section: Section, cx: &App) -> bool {
        let context = self.context.read(cx);
        match section {
            Section::Agents => self
                .progress
                .values()
                .any(|progress| matches!(progress, Progress::Failed(_))),
            Section::McpServers => servers::configured(&self.project, cx).iter().any(|server| {
                server
                    .state(context, self.project.read(cx), cx)
                    .needs_attention()
            }),
            Section::Skills => context.skills().iter().any(|skill| !skill.is_usable()),
            Section::Instructions => false,
        }
    }

    fn render_section_end(&self, section: Section, cx: &App) -> Div {
        let count = self.section_count(section, cx);
        h_flex()
            .flex_none()
            .gap_1p5()
            .when(self.section_needs_attention(section, cx), |this| {
                this.child(
                    div()
                        .size_1p5()
                        .rounded_full()
                        .bg(cx.theme().status().warning),
                )
            })
            .when(count > 0, |this| {
                this.child(
                    Label::new(count.to_string())
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
    }

    fn section_tooltip(section: Section) -> impl Fn(&mut Window, &mut App) -> AnyView {
        Tooltip::for_action_title(
            section_label(section),
            &Open {
                section: Some(section),
            },
        )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_none()
            .w(SIDEBAR_WIDTH)
            .h_full()
            .p_1p5()
            .gap_px()
            .bg(cx.theme().colors().panel_background)
            .border_r_1()
            .border_color(cx.theme().colors().border_variant)
            .children(SECTIONS.map(|section| {
                let is_selected = self.section == section;
                ListItem::new(section_label(section))
                    .rounded()
                    .spacing(ListItemSpacing::Sparse)
                    .toggle_state(is_selected)
                    .aria_role(gpui::Role::Tab)
                    .aria_label(section_label(section))
                    .start_slot(
                        Icon::new(section_icon(section))
                            .size(IconSize::Small)
                            .color(if is_selected {
                                Color::Default
                            } else {
                                Color::Muted
                            }),
                    )
                    .child(Label::new(section_label(section)).size(LabelSize::Small))
                    .end_slot(self.render_section_end(section, cx))
                    .tooltip(Self::section_tooltip(section))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_section(section, window, cx);
                    }))
            }))
    }

    /// The pages in a row, for a narrow tab.
    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (selected, hover) = (colors.ghost_element_selected, colors.ghost_element_hover);
        h_flex()
            .id("agent-manager-tabs")
            .flex_none()
            .w_full()
            .p_1p5()
            .gap_0p5()
            .overflow_x_scroll()
            .bg(colors.panel_background)
            .border_b_1()
            .border_color(colors.border_variant)
            .children(SECTIONS.map(|section| {
                let is_selected = self.section == section;
                h_flex()
                    .id(section_label(section))
                    .role(gpui::Role::Tab)
                    .aria_label(section_label(section))
                    .aria_selected(is_selected)
                    .flex_none()
                    .h_6()
                    .px_2()
                    .gap_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(is_selected, |this| this.bg(selected))
                    .when(!is_selected, |this| this.hover(|style| style.bg(hover)))
                    .child(
                        Label::new(section_label(section))
                            .size(LabelSize::Small)
                            .color(if is_selected {
                                Color::Default
                            } else {
                                Color::Muted
                            })
                            .single_line(),
                    )
                    .when(self.section_needs_attention(section, cx), |this| {
                        this.child(
                            div()
                                .size_1p5()
                                .rounded_full()
                                .bg(cx.theme().status().warning),
                        )
                    })
                    .tooltip(Self::section_tooltip(section))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_section(section, window, cx);
                    }))
            }))
    }

    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let focus_handle = self.search.focus_handle(cx);
        let border = if focus_handle.contains_focused(window, cx) {
            colors.border_focused
        } else {
            colors.border
        };
        h_flex()
            .w_full()
            .h_8()
            .pl_2()
            .pr_1()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(colors.editor_background)
            .track_focus(&focus_handle)
            .child(
                Icon::new(IconName::MagnifyingGlass)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .when(self.is_searching(cx), |this| {
                this.child(
                    IconButton::new("clear-search-field", IconName::Close)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .aria_label("Clear Search")
                        .tooltip(Tooltip::for_action_title_in(
                            "Clear Search",
                            &menu::Cancel,
                            &focus_handle,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel(&menu::Cancel, window, cx);
                        })),
                )
            })
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (description, add_label) = match self.section {
            Section::Agents => (
                "Agents work in the agent panel over the Agent Client Protocol.",
                Some("Add Custom Agent"),
            ),
            Section::McpServers => (
                "Tools for your agents. Fly Code passes the servers that are on to an agent when \
                 a session starts.",
                Some("Add Server"),
            ),
            Section::Skills => (
                "Instructions for a task that agents load when they need them. Agents read these \
                 folders themselves, and each agent decides which ones.",
                self.context.read(cx).is_local().then_some("New Skill"),
            ),
            Section::Instructions => (
                "Files that agents read by themselves at the start of a session. Which ones \
                 depends on the agent, and most read AGENTS.md.",
                None,
            ),
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .w_full()
                            .h_7()
                            .justify_between()
                            .gap_4()
                            .child(
                                Headline::new(section_label(self.section))
                                    .size(HeadlineSize::Small),
                            )
                            .children(add_label.map(|label| {
                                Button::new("add", label)
                                    .style(ButtonStyle::Outlined)
                                    .size(ButtonSize::Medium)
                                    .label_size(LabelSize::Small)
                                    .start_icon(
                                        Icon::new(IconName::Plus)
                                            .size(IconSize::Small)
                                            .color(Color::Muted),
                                    )
                                    .tooltip(Tooltip::for_action_title_in(
                                        label,
                                        &Add,
                                        &self.list_focus,
                                    ))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add(&Add, window, cx);
                                    }))
                            })),
                    )
                    .child(
                        Label::new(description)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .child(self.render_search(window, cx))
            .children(self.render_session_notice(cx))
    }

    fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(form) = &self.form {
            return form.view.clone().into_any_element();
        }
        let groups = match self.section {
            Section::Agents => self.render_agents(window, cx),
            Section::McpServers => self.render_servers(window, cx),
            Section::Skills => self.render_skills(window, cx),
            Section::Instructions => self.render_instructions(window, cx),
        };
        let has_matches = !self.is_searching(cx) || !self.row_ids(cx).is_empty();
        div()
            .size_full()
            .child(
                div()
                    .id("agent-manager-page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(CONTENT_WIDTH)
                            .mx_auto()
                            .px_4()
                            .pt_4()
                            .pb_8()
                            .gap_5()
                            .child(self.render_header(window, cx))
                            .map(|this| {
                                if has_matches {
                                    this.children(groups)
                                } else {
                                    this.child(self.render_no_matches(cx))
                                }
                            }),
                    ),
            )
            .vertical_scrollbar_for(&self.scroll_handle, window, cx)
            .into_any_element()
    }
}

/// Scrolls as little as needed to show all of `bounds`.
fn reveal(scroll_handle: &ScrollHandle, bounds: Bounds<Pixels>) {
    let margin = px(12.);
    let viewport = scroll_handle.bounds();
    let mut offset = scroll_handle.offset();
    if bounds.top() < viewport.top() + margin {
        offset.y += viewport.top() + margin - bounds.top();
    } else if bounds.bottom() > viewport.bottom() - margin {
        offset.y -= bounds.bottom() - viewport.bottom() + margin;
    } else {
        return;
    }
    offset.y = offset.y.min(px(0.));
    scroll_handle.set_offset(offset);
}

impl Render for AgentManager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let is_compact = self.is_compact;
        let page = self.render_page(window, cx);
        let is_typing = self.search.focus_handle(cx).is_focused(window);
        div()
            .size_full()
            .key_context("AgentManager")
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(Self::add))
            .when(self.form.is_none(), |this| {
                this.on_action(cx.listener(Self::select_next))
                    .on_action(cx.listener(Self::select_previous))
                    .on_action(cx.listener(|this, _: &menu::SelectFirst, window, cx| {
                        this.move_selection(|_, _| 0, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &menu::SelectLast, window, cx| {
                        this.move_selection(|_, count| count, window, cx);
                    }))
                    .on_action(cx.listener(Self::confirm))
                    .on_action(cx.listener(Self::cancel))
                    .on_action(cx.listener(|this, _: &menu::SelectChild, _, cx| {
                        this.set_expanded(true, cx);
                    }))
                    .on_action(cx.listener(|this, _: &menu::SelectParent, _, cx| {
                        this.set_expanded(false, cx);
                    }))
                    .on_action(cx.listener(Self::edit))
                    .on_action(cx.listener(Self::remove))
                    .on_action(cx.listener(|this, _: &Restart, _, cx| {
                        if let Some(RowId::Server(key)) = this.selected.clone() {
                            this.restart_server(&key, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ToggleEnabled, _, cx| {
                        if let Some(RowId::Server(key)) = this.selected.clone() {
                            this.toggle_server(&key, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                        this.search.focus_handle(cx).focus(window, cx);
                        this.search.update(cx, |search, cx| {
                            search.select_all(&editor::actions::SelectAll, window, cx);
                        });
                    }))
            })
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let should_be_compact = bounds.size.width < COMPACT_WIDTH;
                        if should_be_compact != is_compact {
                            window.defer(cx, move |_, cx| {
                                this.update(cx, |this, cx| {
                                    this.is_compact = should_be_compact;
                                    cx.notify();
                                })
                                .ok();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .size_full()
                    .flex()
                    .map(|this| {
                        if is_compact {
                            this.flex_col().child(self.render_tabs(cx))
                        } else {
                            this.flex_row().child(self.render_sidebar(cx))
                        }
                    })
                    .child(
                        div()
                            .id("agent-manager-list")
                            .when(self.form.is_none(), |this| {
                                this.track_focus(&self.list_focus)
                                    .when(!is_typing, |this| this.key_context("AgentManagerList"))
                            })
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(page),
                    ),
            )
    }
}

impl EventEmitter<ItemEvent> for AgentManager {}

impl Focusable for AgentManager {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        match &self.form {
            Some(form) => form.focus_handle.clone(),
            None => self.list_focus.clone(),
        }
    }
}

impl Item for AgentManager {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "Agents".into()
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Sparkle))
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event)
    }
}

/// The path as the user knows it: below the project, or below the home directory.
fn display_path(path: &Path, roots: &skills::Roots) -> SharedString {
    use util::paths::PathExt as _;
    let shown = roots
        .project
        .iter()
        .find_map(|root| path.strip_prefix(root).ok())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.compact());
    shown.to_string_lossy().into_owned().into()
}
