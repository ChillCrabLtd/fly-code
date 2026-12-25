//! The lower half of the git view: everything about the selected commit.

use crate::{
    agent_context,
    commit_tooltip::CommitAvatar,
    commit_view::{CommitView, CommitViewOptions},
    file_diff_pane::{FileDiffPane, FileDiffSource},
    file_tree::{FileTreeRow, file_tree_rows, row_depths},
    filter_field::{filter_editor, render_filter_field, render_no_matches},
    git_graph,
    git_operations::GitContext,
    renames::find_renames,
    tree::{
        Chevron, TreeRow, tree_detail, tree_guides, tree_icon, tree_label, tree_names, tree_status,
    },
};
use anyhow::{Context as _, Result};
use collections::{HashMap, HashSet};
use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use flycode_actions::agent_panel::AddToAgent;
use git::{
    GitHostingProviderRegistry, GitRemote, Oid, parse_git_remote_url,
    repository::{CommitData, CommitDetails, CommitFileStatus, LogSource, RepoPath},
    status::{FileStatus, StatusCode, TrackedStatus},
};
use gpui::{
    Anchor, App, AsyncApp, ClickEvent, ClipboardItem, Context, DismissEvent, DragMoveEvent, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, MouseButton, MouseDownEvent, Pixels, Point,
    ScrollHandle, ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window, anchored,
    deferred, uniform_list,
};
use language::line_diff;
use markdown::{Markdown, MarkdownElement, MarkdownStyle};
use menu::{SelectFirst, SelectLast, SelectNext, SelectPrevious};
use project::git_store::{CommitDataState, CommitFile, Repository};
use std::{ops::Range, sync::Arc, time::Duration};
use ui::{ContextMenu, DiffStat, Divider, Tooltip, WithScrollbar, prelude::*};
use util::ResultExt as _;

/// How long to wait before a commit is loaded while another one is still loading. The user is
/// moving through the list of commits then.
const LOAD_DELAY: Duration = Duration::from_millis(80);
const DEFAULT_LIST_RATIO: f32 = 0.3;
const RESIZE_HANDLE_WIDTH: Pixels = px(8.);

pub(crate) enum CommitDetailsEvent {
    /// The user clicked a commit that the details mention, such as a parent.
    SelectCommit(Oid),
    /// The user wants to hide the details.
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Commit,
    Changes,
    FileTree,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Commit, Self::Changes, Self::FileTree];

    fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::Changes => "Changes",
            Self::FileTree => "File Tree",
        }
    }
}

/// What is known about a commit once it can be shown.
struct LoadedCommit {
    details: CommitDetails,
    files: Vec<Arc<CommitFile>>,
    old_paths: OldPaths,
}

/// What renamed files were called before, by what they are called now.
type OldPaths = HashMap<RepoPath, RepoPath>;

struct ShownCommit {
    commit: Oid,
    details: CommitDetails,
    ref_names: Vec<SharedString>,
    parents: Vec<Oid>,
    message: Entity<Markdown>,
    remote: Option<GitRemote>,
    files: Vec<Arc<CommitFile>>,
    old_paths: OldPaths,
    /// How many lines were added and removed in each file. Empty until they are counted.
    line_counts: Vec<(usize, usize)>,
}

struct DraggedListHandle;

/// Has the tabs "Commit", "Changes" and "File Tree".
pub(crate) struct CommitDetailsPane {
    git: GitContext,
    /// The commit that was asked for last. The previous one stays until it is loaded.
    commit: Option<Oid>,
    ref_names: Vec<SharedString>,
    shown: Option<ShownCommit>,
    error: Option<SharedString>,
    tab: Tab,
    changes: Entity<FileList>,
    diff: Entity<FileDiffPane>,
    tree: Entity<FileList>,
    /// The commit that the file tree belongs to.
    tree_commit: Option<Oid>,
    tree_error: Option<SharedString>,
    file: Entity<FileDiffPane>,
    /// The part of the width that the lists of files take.
    list_ratio: f32,
    /// A file or directory whose changes are shown first.
    preferred_path: Option<RepoPath>,
    is_loading: bool,
    load_task: Task<()>,
    load_tree_task: Task<()>,
    details_scroll_handle: ScrollHandle,
    files_scroll_handle: UniformListScrollHandle,
    focus_handle: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl CommitDetailsPane {
    pub(crate) fn new(git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| FileDiffPane::new(git.clone(), window, cx));
        let file = cx.new(|cx| FileDiffPane::new(git.clone(), window, cx));
        let changes = cx.new(|cx| FileList::new(git.clone(), window, cx));
        let tree = cx.new(|cx| FileList::new(git.clone(), window, cx));
        let subscriptions = [
            cx.subscribe_in(&changes, window, |this, _, event, window, cx| {
                this.show_change(event, window, cx)
            }),
            cx.subscribe_in(&tree, window, |this, _, event, window, cx| {
                this.show_file(event, window, cx)
            }),
        ];
        Self {
            git,
            commit: None,
            ref_names: Vec::new(),
            shown: None,
            error: None,
            tab: Tab::Changes,
            changes,
            diff,
            tree,
            tree_commit: None,
            tree_error: None,
            file,
            list_ratio: DEFAULT_LIST_RATIO,
            preferred_path: None,
            is_loading: false,
            load_task: Task::ready(()),
            load_tree_task: Task::ready(()),
            details_scroll_handle: ScrollHandle::new(),
            files_scroll_handle: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows the changes of this file or directory first, in the commits that are shown from now on.
    pub(crate) fn prefer_path(&mut self, path: RepoPath) {
        self.preferred_path = Some(path);
    }

    /// Shows another commit, or nothing. `ref_names` are the branches and tags that point to it, in
    /// the format of `git log --format=%D`.
    pub(crate) fn show(
        &mut self,
        commit: Option<Oid>,
        ref_names: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(shown) = &mut self.shown
            && Some(shown.commit) == commit
            && shown.ref_names != ref_names
        {
            shown.ref_names = ref_names.clone();
            cx.notify();
        }
        self.ref_names = ref_names;
        if self.commit == commit {
            return;
        }
        self.commit = commit;
        let Some(commit) = commit else {
            self.clear(cx);
            return;
        };

        let git = self.git.clone();
        let is_moving = std::mem::replace(&mut self.is_loading, true);
        self.load_task = cx.spawn_in(window, async move |this, cx| {
            if is_moving {
                cx.background_executor().timer(LOAD_DELAY).await;
            }
            let loaded = load_commit(commit, &git, cx).await;
            let shown = this
                .update_in(cx, |this, window, cx| {
                    this.is_loading = false;
                    match loaded {
                        Ok(loaded) => {
                            this.set_loaded(commit, loaded, window, cx);
                            true
                        }
                        Err(error) => {
                            this.clear(cx);
                            this.error =
                                Some(format!("The commit cannot be shown: {error}").into());
                            false
                        }
                    }
                })
                .log_err();
            if shown == Some(true) {
                Self::load_parents(&this, commit, &git, cx).await.log_err();
                Self::load_line_counts(&this, cx).await.log_err();
            }
        });
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.is_loading = false;
        self.load_task = Task::ready(());
        self.load_tree_task = Task::ready(());
        self.shown = None;
        self.error = None;
        self.tree_commit = None;
        self.tree_error = None;
        for list in [&self.changes, &self.tree] {
            list.update(cx, |list, cx| list.set_files(Vec::new(), Vec::new(), cx));
        }
        for pane in [&self.diff, &self.file] {
            pane.update(cx, |pane, cx| pane.clear(cx));
        }
        cx.notify();
    }

    fn set_loaded(
        &mut self,
        commit: Oid,
        loaded: LoadedCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LoadedCommit {
            details,
            files,
            old_paths,
        } = loaded;
        let languages = self
            .git
            .workspace
            .read_with(cx, |workspace, cx| {
                workspace.project().read(cx).languages().clone()
            })
            .log_err();
        let text = details.message.trim().to_string();
        let message = cx.new(|cx| Markdown::new(text.into(), languages, None, cx));
        let remote = self
            .git
            .repository
            .upgrade()
            .and_then(|repository| remote(&repository, cx));

        let paths = files.iter().map(|file| file.path.clone()).collect();
        let preferred = self
            .preferred_path
            .as_ref()
            .and_then(|path| files.iter().position(|file| file.path.starts_with(path)));
        let statuses = files
            .iter()
            .map(|file| file_status(file, &old_paths))
            .collect();
        let list_old_paths = old_paths.clone();
        self.error = None;
        self.shown = Some(ShownCommit {
            commit,
            details,
            ref_names: self.ref_names.clone(),
            parents: Vec::new(),
            message,
            remote,
            files,
            old_paths,
            line_counts: Vec::new(),
        });
        self.details_scroll_handle
            .set_offset(Point::new(px(0.), px(0.)));
        self.files_scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
        let has_selection = self.changes.update(cx, |list, cx| {
            list.collapsed.clear();
            list.old_paths = list_old_paths;
            list.commit = Some(commit);
            list.set_files(paths, statuses, cx);
            match preferred {
                Some(index) => {
                    list.reveal(index, window, cx);
                    list.select(index, cx);
                }
                None => list.select_first(&SelectFirst, window, cx),
            }
            list.selected.is_some()
        });
        if !has_selection {
            self.diff.update(cx, |diff, cx| diff.clear(cx));
        }
        self.load_tree_if_shown(window, cx);
        cx.notify();
    }

    async fn load_line_counts(
        this: &gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncWindowContext,
    ) -> Result<()> {
        let files = this.read_with(cx, |this, _| {
            this.shown.as_ref().map(|shown| shown.files.clone())
        })?;
        let Some(files) = files else {
            return Ok(());
        };
        let line_counts = cx
            .background_spawn(async move { files.iter().map(|file| count_lines(file)).collect() })
            .await;
        this.update(cx, |this, cx| {
            if let Some(shown) = &mut this.shown {
                shown.line_counts = line_counts;
                cx.notify();
            }
        })
    }

    async fn load_parents(
        this: &gpui::WeakEntity<Self>,
        commit: Oid,
        git: &GitContext,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let state = git.repository.update(cx, |repository, cx| {
            repository.fetch_commit_data(commit, true, cx).clone()
        })?;
        let data: Arc<CommitData> = match state {
            CommitDataState::Loaded(data) => data,
            CommitDataState::Loading(Some(receiver)) => {
                receiver.await.context("the parents could not be loaded")?
            }
            CommitDataState::Loading(None) => return Ok(()),
        };
        this.update(cx, |this, cx| {
            if let Some(shown) = &mut this.shown {
                shown.parents = data.parents.to_vec();
                if git.stash_at(commit, cx).is_some() {
                    shown.parents.truncate(1);
                }
                cx.notify();
            }
        })
    }

    fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.load_tree_if_shown(window, cx);
        cx.notify();
    }

    fn load_tree_if_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(commit) = self.shown.as_ref().map(|shown| shown.commit) else {
            return;
        };
        if self.tab != Tab::FileTree || self.tree_commit == Some(commit) {
            return;
        }
        self.tree_commit = Some(commit);
        let repository = self.git.repository.clone();
        self.load_tree_task = cx.spawn_in(window, async move |this, cx| {
            let files = async {
                let files = repository
                    .update(cx, |repository, _| repository.files_at(commit.to_string()))?
                    .await??;
                anyhow::Ok(
                    cx.background_spawn(async move {
                        let directories = directories(&files);
                        (files, directories)
                    })
                    .await,
                )
            }
            .await;
            this.update_in(cx, |this, window, cx| {
                match files {
                    Ok((files, directories)) => {
                        this.tree_error = None;
                        this.set_tree(commit, files, directories, window, cx);
                    }
                    Err(error) => {
                        this.tree_error =
                            Some(format!("The files cannot be listed: {error}").into());
                    }
                }
                cx.notify();
            })
            .log_err();
        });
    }

    /// Shows the files of a commit. Directories that were expanded stay so.
    fn set_tree(
        &mut self,
        commit: Oid,
        files: Vec<RepoPath>,
        mut directories: HashSet<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.tree.update(cx, |list, cx| {
            let selected = list.selected_path().cloned();
            directories.retain(|directory| !list.expanded.contains(directory));
            list.collapsed = directories;
            list.commit = Some(commit);
            list.set_files(files, Vec::new(), cx);
            let index = selected.and_then(|path| list.paths.iter().position(|it| *it == path));
            list.selected = index;
            index.and_then(|index| list.paths.get(index).cloned())
        });
        self.file.update(cx, |file, cx| match selected {
            Some(path) => file.show(FileDiffSource::FileAt { commit, path }, window, cx),
            None => file.clear(cx),
        });
    }

    fn show_change(&mut self, event: &FileListEvent, window: &mut Window, cx: &mut Context<Self>) {
        let FileListEvent::Select(index) = event;
        let Some(shown) = &self.shown else {
            return;
        };
        let Some(file) = shown.files.get(*index) else {
            return;
        };
        let source = FileDiffSource::Commit {
            commit: shown.commit,
            file: file.clone(),
        };
        self.diff
            .update(cx, |diff, cx| diff.show(source, window, cx));
    }

    fn show_file(&mut self, event: &FileListEvent, window: &mut Window, cx: &mut Context<Self>) {
        let FileListEvent::Select(index) = event;
        let (Some(commit), Some(path)) = (
            self.tree_commit,
            self.tree.read(cx).paths.get(*index).cloned(),
        ) else {
            return;
        };
        self.file.update(cx, |file, cx| {
            file.show(FileDiffSource::FileAt { commit, path }, window, cx)
        });
    }

    /// Shows what the commit has changed in a file.
    fn open_change(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Changes, window, cx);
        self.changes.update(cx, |list, cx| {
            list.reveal(index, window, cx);
            list.select(index, cx);
            window.focus(&list.focus_handle, cx);
        });
    }

    fn open_in_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else {
            return;
        };
        CommitView::open(
            shown.commit.to_string(),
            self.git.repository.clone(),
            self.git.workspace.clone(),
            CommitViewOptions::default(),
            window,
            cx,
        );
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let selected_background = colors.element_selected;
        let hover_background = colors.element_hover;
        h_flex()
            .flex_none()
            .h(px(32.))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(colors.border_variant)
            .children(Tab::ALL.into_iter().map(|tab| {
                let is_active = self.tab == tab;
                div()
                    .id(tab.label())
                    .px_3()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .map(|this| {
                        if is_active {
                            this.bg(selected_background)
                        } else {
                            this.hover(|style| style.bg(hover_background))
                        }
                    })
                    .child(
                        Label::new(tab.label())
                            .size(LabelSize::Small)
                            .weight(FontWeight::MEDIUM)
                            .color(if is_active {
                                Color::Default
                            } else {
                                Color::Muted
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.set_tab(tab, window, cx)))
            }))
            .child(div().flex_1())
            .child(
                IconButton::new("open-commit-in-tab", IconName::ArrowUpRight)
                    .icon_size(IconSize::Small)
                    .disabled(self.shown.is_none())
                    .tooltip(Tooltip::text("Open Commit in Tab"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_in_tab(window, cx))),
            )
            .child(Divider::vertical())
            .child(
                IconButton::new("close-commit-details", IconName::DockBottomOpen)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Hide Commit Details"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(CommitDetailsEvent::Close))),
            )
    }

    fn render_avatar(
        shown: &ShownCommit,
        size: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let email = Some(shown.details.author_email.clone()).filter(|email| !email.is_empty());
        CommitAvatar::new(&shown.details.sha, email, shown.remote.as_ref())
            .author_name(shown.details.author_name.clone())
            .size(size)
            .render(window, cx)
    }

    /// Renders a line that says which commit it is.
    fn render_summary(
        &self,
        shown: &ShownCommit,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let details = &shown.details;
        let subject = details.message.lines().next().unwrap_or_default();
        h_flex()
            .flex_none()
            .h(px(30.))
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(Self::render_avatar(shown, px(18.), window, cx))
            .child(
                Label::new(details.author_name.clone())
                    .size(LabelSize::Small)
                    .flex_none(),
            )
            .child(
                Label::new(shown.commit.display_short())
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .buffer_font(cx)
                    .flex_none(),
            )
            .child(
                Label::new(git_graph::format_commit_date(details.commit_timestamp, cx))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .flex_none(),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Label::new(subject.to_string())
                        .size(LabelSize::Small)
                        .weight(FontWeight::MEDIUM)
                        .truncate(),
                ),
            )
    }

    fn render_split(
        &self,
        list: AnyElement,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        h_flex()
            .id("commit-files-split")
            .flex_1()
            .min_h_0()
            .w_full()
            .items_start()
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedListHandle>, _, cx| {
                    let bounds = event.bounds;
                    let ratio = (event.event.position.x - bounds.left()) / bounds.size.width;
                    this.list_ratio = ratio.clamp(0.1, 0.9);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .w(relative(self.list_ratio))
                    .min_w(px(160.))
                    .overflow_hidden()
                    .child(list),
            )
            .child(
                div()
                    .relative()
                    .h_full()
                    .flex_none()
                    .w(px(1.))
                    .bg(cx.theme().colors().border_variant)
                    .child(
                        deferred(
                            div()
                                .id("commit-files-resize-handle")
                                .absolute()
                                .left(-RESIZE_HANDLE_WIDTH / 2.)
                                .w(RESIZE_HANDLE_WIDTH)
                                .h_full()
                                .cursor_col_resize()
                                .block_mouse_except_scroll()
                                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                    if event.click_count() >= 2 {
                                        this.list_ratio = DEFAULT_LIST_RATIO;
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }))
                                .on_drag(DraggedListHandle, |_, _, _, cx| cx.new(|_| gpui::Empty)),
                        )
                        .with_priority(0),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "commit-file-content".into())
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .child(content),
            )
    }

    fn render_changes(
        &self,
        shown: &ShownCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = if shown.files.is_empty() {
            render_message("The commit has not changed any files".into())
        } else {
            self.render_split(
                self.changes.clone().into_any_element(),
                self.diff.clone().into_any_element(),
                cx,
            )
            .into_any_element()
        };
        v_flex()
            .size_full()
            .child(self.render_summary(shown, window, cx))
            .child(content)
            .into_any_element()
    }

    /// Loads what failed to load once more.
    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tree_error.take().is_some() {
            self.tree_commit = None;
            self.load_tree_if_shown(window, cx);
        } else if let Some(commit) = self.commit.take() {
            self.show(Some(commit), self.ref_names.clone(), window, cx);
        }
        cx.notify();
    }

    fn render_error(&self, error: SharedString, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .items_center()
            .justify_center()
            .child(Label::new(error).size(LabelSize::Small).color(Color::Muted))
            .child(
                Button::new("retry", "Try Again")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Outlined)
                    .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
            )
            .into_any_element()
    }

    fn render_file_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(error) = &self.tree_error {
            return self.render_error(error.clone(), cx);
        }
        let content = if self.tree.read(cx).selected.is_some() {
            self.file.clone().into_any_element()
        } else {
            render_message("Select a file to see its content".into())
        };
        v_flex()
            .size_full()
            .child(self.render_split(self.tree.clone().into_any_element(), content, cx))
            .into_any_element()
    }

    fn render_commit(
        &self,
        shown: &ShownCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file_count = shown.files.len();
        let title = match file_count {
            1 => "1 Changed File".to_string(),
            count => format!("{count} Changed Files"),
        };
        let (added, removed) = shown
            .line_counts
            .iter()
            .fold((0, 0), |(added, removed), counts| {
                (added + counts.0, removed + counts.1)
            });
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .relative()
                    .flex_none()
                    .max_h(relative(0.6))
                    .w_full()
                    .child(
                        div()
                            .id("commit-details")
                            .debug_selector(|| "commit-details".into())
                            .w_full()
                            .min_h_0()
                            .p_3()
                            .overflow_y_scroll()
                            .track_scroll(&self.details_scroll_handle)
                            .child(self.render_details(shown, window, cx)),
                    )
                    .vertical_scrollbar_for(&self.details_scroll_handle, window, cx),
            )
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(Label::new(title).size(LabelSize::Small).color(Color::Muted))
                    .when(added + removed > 0, |this| {
                        this.child(DiffStat::new("commit-lines", added, removed))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list(
                            "commit-files",
                            file_count,
                            cx.processor(Self::render_changed_files),
                        )
                        .track_scroll(&self.files_scroll_handle)
                        .size_full(),
                    )
                    .vertical_scrollbar_for(&self.files_scroll_handle, window, cx),
            )
            .into_any_element()
    }

    fn render_details(
        &self,
        shown: &ShownCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let details = &shown.details;
        let sha = shown.commit.to_string();
        let markdown_style = MarkdownStyle {
            soft_break_as_hard_break: true,
            ..editor::hover_markdown_style(window, cx)
        };
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(Self::render_avatar(shown, px(32.), window, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(Label::new(details.author_name.clone()))
                                    .child(
                                        Label::new(details.author_email.clone())
                                            .size(LabelSize::Small)
                                            .color(Color::Muted)
                                            .truncate(),
                                    ),
                            )
                            .child(
                                Label::new(git_graph::format_commit_date(
                                    details.commit_timestamp,
                                    cx,
                                ))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                            ),
                    ),
            )
            .when(is_committed_by_another(details), |this| {
                let committer = &details.committer;
                this.child(render_field(
                    "Committer",
                    h_flex()
                        .gap_2()
                        .child(Label::new(committer.name.clone()).size(LabelSize::Small))
                        .child(
                            Label::new(committer.email.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                        .child(
                            Label::new(git_graph::format_commit_date(committer.timestamp, cx))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                ))
            })
            .when(!shown.ref_names.is_empty(), |this| {
                this.child(render_field(
                    "Refs",
                    h_flex().gap_1().flex_wrap().children(
                        shown
                            .ref_names
                            .iter()
                            .filter(|name| !name.ends_with("/HEAD"))
                            .map(|name| git_graph::render_plain_ref_chip(name, cx)),
                    ),
                ))
            })
            .child(render_field(
                "Commit",
                Button::new("commit-sha", sha.clone())
                    .label_size(LabelSize::Small)
                    .truncate(true)
                    .tooltip(Tooltip::text("Copy Commit SHA"))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()))
                    }),
            ))
            .when(!shown.parents.is_empty(), |this| {
                let parents = shown.parents.iter().enumerate().map(|(index, parent)| {
                    let parent = *parent;
                    Button::new(("parent", index), parent.display_short())
                        .label_size(LabelSize::Small)
                        .color(Color::Accent)
                        .tooltip(Tooltip::text("Go to Commit"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(CommitDetailsEvent::SelectCommit(parent))
                        }))
                });
                this.child(render_field("Parents", h_flex().gap_1().children(parents)))
            })
            .child(
                div()
                    .w_full()
                    .pt_1()
                    .text_sm()
                    .child(MarkdownElement::new(shown.message.clone(), markdown_style)),
            )
    }

    fn render_changed_files(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(shown) = &self.shown else {
            return Vec::new();
        };
        range
            .filter_map(|index| {
                let file = shown.files.get(index)?;
                let line_counts = shown.line_counts.get(index).copied();
                let icon = FileIcons::get_icon(file.path.as_std_path(), cx)
                    .map_or_else(|| Icon::new(IconName::File), Icon::from);
                let path = file.path.as_unix_str().to_string();
                Some(
                    TreeRow::new(("commit-file", index), 0, Chevron::Omitted)
                        .render(cx)
                        .child(tree_icon(icon.color(Color::Muted)))
                        .child(
                            tree_names()
                                .child(tree_label(path).truncate_start().when(
                                    file.status() == CommitFileStatus::Deleted,
                                    Label::strikethrough,
                                ))
                                .children(shown.old_paths.get(&file.path).map(|path| {
                                    tree_detail(format!("from {}", path.as_unix_str()))
                                        .truncate_start()
                                })),
                        )
                        .children(
                            line_counts
                                .filter(|(added, removed)| added + removed > 0)
                                .map(|(added, removed)| {
                                    DiffStat::new(("file-lines", index), added, removed)
                                }),
                        )
                        .child(tree_status(file_status(file, &shown.old_paths)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_change(index, window, cx)
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

fn is_committed_by_another(details: &CommitDetails) -> bool {
    let committer = &details.committer;
    !committer.name.is_empty()
        && (committer.name != details.author_name || committer.email != details.author_email)
}

fn render_message(message: SharedString) -> AnyElement {
    h_flex()
        .size_full()
        .p_4()
        .justify_center()
        .child(
            Label::new(message)
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
        .into_any_element()
}

fn render_field(name: &'static str, content: impl IntoElement) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .flex_none()
                .w(px(56.))
                .child(Label::new(name).size(LabelSize::Small).color(Color::Muted)),
        )
        .child(div().flex_1().min_w_0().child(content))
}

fn file_status(file: &CommitFile, old_paths: &OldPaths) -> FileStatus {
    let index_status = match file.status() {
        CommitFileStatus::Modified if old_paths.contains_key(&file.path) => StatusCode::Renamed,
        CommitFileStatus::Added => StatusCode::Added,
        CommitFileStatus::Deleted => StatusCode::Deleted,
        CommitFileStatus::Modified => StatusCode::Modified,
    };
    FileStatus::Tracked(TrackedStatus {
        index_status,
        worktree_status: StatusCode::Unmodified,
    })
}

fn count_lines(file: &CommitFile) -> (usize, usize) {
    let old_text = file.old_text.as_deref().unwrap_or_default();
    let new_text = file.new_text.as_deref().unwrap_or_default();
    line_diff(old_text, new_text)
        .into_iter()
        .fold((0, 0), |(added, removed), (old, new)| {
            (added + new.len(), removed + old.len())
        })
}

fn remote(repository: &Entity<Repository>, cx: &mut App) -> Option<GitRemote> {
    let url = repository.read(cx).default_remote_url()?;
    let registry = GitHostingProviderRegistry::default_global(cx);
    let (host, parsed) = parse_git_remote_url(registry, &url)?;
    Some(GitRemote {
        host,
        owner: parsed.owner.into(),
        repo: parsed.repo.into(),
    })
}

/// Lists the paths of all directories that contain something.
fn directories(files: &[RepoPath]) -> HashSet<SharedString> {
    let mut directories = HashSet::default();
    for file in files {
        let path = file.as_unix_str();
        for (end, _) in path.rmatch_indices('/') {
            if !directories.insert(SharedString::from(path[..end].to_string())) {
                break;
            }
        }
    }
    directories
}

async fn load_commit(
    commit: Oid,
    git: &GitContext,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<LoadedCommit> {
    let (details, diff) = git.repository.update(cx, |repository, cx| {
        (
            repository.show_commit(commit.to_string(), cx),
            repository.load_commit_diff(commit.to_string(), false, cx),
        )
    })?;
    let (details, diff) = futures::try_join!(details, diff)?;
    let (files, old_paths) = cx
        .background_spawn(async move { join_renamed_files(diff.files) })
        .await;
    Ok(LoadedCommit {
        details,
        files,
        old_paths,
    })
}

/// Turns each deleted file that was added under another name into a change of the added one.
fn join_renamed_files(mut files: Vec<CommitFile>) -> (Vec<Arc<CommitFile>>, OldPaths) {
    let texts_of = |status: CommitFileStatus| {
        let files = files.iter().enumerate();
        files
            .filter(|(_, file)| !file.is_binary && file.status() == status)
            .filter_map(|(index, file)| {
                let text = file.old_text.as_deref().or(file.new_text.as_deref())?;
                Some((index, text))
            })
            .unzip::<usize, &str, Vec<_>, Vec<_>>()
    };
    let (deleted, old_texts) = texts_of(CommitFileStatus::Deleted);
    let (added, new_texts) = texts_of(CommitFileStatus::Added);
    let renames = find_renames(&old_texts, &new_texts);

    let mut old_paths = OldPaths::default();
    let mut joined = HashSet::default();
    for (old, new) in renames {
        let (old, new) = (deleted[old], added[new]);
        let old_text = files[old].old_text.take();
        let old_path = files[old].path.clone();
        files[new].old_text = old_text;
        old_paths.insert(files[new].path.clone(), old_path);
        joined.insert(old);
    }
    let files = files
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !joined.contains(index))
        .map(|(_, file)| Arc::new(file))
        .collect();
    (files, old_paths)
}

impl EventEmitter<CommitDetailsEvent> for CommitDetailsPane {}

impl Focusable for CommitDetailsPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommitDetailsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown.take();
        let content = match (&shown, &self.error) {
            (Some(shown), _) => match self.tab {
                Tab::Commit => self.render_commit(shown, window, cx),
                Tab::Changes => self.render_changes(shown, window, cx),
                Tab::FileTree => self.render_file_tree(cx),
            },
            (None, Some(error)) => self.render_error(error.clone(), cx),
            (None, None) if self.is_loading => gpui::Empty.into_any_element(),
            (None, None) => render_message("No commit is selected".into()),
        };
        self.shown = shown;
        v_flex()
            .key_context("GitCommitDetails")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().editor_background)
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().w_full().child(content))
    }
}

enum FileListEvent {
    /// The file at this place of the paths was selected.
    Select(usize),
}

/// Lists files as a tree or by their paths.
struct FileList {
    git: GitContext,
    /// The commit that the files belong to.
    commit: Option<Oid>,
    paths: Vec<RepoPath>,
    /// What happened to the files. Empty if nothing did.
    statuses: Vec<FileStatus>,
    old_paths: OldPaths,
    is_tree: bool,
    collapsed: HashSet<SharedString>,
    /// The directories that the user has expanded.
    expanded: HashSet<SharedString>,
    filter: Entity<Editor>,
    rows: Vec<FileTreeRow>,
    /// The place of the selected file in the paths.
    selected: Option<usize>,
    scroll_handle: UniformListScrollHandle,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    focus_handle: FocusHandle,
    _filter_subscription: Subscription,
}

impl EventEmitter<FileListEvent> for FileList {}

impl FileList {
    fn new(git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = filter_editor(window, cx);
        let filter_subscription = cx.subscribe(&filter, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                this.update_rows(cx);
            }
        });
        Self {
            git,
            commit: None,
            paths: Vec::new(),
            statuses: Vec::new(),
            old_paths: OldPaths::default(),
            is_tree: true,
            collapsed: HashSet::default(),
            expanded: HashSet::default(),
            filter,
            rows: Vec::new(),
            selected: None,
            scroll_handle: UniformListScrollHandle::new(),
            context_menu: None,
            focus_handle: cx.focus_handle(),
            _filter_subscription: filter_subscription,
        }
    }

    fn set_files(
        &mut self,
        paths: Vec<RepoPath>,
        statuses: Vec<FileStatus>,
        cx: &mut Context<Self>,
    ) {
        self.paths = paths;
        self.statuses = statuses;
        self.selected = None;
        self.context_menu = None;
        self.update_rows(cx);
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).text(cx).trim().to_lowercase();
        let indices = self
            .paths
            .iter()
            .enumerate()
            .filter(|(_, path)| {
                filter.is_empty() || path.as_unix_str().to_lowercase().contains(&filter)
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if self.is_tree {
            let none = HashSet::default();
            let collapsed = if filter.is_empty() {
                &self.collapsed
            } else {
                &none
            };
            let paths = indices.iter().map(|index| &self.paths[*index]);
            self.rows = file_tree_rows(paths, collapsed);
            for row in &mut self.rows {
                if let FileTreeRow::File { index, .. } = row {
                    *index = indices[*index];
                }
            }
        } else {
            self.rows = indices
                .into_iter()
                .map(|index| FileTreeRow::File {
                    index,
                    name: self.paths[index]
                        .file_name()
                        .unwrap_or_default()
                        .to_string()
                        .into(),
                    depth: 0,
                })
                .collect();
        }
        cx.notify();
    }

    fn selected_path(&self) -> Option<&RepoPath> {
        self.paths.get(self.selected?)
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        if let Some(row) = self.row_of(index) {
            self.scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.emit(FileListEvent::Select(index));
        cx.notify();
    }

    fn row_of(&self, file: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, FileTreeRow::File { index, .. } if *index == file))
    }

    /// Makes sure that a file is listed.
    fn reveal(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.paths.get(index).cloned() else {
            return;
        };
        self.collapsed.retain(|directory| {
            !path
                .as_unix_str()
                .strip_prefix(directory.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        });
        self.update_rows(cx);
        if self.row_of(index).is_none() {
            self.filter
                .update(cx, |filter, cx| filter.set_text("", window, cx));
            self.update_rows(cx);
        }
    }

    fn toggle_directory(&mut self, path: SharedString, cx: &mut Context<Self>) {
        if self.collapsed.remove(&path) {
            self.expanded.insert(path);
        } else {
            self.expanded.remove(&path);
            self.collapsed.insert(path);
        }
        self.update_rows(cx);
    }

    /// Selects the nearest file after or before the selected one.
    fn select_neighbor(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let file_at = |row: &FileTreeRow| match row {
            FileTreeRow::File { index, .. } => Some(*index),
            FileTreeRow::Directory { .. } => None,
        };
        let row = self.selected.and_then(|index| self.row_of(index));
        let index = match (row, is_next) {
            (Some(row), true) => self.rows[row + 1..].iter().find_map(file_at),
            (Some(row), false) => self.rows[..row].iter().rev().find_map(file_at),
            (None, true) => self.rows.iter().find_map(file_at),
            (None, false) => self.rows.iter().rev().find_map(file_at),
        };
        if let Some(index) = index {
            self.select(index, cx);
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.select_neighbor(true, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.select_neighbor(false, cx);
    }

    fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.select_neighbor(true, cx);
    }

    fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.select_neighbor(false, cx);
    }

    fn add_to_agent(&mut self, _: &AddToAgent, window: &mut Window, cx: &mut Context<Self>) {
        match (self.commit, self.selected_path().cloned()) {
            (Some(commit), Some(path)) => {
                agent_context::add_commit(commit, Some(path), &self.git, window, cx)
            }
            _ => cx.propagate(),
        }
    }

    fn deploy_context_menu(
        &mut self,
        path: RepoPath,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let commit = self.commit;
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            add_file_entries(menu, path, commit, git)
        });
        let focus_handle = menu.focus_handle(cx);
        window.focus(&focus_handle, cx);
        let subscription =
            cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
                if menu.focus_handle(cx).contains_focused(window, cx) {
                    window.focus(&this.focus_handle, cx);
                }
                this.context_menu = None;
                cx.notify();
            });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_focused = self.focus_handle.is_focused(window);
        range
            .filter_map(|row| {
                Some(match self.rows.get(row)?.clone() {
                    FileTreeRow::Directory {
                        path,
                        name,
                        depth,
                        is_expanded,
                    } => Self::render_directory(row, path, name, depth, is_expanded, cx),
                    FileTreeRow::File { index, name, depth } => {
                        self.render_file(row, index, name, depth, is_focused, cx)
                    }
                })
            })
            .collect()
    }

    fn render_directory(
        row: usize,
        path: SharedString,
        name: SharedString,
        depth: usize,
        is_expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folder = FileIcons::get_folder_icon(is_expanded, std::path::Path::new(&*path), cx)
            .map_or_else(|| FileIcons::folder(is_expanded, cx), Icon::from);
        TreeRow::new(("directory", row), depth, Chevron::new(is_expanded))
            .render(cx)
            .child(tree_icon(folder.color(Color::Accent)))
            .child(tree_names().child(tree_label(name)))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.toggle_directory(path.clone(), cx);
            }))
            .into_any_element()
    }

    fn render_file(
        &self,
        row: usize,
        index: usize,
        name: SharedString,
        depth: usize,
        is_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(path) = self.paths.get(index).cloned() else {
            return gpui::Empty.into_any_element();
        };
        let icon = FileIcons::get_icon(path.as_std_path(), cx)
            .map(Icon::from)
            .unwrap_or_else(|| Icon::new(IconName::File));
        let directory = path
            .parent()
            .filter(|_| !self.is_tree)
            .map(|directory| SharedString::from(directory.as_unix_str().to_string()));
        let old_path = self.old_paths.get(&path);
        let old_name = old_path.map(|old_path| {
            let is_same_directory = old_path.parent() == path.parent();
            let name = old_path.file_name().filter(|_| is_same_directory);
            name.unwrap_or(old_path.as_unix_str()).to_string()
        });
        let tooltip = SharedString::from(match old_path {
            Some(old_path) => format!("{}\nfrom {}", path.as_unix_str(), old_path.as_unix_str()),
            None => path.as_unix_str().to_string(),
        });
        let chevron = if self.is_tree {
            Chevron::Blank
        } else {
            Chevron::Omitted
        };
        let status = self.statuses.get(index).copied();
        TreeRow::new(("file", row), depth, chevron)
            .selection(self.selected == Some(index), is_focused)
            .render(cx)
            .child(tree_icon(icon.color(Color::Muted)))
            .child(
                tree_names()
                    .child(tree_label(name).when(
                        status.is_some_and(FileStatus::is_deleted),
                        Label::strikethrough,
                    ))
                    .children(old_name.map(|name| tree_detail(format!("from {name}"))))
                    .children(directory.map(tree_detail)),
            )
            .children(status.map(tree_status))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.deploy_context_menu(path.clone(), event.position, window, cx);
                }),
            )
            .tooltip(Tooltip::text(tooltip))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.select(index, cx);
            }))
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_none()
            .h(px(28.))
            .px_2()
            .gap_1p5()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(render_filter_field(&self.filter, cx))
            .child(
                IconButton::new("toggle-tree", IconName::ListTree)
                    .icon_size(IconSize::Small)
                    .toggle_state(self.is_tree)
                    .tooltip(Tooltip::text(if self.is_tree {
                        "Show as List"
                    } else {
                        "Show as Tree"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.is_tree = !this.is_tree;
                        this.update_rows(cx);
                    })),
            )
    }
}

fn add_file_entries(
    menu: ContextMenu,
    path: RepoPath,
    commit: Option<Oid>,
    git: GitContext,
) -> ContextMenu {
    let relative_path = path.as_unix_str().to_string();
    let absolute_path = {
        let (git, path) = (git.clone(), path.clone());
        move |cx: &App| {
            let repository = git.repository.upgrade()?;
            let path = repository.read(cx).repo_path_to_abs_path(&path);
            Some(path.to_string_lossy().to_string())
        }
    };
    let open_file = {
        let (git, path) = (git.clone(), path.clone());
        move |window: &mut Window, cx: &mut App| open_file(&path, &git, window, cx)
    };
    let (git_for_agent, path_for_agent) = (git.clone(), path.clone());
    menu.entry("Open File", None, open_file)
        .entry("File History", None, move |window, cx| {
            show_history(path.clone(), &git, window, cx)
        })
        .separator()
        .when_some(commit, |menu, commit| {
            menu.entry(
                "Add to Agent",
                Some(Box::new(AddToAgent)),
                move |window, cx| {
                    let path = Some(path_for_agent.clone());
                    agent_context::add_commit(commit, path, &git_for_agent, window, cx)
                },
            )
        })
        .entry("Copy Path", None, move |_, cx| {
            if let Some(path) = absolute_path(cx) {
                cx.write_to_clipboard(ClipboardItem::new_string(path));
            }
        })
        .entry("Copy Relative Path", None, move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(relative_path.clone()))
        })
}

/// Opens the current version of a file.
fn open_file(path: &RepoPath, git: &GitContext, window: &mut Window, cx: &mut App) {
    use workspace::notifications::DetachAndPromptErr as _;

    let project_path = git
        .repository
        .upgrade()
        .and_then(|repository| repository.read(cx).repo_path_to_project_path(path, cx));
    let Some(project_path) = project_path else {
        return;
    };
    let task = git.workspace.update(cx, |workspace, cx| {
        workspace.open_path(project_path, None, true, window, cx)
    });
    if let Some(task) = task.log_err() {
        task.detach_and_prompt_err("Cannot open the file", window, cx, |error, _, _| {
            Some(error.to_string())
        });
    }
}

fn show_history(path: RepoPath, git: &GitContext, window: &mut Window, cx: &mut App) {
    let Some(repository) = git.repository.upgrade() else {
        return;
    };
    let repository_id = repository.read(cx).id;
    git.workspace
        .update(cx, |workspace, cx| {
            let git_store = workspace.project().read(cx).git_store().clone();
            git_graph::open_or_reuse_graph(
                workspace,
                repository_id,
                git_store,
                LogSource::Path(path),
                None,
                window,
                cx,
            );
        })
        .log_err();
}

impl Focusable for FileList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FileList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitFileList")
            .on_action(cx.listener(Self::add_to_agent))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .size_full()
            .child(self.render_toolbar(cx))
            .children(render_no_matches(&self.filter, self.rows.is_empty(), cx))
            .child(
                div()
                    .debug_selector(|| "commit-file-list".into())
                    .track_focus(&self.focus_handle)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list("files", self.rows.len(), cx.processor(Self::render_rows))
                            .with_decoration(tree_guides(
                                cx.entity(),
                                |this, range| row_depths(&this.rows, range),
                                |this| {
                                    let row = this.row_of(this.selected?)?;
                                    Some((row, this.rows.get(row)?.depth()))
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
mod tests {
    use super::*;
    use crate::file_diff_pane::tests::{commit_file, open_repository};
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).expect("should be valid")
    }

    fn loaded(commit: Oid, message: &str, files: Vec<CommitFile>) -> LoadedCommit {
        LoadedCommit {
            details: CommitDetails {
                sha: commit.to_string().into(),
                message: message.to_string().into(),
                author_name: "Ann".into(),
                ..Default::default()
            },
            files: files.into_iter().map(Arc::new).collect(),
        }
    }

    fn outline(list: &FileList) -> Vec<String> {
        list.rows
            .iter()
            .map(|row| {
                let label = match row {
                    FileTreeRow::Directory {
                        name, is_expanded, ..
                    } => format!("{} {name}", if *is_expanded { "v" } else { ">" }),
                    FileTreeRow::File { index, name, .. } if list.selected == Some(*index) => {
                        format!("{name} <-")
                    }
                    FileTreeRow::File { name, .. } => name.to_string(),
                };
                format!("{}{label}", "  ".repeat(row.depth()))
            })
            .collect()
    }

    /// The fake repository has no changes in its commits, so they are handed over directly.
    fn set_loaded(
        pane: &Entity<CommitDetailsPane>,
        commit: Oid,
        files: Vec<CommitFile>,
        cx: &mut VisualTestContext,
    ) {
        pane.update_in(cx, |pane, window, cx| {
            pane.commit = Some(commit);
            let message = format!("Subject\n\n{}", "Line\n".repeat(100));
            pane.set_loaded(commit, loaded(commit, &message, files), window, cx)
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_changed_files(cx: &mut TestAppContext) {
        let (_, git, cx) = open_repository(json!({}), cx).await;
        let (pane, cx) = cx.add_window_view(|window, cx| CommitDetailsPane::new(git, window, cx));
        let changes =
            |cx: &VisualTestContext| pane.read_with(cx, |pane, cx| outline(pane.changes.read(cx)));
        let diff =
            |cx: &VisualTestContext| pane.read_with(cx, |pane, cx| pane.diff.read(cx).outline(cx));

        set_loaded(
            &pane,
            oid(1),
            vec![
                commit_file("a.txt", Some("one\n"), Some("two\n")),
                commit_file("src/new.rs", None, Some("new\n")),
                commit_file("src/old.rs", Some("old\n"), None),
            ],
            cx,
        );
        assert_eq!(changes(cx), ["v src", "  new.rs <-", "  old.rs", "a.txt"]);
        assert_eq!(diff(cx), "new\n");

        let list = pane.read_with(cx, |pane, _| pane.changes.clone());
        list.update_in(cx, |list, window, cx| window.focus(&list.focus_handle, cx));
        for _ in 0..3 {
            cx.dispatch_action(SelectNext);
        }
        cx.run_until_parked();
        assert_eq!(changes(cx), ["v src", "  new.rs", "  old.rs", "a.txt <-"]);
        assert_eq!(diff(cx), "one\ntwo\n");

        list.update_in(cx, |list, window, cx| {
            list.filter
                .update(cx, |filter, cx| filter.set_text("OLD", window, cx));
        });
        cx.run_until_parked();
        assert_eq!(changes(cx), ["v src", "  old.rs"]);

        pane.update_in(cx, |pane, window, cx| pane.open_change(1, window, cx));
        cx.run_until_parked();
        assert_eq!(changes(cx), ["v src", "  new.rs <-", "  old.rs", "a.txt"]);
        assert_eq!(diff(cx), "new\n");

        for tab in Tab::ALL {
            pane.update_in(cx, |pane, window, cx| pane.set_tab(tab, window, cx));
            cx.run_until_parked();
            let selectors: &[&'static str] = match tab {
                Tab::Commit => &["commit-details"],
                Tab::Changes | Tab::FileTree => &["commit-file-list", "commit-file-content"],
            };
            for selector in selectors {
                let bounds = cx.debug_bounds(selector).expect("should be drawn");
                assert!(bounds.size.height > px(300.), "{tab:?}: {bounds:?}");
                if tab == Tab::Commit {
                    assert!(bounds.size.height < px(700.), "{bounds:?}");
                }
            }
        }

        let line_counts = [("a\nb\n", "a\nc\nd\n"), ("", "x\n")]
            .map(|(old, new)| count_lines(&commit_file("a.txt", Some(old), Some(new))));
        assert_eq!(line_counts, [(2, 1), (1, 0)]);
    }

    #[gpui::test]
    async fn test_preferred_path(cx: &mut TestAppContext) {
        let (_, git, cx) = open_repository(json!({}), cx).await;
        let pane = cx.new_window_entity(|window, cx| CommitDetailsPane::new(git, window, cx));
        let files =
            || ["a/b.txt", "a/c.txt", "ab.txt"].map(|path| commit_file(path, None, Some(path)));
        let cases = [
            ("ab.txt", "ab.txt"),
            ("a/c.txt", "a/c.txt"),
            ("a", "a/b.txt"),
            ("renamed.txt", "a/b.txt"),
        ];
        for (byte, (preferred, expected)) in (1..).zip(cases) {
            pane.update(cx, |pane, _| {
                pane.prefer_path(RepoPath::new(preferred).expect("should be valid"))
            });
            set_loaded(&pane, oid(byte), files().into(), cx);
            pane.read_with(cx, |pane, cx| {
                let selected = pane.changes.read(cx).selected_path().cloned();
                assert_eq!(selected, RepoPath::new(expected).ok(), "{preferred}");
                assert_eq!(pane.diff.read(cx).outline(cx), expected);
            });
        }
    }

    #[gpui::test]
    async fn test_tab_stays_for_another_commit(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({}), cx).await;
        fs.set_head_for_repo(
            std::path::Path::new("/project/.git"),
            &[
                ("src/deep/a.rs", "a".into()),
                ("src/b.rs", "b".into()),
                ("readme.md", "hello".into()),
            ],
            oid(1).to_string(),
        );
        cx.run_until_parked();
        let pane = cx.new_window_entity(|window, cx| CommitDetailsPane::new(git, window, cx));
        let tree =
            |cx: &VisualTestContext| pane.read_with(cx, |pane, cx| outline(pane.tree.read(cx)));

        set_loaded(&pane, oid(1), Vec::new(), cx);
        assert_eq!(pane.read_with(cx, |pane, _| pane.tab), Tab::Changes);
        assert!(tree(cx).is_empty());

        pane.update_in(cx, |pane, window, cx| {
            pane.set_tab(Tab::FileTree, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(tree(cx), ["> src", "readme.md"]);

        let list = pane.read_with(cx, |pane, _| pane.tree.clone());
        list.update_in(cx, |list, window, cx| {
            list.toggle_directory("src".into(), cx);
            list.select_last(&SelectLast, window, cx);
        });
        cx.run_until_parked();
        let expected = ["v src", "  > deep", "  b.rs", "readme.md <-"];
        assert_eq!(tree(cx), expected);
        let file = pane.read_with(cx, |pane, cx| pane.file.read(cx).outline(cx));
        assert_eq!(file, "hello");

        set_loaded(&pane, oid(2), Vec::new(), cx);
        assert_eq!(pane.read_with(cx, |pane, _| pane.tab), Tab::FileTree);
        assert_eq!(tree(cx), expected);
    }

    #[gpui::test]
    async fn test_later_commit_wins(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({}), cx).await;
        let data = CommitData {
            sha: oid(3),
            parents: [oid(1), oid(2)].into_iter().collect(),
            author_name: "Ann".into(),
            author_email: "ann@example.com".into(),
            commit_timestamp: 0,
            subject: "Merge".into(),
            message: "Merge".into(),
        };
        fs.set_commit_data(std::path::Path::new("/project/.git"), [(data, false)]);
        let pane = cx.new_window_entity(|window, cx| CommitDetailsPane::new(git, window, cx));
        let shown = |cx: &VisualTestContext| {
            pane.read_with(cx, |pane, _| {
                pane.shown
                    .as_ref()
                    .map(|shown| (shown.commit, shown.ref_names.clone()))
            })
        };
        let show = |commit, refs: &[&'static str], cx: &mut VisualTestContext| {
            let refs = refs.iter().map(|name| SharedString::from(*name)).collect();
            pane.update_in(cx, |pane, window, cx| pane.show(commit, refs, window, cx));
        };

        show(Some(oid(1)), &["main"], cx);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some((oid(1), vec!["main".into()])));

        show(Some(oid(2)), &[], cx);
        show(Some(oid(3)), &["tag: v1"], cx);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some((oid(1), vec!["main".into()])));
        cx.executor().advance_clock(LOAD_DELAY);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some((oid(3), vec!["tag: v1".into()])));

        let parents = pane.read_with(cx, |pane, _| {
            pane.shown.as_ref().map(|shown| shown.parents.clone())
        });
        assert_eq!(parents, Some(vec![oid(1), oid(2)]));

        show(Some(oid(3)), &[], cx);
        assert_eq!(shown(cx), Some((oid(3), Vec::new())));

        show(None, &[], cx);
        assert_eq!(shown(cx), None);
    }

    #[test]
    fn test_ref_label() {
        let labels = ["HEAD -> main", "tag: v1.0", "origin/main"].map(|it| ref_label(&it.into()));
        assert_eq!(labels, ["main", "v1.0", "origin/main"]);
    }

    #[gpui::test]
    async fn test_focus(cx: &mut TestAppContext) {
        let (_, git, cx) = open_repository(json!({}), cx).await;
        let (pane, cx) = cx.add_window_view(|window, cx| CommitDetailsPane::new(git, window, cx));
        let files = || vec![commit_file("a.txt", Some("one\n"), Some("two\n"))];
        set_loaded(&pane, oid(1), files(), cx);

        let elsewhere = cx.update(|window, cx| {
            let focus_handle = cx.focus_handle();
            window.focus(&focus_handle, cx);
            focus_handle
        });
        set_loaded(&pane, oid(2), files(), cx);
        assert!(cx.update(|window, _| elsewhere.is_focused(window)));

        let list = pane.read_with(cx, |pane, _| pane.changes.clone());
        let deploy = |cx: &mut VisualTestContext| {
            list.update_in(cx, |list, window, cx| {
                let path = list.paths[0].clone();
                list.deploy_context_menu(path, Point::default(), window, cx)
            });
            cx.run_until_parked();
        };
        deploy(cx);
        cx.dispatch_action(menu::Cancel);
        cx.run_until_parked();
        list.update_in(cx, |list, window, _| {
            assert!(list.context_menu.is_none());
            assert!(list.focus_handle.is_focused(window));
        });
    }
}
