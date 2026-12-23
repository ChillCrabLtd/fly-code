//! Lists the pages, branches, tags, stashes, worktrees and submodules of a repository.

use crate::git_operations::{AddRemoteModal, GitContext, GitRef, add_stash_entries};
use collections::{BTreeMap, HashMap, HashSet};
use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use git::{
    GitHostingProviderRegistry,
    operation::{GitOperation, Submodule, SubmoduleStatus, Tag},
    parse_git_remote_url,
    repository::{Branch, UpstreamTracking, Worktree},
    stash::StashEntry,
};
use gpui::{
    Action, Anchor, App, ClickEvent, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    Focusable as _, FontWeight, MouseButton, MouseDownEvent, Pixels, Point, PromptLevel,
    SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, anchored,
    deferred, uniform_list,
};
use project::git_store::{Repository, RepositoryEvent};
use std::{ops::Range, path::Path};
use ui::{ContextMenu, ListItem, Tooltip, WithScrollbar as _, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Section {
    Branches,
    Remotes,
    Tags,
    Stashes,
    Worktrees,
    Submodules,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Branches => "Branches",
            Self::Remotes => "Remotes",
            Self::Tags => "Tags",
            Self::Stashes => "Stashes",
            Self::Worktrees => "Worktrees",
            Self::Submodules => "Submodules",
        }
    }

    /// What the button in the header of the section does.
    fn add_label(self) -> Option<&'static str> {
        match self {
            Self::Branches => Some("Create Branch…"),
            Self::Remotes => Some("Add Remote…"),
            Self::Tags => Some("Create Tag…"),
            Self::Stashes => Some("Stash All Changes"),
            Self::Worktrees => Some("Create Worktree…"),
            Self::Submodules => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Remote {
        name: SharedString,
        url: Option<SharedString>,
    },
    Ref {
        git_ref: GitRef,
        commit: Option<SharedString>,
    },
    Stash(StashEntry),
    Worktree(Worktree),
    Submodule(Submodule),
}

impl Item {
    fn label(&self) -> SharedString {
        match self {
            Self::Remote { name, .. } => name.clone(),
            Self::Ref { git_ref, .. } => git_ref.name(),
            Self::Stash(stash) => stash.message.clone().into(),
            Self::Worktree(worktree) => file_name(&worktree.path),
            Self::Submodule(submodule) => submodule.path.clone(),
        }
    }

    /// The remote that a remote branch belongs to.
    fn remote_name(&self) -> Option<SharedString> {
        match self {
            Self::Ref {
                git_ref: GitRef::RemoteBranch(branch),
                ..
            } => Some(branch.remote_name()?.to_string().into()),
            _ => None,
        }
    }

    /// The commit to show in the graph.
    fn commit(&self) -> Option<SharedString> {
        match self {
            Self::Ref { commit, .. } => commit.clone(),
            Self::Worktree(worktree) => Some(worktree.sha.clone()),
            Self::Stash(stash) => Some(stash.oid.to_string().into()),
            Self::Remote { .. } | Self::Submodule(_) => None,
        }
    }
}

fn file_name(path: &Path) -> SharedString {
    match path.file_name() {
        Some(name) => name.to_string_lossy().to_string().into(),
        None => path.to_string_lossy().to_string().into(),
    }
}

/// What the tab of the repository shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Page {
    LocalChanges,
    #[default]
    AllCommits,
}

/// Something that contains rows and can be collapsed: a remote, or the part of branch and tag names
/// before a slash.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FolderKey {
    section: Section,
    path: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Section(Section, usize),
    Folder {
        key: FolderKey,
        name: SharedString,
        depth: usize,
    },
    Item {
        item: Item,
        /// The part of the label that the folders above do not show.
        name: SharedString,
        depth: usize,
    },
}

pub(crate) enum RefsSidebarEvent {
    SelectCommit(SharedString),
    ShowPage(Page),
}

pub(crate) struct RefsSidebar {
    git: GitContext,
    rows: Vec<Row>,
    /// The page that the user is looking at.
    page: Option<Page>,
    collapsed: HashSet<Section>,
    collapsed_folders: HashSet<FolderKey>,
    remote_urls: HashMap<String, String>,
    remote_icons: HashMap<String, IconName>,
    tags: Vec<Tag>,
    submodules: Vec<Submodule>,
    filter: Entity<Editor>,
    scroll_handle: UniformListScrollHandle,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    remotes_task: Task<()>,
    tags_task: Task<()>,
    submodules_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RefsSidebarEvent> for RefsSidebar {}

impl RefsSidebar {
    pub(crate) fn new(
        repository: &Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Filter", window, cx);
            editor
        });
        let subscriptions = vec![
            cx.subscribe(&filter, |this, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.update_rows(cx);
                }
            }),
            cx.subscribe(repository, |this, _, event, cx| match event {
                RepositoryEvent::HeadChanged => {
                    this.load_remotes(cx);
                    this.load_tags(cx);
                    this.load_submodules(cx);
                    this.update_rows(cx);
                }
                RepositoryEvent::BranchListChanged => {
                    this.load_remotes(cx);
                    this.load_tags(cx);
                    this.update_rows(cx);
                }
                RepositoryEvent::TagsChanged => this.load_tags(cx),
                RepositoryEvent::StashEntriesChanged | RepositoryEvent::GitWorktreeListChanged => {
                    this.update_rows(cx)
                }
                RepositoryEvent::StatusesChanged => cx.notify(),
                RepositoryEvent::PendingOpsChanged { .. } | RepositoryEvent::GraphEvent(..) => {}
            }),
        ];
        let mut this = Self {
            git: GitContext {
                repository: repository.downgrade(),
                workspace,
            },
            rows: Vec::new(),
            page: None,
            collapsed: HashSet::default(),
            collapsed_folders: HashSet::default(),
            remote_urls: HashMap::default(),
            remote_icons: HashMap::default(),
            tags: Vec::new(),
            submodules: Vec::new(),
            filter,
            scroll_handle: UniformListScrollHandle::new(),
            context_menu: None,
            remotes_task: Task::ready(()),
            tags_task: Task::ready(()),
            submodules_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.update_rows(cx);
        this.load_remotes(cx);
        this.load_tags(cx);
        this.load_submodules(cx);
        this
    }

    fn load_remotes(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let remote_urls = repository.update(cx, |repository, _| repository.remote_urls());
        self.remotes_task = cx.spawn(async move |this, cx| {
            let Ok(Ok(remote_urls)) = remote_urls.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.remote_icons = remote_icons(&remote_urls, cx);
                this.remote_urls = remote_urls;
                this.update_rows(cx);
            })
            .log_err();
        });
    }

    fn load_tags(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let tags = repository.update(cx, |repository, _| repository.tags());
        self.tags_task = cx.spawn(async move |this, cx| {
            let Ok(Ok(tags)) = tags.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.tags = tags;
                this.update_rows(cx);
            })
            .log_err();
        });
    }

    fn load_submodules(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let submodules = repository.update(cx, |repository, _| repository.submodules());
        self.submodules_task = cx.spawn(async move |this, cx| {
            let Ok(Ok(submodules)) = submodules.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.submodules = submodules;
                this.update_rows(cx);
            })
            .log_err();
        });
    }

    fn sections(&self, repository: &Repository) -> [(Section, Vec<Item>); 6] {
        let mut branches = repository.branch_list.iter().collect::<Vec<_>>();
        branches.sort_by(|a, b| a.name().cmp(b.name()));
        let mut local_branches = Vec::new();
        let mut remotes = self
            .remote_urls
            .keys()
            .map(|name| (name.as_str(), Vec::new()))
            .collect::<BTreeMap<_, _>>();
        for branch in branches {
            match branch.remote_name() {
                Some(remote) if branch.name().split_once('/') == Some((remote, "HEAD")) => {}
                Some(remote) => remotes.entry(remote).or_default().push(branch_item(branch)),
                None => local_branches.push(branch_item(branch)),
            }
        }
        let remotes = remotes
            .into_iter()
            .flat_map(|(name, branches)| {
                let remote = Item::Remote {
                    name: name.to_string().into(),
                    url: self.remote_urls.get(name).map(|url| url.clone().into()),
                };
                std::iter::once(remote).chain(branches)
            })
            .collect();
        let tags = self
            .tags
            .iter()
            .map(|tag| Item::Ref {
                git_ref: GitRef::Tag(tag.name.clone()),
                commit: Some(tag.commit.clone()),
            })
            .collect();
        let stashes = repository
            .stash_entries
            .entries
            .iter()
            .cloned()
            .map(Item::Stash)
            .collect();
        let worktrees = repository
            .linked_worktrees()
            .iter()
            .cloned()
            .map(Item::Worktree)
            .collect();
        let submodules = self.submodules.iter().cloned().map(Item::Submodule);
        [
            (Section::Branches, local_branches),
            (Section::Remotes, remotes),
            (Section::Tags, tags),
            (Section::Stashes, stashes),
            (Section::Worktrees, worktrees),
            (Section::Submodules, submodules.collect()),
        ]
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let filter = self.filter.read(cx).text(cx).trim().to_lowercase();
        let mut rows = Vec::new();
        for (section, mut items) in self.sections(repository.read(cx)) {
            if !filter.is_empty() {
                let matches = |item: &Item| item.label().to_lowercase().contains(&filter);
                let remotes = items
                    .iter()
                    .filter(|item| matches(item))
                    .filter_map(Item::remote_name)
                    .collect::<HashSet<_>>();
                items.retain(|item| match item {
                    Item::Remote { name, .. } => matches(item) || remotes.contains(name),
                    _ => matches(item),
                });
            }
            if items.is_empty() && (!filter.is_empty() || section.add_label().is_none()) {
                continue;
            }
            let count = items
                .iter()
                .filter(|item| section != Section::Remotes || matches!(item, Item::Remote { .. }))
                .count();
            rows.push(Row::Section(section, count));
            if !self.collapsed.contains(&section) || !filter.is_empty() {
                let no_folders = HashSet::default();
                let collapsed = if filter.is_empty() {
                    &self.collapsed_folders
                } else {
                    &no_folders
                };
                add_items(section, items, collapsed, &mut rows);
            }
        }
        if rows != self.rows {
            self.rows = rows;
            cx.notify();
        }
    }

    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
        self.update_rows(cx);
    }

    fn toggle_folder(&mut self, key: FolderKey, cx: &mut Context<Self>) {
        if !self.collapsed_folders.remove(&key) {
            self.collapsed_folders.insert(key);
        }
        self.update_rows(cx);
    }

    pub(crate) fn set_page(&mut self, page: Option<Page>, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            cx.notify();
        }
    }

    /// Creates something new for a section.
    fn add(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let action: Box<dyn Action> = match section {
            Section::Branches => {
                self.git.create_branch("HEAD".into(), "HEAD", window, cx);
                return;
            }
            Section::Remotes => return self.ask_for_remote(window, cx),
            Section::Tags => Box::new(git::CreateTagAtHead),
            Section::Stashes => Box::new(git::StashAll),
            Section::Worktrees => Box::new(flycode_actions::git::Worktree),
            Section::Submodules => return,
        };
        self.git
            .repository
            .update(cx, |repository, cx| repository.set_as_active_repository(cx))
            .log_err();
        window.dispatch_action(action, cx);
    }

    fn ask_for_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let confirm = move |name: String, url: String, cx: &mut App| {
            this.update(cx, |this, cx| {
                let message = format!("Added {name}");
                let add = this
                    .git
                    .update_task("add remote", message, cx, |repository, _| {
                        repository.create_remote(name, url)
                    });
                Self::load_remotes_after(add, cx);
            })
            .log_err();
        };
        let initial_name = if self.remote_urls.is_empty() {
            "origin"
        } else {
            ""
        };
        self.git
            .workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    AddRemoteModal::new(initial_name, confirm, window, cx)
                });
            })
            .log_err();
    }

    fn load_remotes_after(task: Task<()>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            task.await;
            this.update(cx, |this, cx| this.load_remotes(cx)).ok();
        })
        .detach();
    }

    fn click_item(
        &mut self,
        item: &Item,
        is_double_click: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_double_click {
            if let Some(commit) = item.commit() {
                cx.emit(RefsSidebarEvent::SelectCommit(commit));
            }
            return;
        }
        match item {
            Item::Ref { git_ref, .. } => {
                let is_head = matches!(git_ref, GitRef::LocalBranch(branch) if branch.is_head);
                if !is_head {
                    git_ref.checkout(&self.git, window, cx);
                }
            }
            Item::Worktree(worktree) => open_worktree(worktree, &self.git, window, cx),
            Item::Remote { .. } | Item::Stash(_) | Item::Submodule(_) => {}
        }
    }

    fn deploy_context_menu(
        &mut self,
        item: &Item,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let this = cx.weak_entity();
        let item = item.clone();
        let menu = ContextMenu::build(window, cx, move |menu, _, cx| {
            let menu = menu.header(item.label());
            match &item {
                Item::Remote { name, url } => {
                    add_remote_entries(menu, name, url.as_ref(), &git, this)
                }
                Item::Ref { git_ref, .. } => git_ref.add_menu_entries(menu, &git, cx),
                Item::Stash(stash) => add_stash_entries(menu, stash, &git),
                Item::Worktree(worktree) => add_worktree_entries(menu, worktree, &git),
                Item::Submodule(submodule) => add_submodule_entries(menu, submodule, &git, this),
            }
        });
        let focus_handle = menu.focus_handle(cx);
        window.focus(&focus_handle, cx);
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu = None;
            cx.notify();
        });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter_map(|index| {
                Some(match self.rows.get(index)? {
                    Row::Section(section, count) => self.render_section(*section, *count == 0, cx),
                    Row::Folder { key, name, depth } => {
                        self.render_folder(index, key.clone(), name.clone(), *depth, cx)
                    }
                    Row::Item { item, name, depth } => {
                        self.render_item(index, item.clone(), name.clone(), *depth, cx)
                    }
                })
            })
            .collect()
    }

    fn render_section(
        &self,
        section: Section,
        is_empty: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = !self.collapsed.contains(&section);
        h_flex()
            .id(section.label())
            .group("section")
            .h(ROW_HEIGHT)
            .px_2()
            .gap_1()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)))
            .child(
                div()
                    .when(is_empty, |this| this.invisible())
                    .child(render_chevron(is_open)),
            )
            .child(
                Label::new(section.label())
                    .size(LabelSize::Small)
                    .weight(FontWeight::SEMIBOLD),
            )
            .child(div().flex_1())
            .children(section.add_label().map(|label| {
                div().visible_on_hover("section").child(
                    IconButton::new("add", IconName::Plus)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .tooltip(Tooltip::text(label))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.add(section, window, cx);
                        })),
                )
            }))
            .into_any_element()
    }

    fn render_folder(
        &self,
        index: usize,
        key: FolderKey,
        name: SharedString,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = !self.collapsed_folders.contains(&key);
        let row = ListItem::new(("folder", index))
            .height(ROW_HEIGHT)
            .rounded()
            .indent_level(depth)
            .indent_step_size(INDENT)
            .start_slot(
                h_flex()
                    .gap_1()
                    .child(render_chevron(is_open))
                    .child(FileIcons::folder(is_open, cx).size(IconSize::Small)),
            )
            .child(Label::new(name).size(LabelSize::Small).truncate())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(key.clone(), cx)));
        div().h(ROW_HEIGHT).px_1().child(row).into_any_element()
    }

    fn render_page_button(
        &self,
        page: Page,
        label: SharedString,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = ListItem::new(SharedString::from(format!("page-{page:?}")))
            .height(ROW_HEIGHT)
            .rounded()
            .toggle_state(self.page == Some(page))
            .start_slot(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
            .child(Label::new(label).size(LabelSize::Small))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RefsSidebarEvent::ShowPage(page))));
        div()
            .debug_selector(move || format!("git-page-{page:?}"))
            .child(button)
    }

    /// Renders the name of the repository. If the opened folder is no repository itself but holds
    /// several, a click offers the others.
    fn render_repository_name(&self, name: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let has_others = self.git.workspace.upgrade().is_some_and(|workspace| {
            let project = workspace.read(cx).project().read(cx);
            let git_store = project.git_store().read(cx);
            git_store.project_repository(cx).is_none() && git_store.repositories().len() > 1
        });
        let label = Label::new(name)
            .size(LabelSize::Small)
            .weight(FontWeight::BOLD)
            .truncate();
        if !has_others {
            return div().px_2().pb_1().child(label).into_any_element();
        }
        ListItem::new("repository-name")
            .height(ROW_HEIGHT)
            .child(label)
            .end_slot(
                Icon::new(IconName::ChevronUpDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .tooltip(Tooltip::for_action_title(
                "Switch Repository",
                &flycode_actions::git::SelectRepo,
            ))
            .on_click(|_, window, cx| {
                window.dispatch_action(flycode_actions::git::SelectRepo.boxed_clone(), cx)
            })
            .into_any_element()
    }

    /// Renders the name of the repository and the pages that it has.
    fn render_pages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, change_count) = match self.git.repository.upgrade() {
            Some(repository) => {
                let repository = repository.read(cx);
                (
                    file_name(&repository.work_directory_abs_path),
                    repository.status_summary().count,
                )
            }
            None => (SharedString::default(), 0),
        };
        let local_changes = if change_count > 0 {
            format!("Local Changes ({change_count})")
        } else {
            "Local Changes".to_string()
        };
        v_flex()
            .px_1()
            .py_1p5()
            .child(self.render_repository_name(name, cx))
            .child(self.render_page_button(
                Page::LocalChanges,
                local_changes.into(),
                IconName::FileDiff,
                cx,
            ))
            .child(self.render_page_button(
                Page::AllCommits,
                "All Commits".into(),
                IconName::GitGraph,
                cx,
            ))
    }

    fn render_item(
        &self,
        index: usize,
        item: Item,
        name: SharedString,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut is_head = false;
        let mut detail = None;
        let mut tooltip = item.label();
        let mut remote = None;
        let icon = match &item {
            Item::Remote { name, url } => {
                remote = Some(remote_folder(name));
                if let Some(url) = url {
                    tooltip = url.clone();
                }
                self.remote_icons
                    .get(name.as_ref())
                    .copied()
                    .unwrap_or(IconName::Server)
            }
            Item::Ref {
                git_ref: GitRef::LocalBranch(branch),
                ..
            } => {
                is_head = branch.is_head;
                detail = tracking_label(branch);
                if is_head {
                    IconName::Check
                } else {
                    IconName::GitBranch
                }
            }
            Item::Ref {
                git_ref: GitRef::RemoteBranch(_),
                ..
            } => IconName::GitBranch,
            Item::Ref { .. } => IconName::Hash,
            Item::Stash(_) => IconName::Archive,
            Item::Worktree(worktree) => {
                tooltip = worktree.path.to_string_lossy().to_string().into();
                detail = worktree.ref_name.as_ref().map(|name| {
                    let name = name.strip_prefix("refs/heads/").unwrap_or(name);
                    name.to_string().into()
                });
                IconName::Folder
            }
            Item::Submodule(submodule) => {
                detail = match submodule.status {
                    SubmoduleStatus::UpToDate => None,
                    SubmoduleStatus::NotInitialized => Some("not initialized".into()),
                    SubmoduleStatus::DifferentCommit => Some("changed".into()),
                    SubmoduleStatus::Conflicted => Some("conflict".into()),
                };
                IconName::Box
            }
        };
        let clicked_item = item.clone();
        div()
            .id(("ref-row", index))
            .h(ROW_HEIGHT)
            .px_1()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.deploy_context_menu(&item, event.position, window, cx);
                }),
            )
            .child(
                ListItem::new(("ref", index))
                    .height(ROW_HEIGHT)
                    .rounded()
                    .indent_level(depth)
                    .indent_step_size(INDENT)
                    .toggle_state(is_head)
                    .start_slot(
                        h_flex()
                            .gap_1()
                            .children(
                                remote.as_ref().map(|key| {
                                    render_chevron(!self.collapsed_folders.contains(key))
                                }),
                            )
                            .child(Icon::new(icon).size(IconSize::Small).color(if is_head {
                                Color::Default
                            } else {
                                Color::Muted
                            })),
                    )
                    .child(
                        Label::new(name)
                            .size(LabelSize::Small)
                            .when(is_head, |label| label.weight(FontWeight::BOLD))
                            .truncate(),
                    )
                    .end_slot::<Label>(detail.map(|detail: SharedString| {
                        Label::new(detail)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                    }))
                    .tooltip(Tooltip::text(tooltip))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if let Some(key) = &remote {
                            this.toggle_folder(key.clone(), cx);
                            return;
                        }
                        let is_double_click = event.click_count() >= 2;
                        this.click_item(&clicked_item, is_double_click, window, cx);
                    })),
            )
            .into_any_element()
    }
}

/// All rows have the same height, as `uniform_list` needs.
const ROW_HEIGHT: Pixels = px(24.);
const INDENT: Pixels = px(12.);

fn render_chevron(is_open: bool) -> Icon {
    Icon::new(if is_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .size(IconSize::XSmall)
    .color(Color::Muted)
}

/// Returns the icons of the services that the remotes are on, by the name of the remote.
pub(crate) fn remote_icons(
    remote_urls: &HashMap<String, String>,
    cx: &mut App,
) -> HashMap<String, IconName> {
    let mut icon = |url: &String| provider_icon(url, cx).unwrap_or(IconName::Server);
    remote_urls
        .iter()
        .map(|(name, url)| (name.clone(), icon(url)))
        .collect()
}

fn provider_icon(url: &str, cx: &mut App) -> Option<IconName> {
    let registry = GitHostingProviderRegistry::default_global(cx);
    let (provider, _) = parse_git_remote_url(registry, url)?;
    Some(ui::git_hosting_provider_icon(&provider.name()))
}

fn remote_folder(name: &SharedString) -> FolderKey {
    FolderKey {
        section: Section::Remotes,
        path: name.clone(),
    }
}

/// Adds the items of a section below the folders that their names consist of. The items are sorted
/// by name, except for those that have no folders anyway.
fn add_items(
    section: Section,
    items: Vec<Item>,
    collapsed: &HashSet<FolderKey>,
    rows: &mut Vec<Row>,
) {
    let mut open_folders = Vec::<SharedString>::new();
    for item in items {
        let label = item.label();
        if !matches!(item, Item::Ref { .. }) {
            open_folders.clear();
            rows.push(Row::Item {
                item,
                name: label,
                depth: 1,
            });
            continue;
        }
        let is_remote_branch = section == Section::Remotes;
        let mut folders = Vec::new();
        for (end, _) in label.match_indices('/') {
            folders.push(SharedString::from(label[..end].to_string()));
        }
        let depth = 1 + folders.len();
        let known = open_folders
            .iter()
            .zip(&folders)
            .take_while(|(a, b)| a == b)
            .count();
        let mut is_visible = true;
        for (index, path) in folders.iter().enumerate() {
            let key = FolderKey {
                section,
                path: path.clone(),
            };
            let is_remote = is_remote_branch && index == 0;
            if is_visible && index >= known && !is_remote {
                rows.push(Row::Folder {
                    key: key.clone(),
                    name: last_name(path),
                    depth: 1 + index,
                });
            }
            is_visible &= !collapsed.contains(&key);
        }
        if is_visible {
            rows.push(Row::Item {
                name: last_name(&label),
                item,
                depth,
            });
        }
        open_folders = folders;
    }
}

fn last_name(path: &str) -> SharedString {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.to_string().into()
}

fn branch_item(branch: &Branch) -> Item {
    Item::Ref {
        commit: branch
            .most_recent_commit
            .as_ref()
            .map(|commit| commit.sha.clone()),
        git_ref: GitRef::from_branch(branch.clone()),
    }
}

/// Says how many commits there are to push and to pull.
fn tracking_label(branch: &Branch) -> Option<SharedString> {
    match branch.upstream.as_ref()?.tracking {
        UpstreamTracking::Gone => Some("gone".into()),
        UpstreamTracking::Tracked(status) => {
            let mut parts = Vec::new();
            if status.ahead > 0 {
                parts.push(format!("{}↑", status.ahead));
            }
            if status.behind > 0 {
                parts.push(format!("{}↓", status.behind));
            }
            (!parts.is_empty()).then(|| parts.join(" ").into())
        }
    }
}

fn add_remote_entries(
    menu: ContextMenu,
    name: &SharedString,
    url: Option<&SharedString>,
    git: &GitContext,
    sidebar: WeakEntity<RefsSidebar>,
) -> ContextMenu {
    menu.entry("Fetch", None, {
        let (name, git) = (name.clone(), git.clone());
        move |window, cx| git.fetch_from(name.clone(), window, cx)
    })
    .when_some(url.cloned(), |menu, url| {
        menu.entry("Copy URL", None, move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
        })
    })
    .entry("Edit URL…", None, {
        let (name, url) = (name.clone(), url.cloned().unwrap_or_default());
        let (git, sidebar) = (git.clone(), sidebar.clone());
        move |window, cx| edit_remote_url(name.clone(), url.clone(), &git, &sidebar, window, cx)
    })
    .separator()
    .entry("Remove…", None, {
        let (name, git) = (name.clone(), git.clone());
        move |window, cx| {
            let response = window.prompt(
                PromptLevel::Warning,
                &format!("Remove the remote “{name}”?"),
                Some("Nothing is deleted on the server."),
                &["Remove", "Cancel"],
                cx,
            );
            let (name, git, sidebar) = (name.clone(), git.clone(), sidebar.clone());
            cx.spawn(async move |cx| {
                if response.await == Ok(0) {
                    cx.update(|cx| {
                        let message = format!("Removed {name}");
                        let remove =
                            git.update_task("remove remote", message, cx, |repository, _| {
                                repository.remove_remote(name.to_string())
                            });
                        sidebar
                            .update(cx, |_, cx| RefsSidebar::load_remotes_after(remove, cx))
                            .log_err();
                    });
                }
            })
            .detach();
        }
    })
}

pub(crate) fn edit_remote_url(
    remote: SharedString,
    current_url: SharedString,
    git: &GitContext,
    sidebar: &WeakEntity<RefsSidebar>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("URL of “{remote}”");
    let placeholder = "https://… or git@…";
    let sidebar = sidebar.clone();
    let initial_url = current_url.clone();
    let confirm = move |url: String, git: &GitContext, window: &mut Window, cx: &mut App| {
        if url == current_url.as_ref() {
            return;
        }
        let remote = remote.to_string();
        let edit = git.run(GitOperation::SetRemoteUrl { remote, url }, window, cx);
        sidebar
            .update(cx, |_, cx| RefsSidebar::load_remotes_after(edit, cx))
            .log_err();
    };
    git.ask(title, &initial_url, placeholder, false, window, cx, confirm);
}

fn open_worktree(worktree: &Worktree, git: &GitContext, window: &mut Window, cx: &mut App) {
    let path = worktree.path.clone();
    git.workspace
        .update(cx, |workspace, cx| {
            git_ui_core::worktree_picker::open_worktree_paths_in_new_window(
                workspace,
                vec![path],
                window,
                cx,
            );
        })
        .log_err();
}

fn add_worktree_entries(menu: ContextMenu, worktree: &Worktree, git: &GitContext) -> ContextMenu {
    menu.entry("Open in New Window", None, {
        let (worktree, git) = (worktree.clone(), git.clone());
        move |window, cx| open_worktree(&worktree, &git, window, cx)
    })
    .separator()
    .entry("Remove…", None, {
        let (path, git) = (worktree.path.clone(), git.clone());
        move |window, cx| {
            let response = window.prompt(
                PromptLevel::Warning,
                &format!("Remove the worktree “{}”?", file_name(&path)),
                Some("Its folder is deleted. Git refuses this if there are uncommitted changes."),
                &["Remove", "Cancel"],
                cx,
            );
            let (path, git) = (path.clone(), git.clone());
            cx.spawn(async move |cx| {
                if response.await == Ok(0) {
                    cx.update(|cx| {
                        let message = format!("Removed {}", file_name(&path));
                        git.update("remove worktree", message, cx, |repository, _| {
                            repository.remove_worktree(path, false)
                        })
                    });
                }
            })
            .detach();
        }
    })
}

fn add_submodule_entries(
    menu: ContextMenu,
    submodule: &Submodule,
    git: &GitContext,
    sidebar: WeakEntity<RefsSidebar>,
) -> ContextMenu {
    let update = |path: Option<String>| {
        let (git, sidebar) = (git.clone(), sidebar.clone());
        move |window: &mut Window, cx: &mut App| {
            let path = path.clone();
            let task = git.run(GitOperation::UpdateSubmodules { path }, window, cx);
            let sidebar = sidebar.clone();
            cx.spawn(async move |cx| {
                task.await;
                sidebar
                    .update(cx, |sidebar, cx| sidebar.load_submodules(cx))
                    .ok();
            })
            .detach();
        }
    };
    menu.entry(
        "Update to Recorded Commit",
        None,
        update(Some(submodule.path.to_string())),
    )
    .entry("Update All Submodules", None, update(None))
}

impl Render for RefsSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitRefsSidebar")
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_pages(cx))
            .child(
                div()
                    .p_1p5()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        h_flex()
                            .px_1p5()
                            .py_0p5()
                            .gap_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().colors().border)
                            .bg(cx.theme().colors().editor_background)
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .child(div().flex_1().min_w_0().child(self.filter.clone())),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list("git-refs", self.rows.len(), cx.processor(Self::render_rows))
                            .track_scroll(&self.scroll_handle)
                            .size_full(),
                    )
                    .vertical_scrollbar_for(&self.scroll_handle, window, cx),
            )
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                deferred(
                    anchored()
                        .position(*position)
                        .anchor(Anchor::TopLeft)
                        .child(menu.clone()),
                )
                .with_priority(1)
            }))
    }
}

#[cfg(test)]
impl RefsSidebar {
    /// Returns the sections and, indented, the names of what they contain.
    pub(crate) fn outline(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| match row {
                Row::Section(section, count) => format!("{} {count}", section.label()),
                Row::Folder { name, depth, .. } => format!("{}{name}/", "  ".repeat(*depth)),
                Row::Item { item, .. } => format!("  {}", item.label()),
            })
            .collect()
    }

    pub(crate) fn set_filter(&self, filter: &str, window: &mut Window, cx: &mut App) {
        self.filter
            .clone()
            .update(cx, |editor, cx| editor.set_text(filter, window, cx));
    }

    pub(crate) fn add_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add(Section::Remotes, window, cx);
    }

    pub(crate) fn collapse_branches(&mut self, cx: &mut Context<Self>) {
        self.toggle_section(Section::Branches, cx);
    }

    pub(crate) fn collapse_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        let key = self.rows.iter().find_map(|row| match row {
            Row::Folder { key, .. } if key.path == path => Some(key.clone()),
            _ => None,
        });
        self.toggle_folder(key.expect("the sidebar should have this folder"), cx);
    }

    pub(crate) fn double_click(
        &mut self,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = self.rows.iter().find_map(|row| match row {
            Row::Item { item, .. } if item.label() == label => Some(item.clone()),
            _ => None,
        });
        let item = item.expect("the sidebar should have this item");
        self.click_item(&item, true, window, cx);
    }
}
