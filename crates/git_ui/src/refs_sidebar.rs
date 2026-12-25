//! Lists the pages, branches, tags, stashes, worktrees and submodules of a repository.

use crate::{
    filter_field::{filter_editor, render_filter_field, render_no_matches},
    git_operations::{AddRemoteModal, GitContext, GitRef, add_stash_entries},
    tree::{
        Chevron, ROW_HEIGHT, TreeRow, tree_detail, tree_guides, tree_icon, tree_label, tree_names,
        tree_section_label,
    },
    working_copy::WorkingCopy,
};
use collections::{BTreeMap, HashMap, HashSet};
use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use git::{
    GitHostingProviderRegistry, SHORT_SHA_LENGTH,
    operation::{GitOperation, Submodule, SubmoduleStatus, Tag},
    parse_git_remote_url,
    repository::{Branch, UpstreamTracking, Worktree},
    stash::StashEntry,
};
use git_ui_core::worktree_losses;
use gpui::{
    Action, Anchor, App, ClickEvent, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    Focusable as _, FontWeight, MouseButton, MouseDownEvent, Pixels, Point, PromptLevel,
    SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, anchored,
    deferred, uniform_list,
};
use project::{
    Project,
    git_store::{Repository, RepositoryEvent},
};
use std::{
    cmp::Ordering,
    ops::Range,
    path::{Path, PathBuf},
};
use ui::{ContextMenu, ContextMenuEntry, ListItem, Tooltip, WithScrollbar as _, prelude::*};
use util::{
    ResultExt as _,
    paths::{PathStyle, natural_sort},
};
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
            Self::Stashes => Some("Stash All Changes…"),
            Self::Worktrees => Some("Create Worktree…"),
            Self::Submodules => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    /// The commit that is checked out while no branch is.
    DetachedHead(SharedString),
    Remote {
        name: SharedString,
        url: Option<SharedString>,
    },
    Ref {
        git_ref: GitRef,
        commit: Option<SharedString>,
    },
    Stash(StashEntry),
    Worktree {
        worktree: Worktree,
        name: SharedString,
    },
    Submodule(Submodule),
}

impl Item {
    fn label(&self) -> SharedString {
        match self {
            Self::DetachedHead(commit) => {
                let commit = commit.get(..SHORT_SHA_LENGTH).unwrap_or(commit);
                format!("HEAD at {commit}").into()
            }
            Self::Remote { name, .. } => name.clone(),
            Self::Ref { git_ref, .. } => git_ref.name(),
            Self::Stash(stash) => stash.message.clone().into(),
            Self::Worktree { name, .. } => name.clone(),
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
            Self::DetachedHead(commit) => Some(commit.clone()),
            Self::Ref { commit, .. } => commit.clone(),
            Self::Worktree { worktree, .. } => Some(worktree.sha.clone()),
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

impl Row {
    fn depth(&self) -> usize {
        match self {
            Self::Section(..) => 0,
            Self::Folder { depth, .. } | Self::Item { depth, .. } => *depth,
        }
    }

    fn is_current_branch(&self) -> bool {
        match self {
            Self::Item { item, .. } => match item {
                Item::DetachedHead(_) => true,
                Item::Ref {
                    git_ref: GitRef::LocalBranch(branch),
                    ..
                } => branch.is_head,
                _ => false,
            },
            Self::Section(..) | Self::Folder { .. } => false,
        }
    }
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
    working_copy: Entity<WorkingCopy>,
    remotes_task: Task<()>,
    tags_task: Task<()>,
    submodules_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RefsSidebarEvent> for RefsSidebar {}

impl RefsSidebar {
    pub(crate) fn new(
        repository: &Entity<Repository>,
        project: &Entity<Project>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = filter_editor(window, cx);
        let working_copy = WorkingCopy::of(repository, project, cx);
        let subscriptions = vec![
            cx.observe(&working_copy, |_, _, cx| cx.notify()),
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
                RepositoryEvent::StatusesChanged => {
                    if !this.submodules.is_empty() {
                        this.load_submodules(cx);
                    }
                }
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
            working_copy,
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
        branches.sort_by(|a, b| compare_names(a.name(), b.name()));
        let detached_head = match (&repository.branch, &repository.head_commit) {
            (None, Some(commit)) => Some(Item::DetachedHead(commit.sha.clone())),
            _ => None,
        };
        let mut local_branches = Vec::from_iter(detached_head);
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
        let main_worktree = repository.main_worktree_abs_path();
        let worktrees = repository
            .linked_worktrees()
            .iter()
            .cloned()
            .map(|worktree| {
                let name = worktree.directory_name(main_worktree, PathStyle::local());
                Item::Worktree {
                    worktree,
                    name: name.into(),
                }
            })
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
                    .update_task("remote add", message, cx, |repository, _| {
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
            Item::Worktree { worktree, .. } => open_worktree(worktree, &self.git, window, cx),
            Item::DetachedHead(_) | Item::Remote { .. } | Item::Stash(_) | Item::Submodule(_) => {}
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
                Item::DetachedHead(commit) => {
                    let commit = commit.to_string();
                    menu.entry("Create Branch Here…", None, move |window, cx| {
                        git.create_branch(commit.clone(), "HEAD", window, cx)
                    })
                }
                Item::Remote { name, url } => {
                    add_remote_entries(menu, name, url.as_ref(), &git, this)
                }
                Item::Ref { git_ref, .. } => git_ref.add_menu_entries(menu, &git, cx),
                Item::Stash(stash) => add_stash_entries(menu, stash, &git),
                Item::Worktree { worktree, name } => {
                    add_worktree_entries(menu, worktree, name, &git)
                }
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
        let chevron = if is_empty {
            Chevron::Blank
        } else {
            Chevron::new(is_open)
        };
        TreeRow::new(section.label(), 0, chevron)
            .render(cx)
            .group("section")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)))
            .child(tree_section_label(section.label()))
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
        TreeRow::new(("folder", index), depth, Chevron::new(is_open))
            .render(cx)
            .child(tree_icon(FileIcons::folder(is_open, cx)))
            .child(tree_names().child(tree_label(name)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(key.clone(), cx)))
            .into_any_element()
    }

    fn render_page_button(
        &self,
        page: Page,
        label: &'static str,
        count: usize,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = SharedString::from(format!("page-{page:?}"));
        let button = TreeRow::new(id, 0, Chevron::Omitted)
            .selection(self.page == Some(page), true)
            .render(cx)
            .child(tree_icon(Icon::new(icon).color(Color::Muted)))
            .child(tree_names().child(tree_label(label)))
            .children((count > 0).then(|| tree_detail(count.to_string()).flex_none()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RefsSidebarEvent::ShowPage(page))));
        div()
            .debug_selector(move || format!("git-page-{page:?}"))
            .child(button)
    }

    /// Renders the name of the repository, which offers the others if the opened folder is no
    /// repository itself but holds several. Otherwise the title of the window shows the name.
    fn render_repository_name(
        &self,
        name: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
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
            return None;
        }
        let selector = ListItem::new("repository-name")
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
            });
        Some(selector)
    }

    /// Renders the name of the repository and the pages that it has.
    fn render_pages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, change_count) = match self.git.repository.upgrade() {
            Some(repository) => {
                let repository = repository.read(cx);
                (
                    file_name(&repository.work_directory_abs_path),
                    self.working_copy.read(cx).count(cx),
                )
            }
            None => (SharedString::default(), 0),
        };
        v_flex()
            .py_1p5()
            .children(self.render_repository_name(name, cx))
            .child(self.render_page_button(
                Page::LocalChanges,
                "Local Changes",
                change_count,
                IconName::FileDiff,
                cx,
            ))
            .child(self.render_page_button(
                Page::AllCommits,
                "All Commits",
                0,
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
        let mut hint = None;
        let mut remote = None;
        let icon = match &item {
            Item::DetachedHead(_) => {
                is_head = true;
                tooltip = "No branch is checked out, only this commit".into();
                IconName::Check
            }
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
                hint = Some(if is_head {
                    "Current branch"
                } else {
                    "Double-click to check out"
                });
                if is_head {
                    IconName::Check
                } else {
                    IconName::GitBranch
                }
            }
            Item::Ref {
                git_ref: GitRef::RemoteBranch(_),
                ..
            } => {
                hint = Some("Double-click to check out");
                IconName::GitBranch
            }
            Item::Ref { .. } => {
                hint = Some("Double-click to check out");
                IconName::Tag
            }
            Item::Stash(_) => IconName::Archive,
            Item::Worktree { worktree, .. } => {
                tooltip = worktree.path.to_string_lossy().to_string().into();
                detail = worktree.ref_name.as_ref().map(|name| {
                    let name = name.strip_prefix("refs/heads/").unwrap_or(name);
                    name.to_string().into()
                });
                hint = Some("Double-click to open");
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
        let chevron = match &remote {
            Some(key) => Chevron::new(!self.collapsed_folders.contains(key)),
            None => Chevron::Blank,
        };
        let icon = Icon::new(icon).color(if is_head { Color::Accent } else { Color::Muted });
        TreeRow::new(("ref", index), depth, chevron)
            .render(cx)
            .child(tree_icon(icon))
            .child(
                tree_names()
                    .child(tree_label(name).when(is_head, |label| label.weight(FontWeight::BOLD))),
            )
            .children(detail.map(|detail: SharedString| tree_detail(detail).flex_none()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.deploy_context_menu(&item, event.position, window, cx);
                }),
            )
            .when(self.context_menu.is_none(), |row| {
                row.tooltip(move |_, cx| match hint {
                    Some(hint) => Tooltip::with_meta(tooltip.clone(), None, hint, cx),
                    None => Tooltip::simple(tooltip.clone(), cx),
                })
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if let Some(key) = &remote {
                    this.toggle_folder(key.clone(), cx);
                    return;
                }
                let is_double_click = event.click_count() >= 2;
                this.click_item(&clicked_item, is_double_click, window, cx);
            }))
            .into_any_element()
    }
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

/// Compares names so that numbers in them count as such, and all that is in a folder stays together.
fn compare_names(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('/'), b.split('/'));
    loop {
        return match (a.next(), b.next()) {
            (Some(a), Some(b)) => match natural_sort(a, b).then_with(|| a.cmp(b)) {
                Ordering::Equal => continue,
                order => order,
            },
            (a, b) => a.cmp(&b),
        };
    }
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
                            git.update_task("remote remove", message, cx, |repository, _| {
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

fn add_worktree_entries(
    menu: ContextMenu,
    worktree: &Worktree,
    name: &SharedString,
    git: &GitContext,
) -> ContextMenu {
    menu.entry("Open in New Window", None, {
        let (worktree, git) = (worktree.clone(), git.clone());
        move |window, cx| open_worktree(&worktree, &git, window, cx)
    })
    .separator()
    .item(
        ContextMenuEntry::new("Remove…")
            .disabled(worktree.is_main)
            .handler({
                let (path, name, git) = (worktree.path.clone(), name.clone(), git.clone());
                move |window, cx| {
                    remove_worktree(path.clone(), name.clone(), git.clone(), window, cx)
                }
            }),
    )
}

/// Asks, then deletes the folder of a worktree. If git refuses that because something would be
/// lost, the user is asked once more.
fn remove_worktree(
    path: PathBuf,
    name: SharedString,
    git: GitContext,
    window: &mut Window,
    cx: &mut App,
) {
    window
        .spawn(cx, async move |cx| {
            let answer =
                worktree_losses::ask_to_remove(&git.repository, path.clone(), &name, cx).await?;
            let force = match answer {
                worktree_losses::Answer::Remove { needs_force } => needs_force,
                worktree_losses::Answer::Cancel => return anyhow::Ok(()),
                worktree_losses::Answer::NotAsked => {
                    let response = cx.update(|window, cx| {
                        window.prompt(
                            PromptLevel::Warning,
                            &format!("Remove the worktree “{name}”?"),
                            Some(&format!(
                                "The folder {} is deleted, with the files in it that git ignores.",
                                path.display()
                            )),
                            &["Remove", "Cancel"],
                            cx,
                        )
                    })?;
                    if response.await != Ok(0) {
                        return Ok(());
                    }
                    false
                }
            };
            let mut result = git
                .repository
                .update(cx, |repository, _| {
                    repository.remove_worktree(path.clone(), force)
                })?
                .await?;
            let error = result.as_ref().err().map(|error| error.to_string());
            let obstacle = error.and_then(|error| {
                if error.contains("contains modified or untracked files") {
                    Some((
                        format!("“{name}” has uncommitted changes"),
                        "They are lost if you remove the worktree anyway.",
                    ))
                } else if error.contains("containing submodules") {
                    Some((
                        format!("“{name}” contains submodules"),
                        "Uncommitted changes in the worktree and its submodules are lost if you \
                         remove it anyway.",
                    ))
                } else {
                    None
                }
            });
            if let Some((question, detail)) = obstacle {
                let response = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Critical,
                        &question,
                        Some(detail),
                        &["Remove Anyway", "Cancel"],
                        cx,
                    )
                })?;
                if response.await != Ok(0) {
                    return Ok(());
                }
                result = git
                    .repository
                    .update(cx, |repository, _| repository.remove_worktree(path, true))?
                    .await?;
            }
            cx.update(|_, cx| match result {
                Ok(()) => {
                    let message = format!("Removed {name}");
                    git.show_toast(message, IconName::Check, Color::Success, cx)
                }
                Err(error) => git.show_error("worktree remove", error, cx),
            })
        })
        .detach_and_log_err(cx);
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
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().colors().border)
                            .bg(cx.theme().colors().editor_background)
                            .child(render_filter_field(&self.filter, cx)),
                    ),
            )
            .children(render_no_matches(&self.filter, self.rows.is_empty(), cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list("git-refs", self.rows.len(), cx.processor(Self::render_rows))
                            .with_decoration(tree_guides(
                                cx.entity(),
                                |this, range| {
                                    let rows = this.rows.get(range).into_iter().flatten();
                                    rows.map(Row::depth).collect()
                                },
                                |this| {
                                    let row = this.rows.iter().position(Row::is_current_branch)?;
                                    Some((row, this.rows[row].depth()))
                                },
                                cx,
                            ))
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
