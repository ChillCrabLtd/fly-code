//! Shows the changes of a single file inside another view.

use crate::{
    commit_view::{
        CommitView, CommitViewOptions, GitBlob, build_buffer, build_buffer_diff,
        worktree_id_for_repo_path,
    },
    conflict_view::conflict_rows,
    git_operations::GitContext,
    git_panel::GitStatusEntry,
    hunk_renderers::{StagedDiffHunkRenderer, UnstagedDiffHunkRenderer},
    image_diff_view::{ImageDiffView, ImageVersion, is_image_path},
    solo_diff_view::SoloDiffView,
};
use anyhow::{Context as _, Result, anyhow};
use buffer_diff::{BufferDiff, BufferDiffEvent};
use editor::{
    DiffHunkRenderer, DiffStyleControls, Direction, Editor, EditorEvent, EditorSettings,
    HiddenDiffHunkRenderer, SelectionEffects, SoftWrap, SplittableEditor, scroll::Autoscroll,
};
use file_icons::FileIcons;
use git::{Oid, repository::RepoPath};
use gpui::{
    App, AppContext as _, AsyncWindowContext, Context, Entity, FocusHandle, Focusable,
    Subscription, Task, TextStyleRefinement, Window,
};
use language::{Buffer, BufferEvent, OffsetRangeExt as _, Point, language_settings};
use multi_buffer::{MultiBuffer, PathKey, excerpt_context_lines};
use project::{
    Project,
    git_store::{CommitFile, diff_buffer_list::DiffBase},
};
use settings::Settings as _;
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc, time::Duration};
use theme_settings::{ThemeSettings, adjusted_font_size};
use ui::{Divider, TintColor, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{
    Toast, Workspace,
    notifications::{NotificationId, NotifyTaskExt as _},
};

/// How long to wait for more edits before the working copy of a file is saved.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// What a [`FileDiffPane`] shows.
#[derive(Clone)]
pub(crate) enum FileDiffSource {
    /// The changes that a commit made to a file.
    Commit { commit: Oid, file: Arc<CommitFile> },
    /// The whole file as it was in a commit.
    FileAt { commit: Oid, path: RepoPath },
    /// The changes of the working copy that are not staged.
    Unstaged { path: RepoPath },
    /// The changes between the last commit and the index.
    Staged { path: RepoPath },
    /// The changes of a file of the working copy that had another name before.
    Rename { file: Arc<CommitFile> },
    /// The working copy of a file with conflicts, to resolve them.
    Conflict { path: RepoPath },
}

impl FileDiffSource {
    fn path(&self) -> &RepoPath {
        match self {
            Self::Commit { file, .. } | Self::Rename { file } => &file.path,
            Self::FileAt { path, .. }
            | Self::Unstaged { path }
            | Self::Staged { path }
            | Self::Conflict { path } => path,
        }
    }

    /// A commit never changes, so its contents need no comparison.
    fn is_same(&self, other: &Self) -> bool {
        let is_same_version = match (self, other) {
            (Self::Commit { commit: a, .. }, Self::Commit { commit: b, .. })
            | (Self::FileAt { commit: a, .. }, Self::FileAt { commit: b, .. }) => a == b,
            (Self::Rename { file: a }, Self::Rename { file: b }) => a == b,
            (Self::Unstaged { .. }, Self::Unstaged { .. })
            | (Self::Staged { .. }, Self::Staged { .. })
            | (Self::Conflict { .. }, Self::Conflict { .. }) => true,
            _ => false,
        };
        is_same_version && self.path() == other.path()
    }

    fn image_versions(&self) -> Vec<ImageVersion> {
        match self {
            Self::Commit { commit, .. } => {
                vec![
                    ImageVersion::ParentOf(*commit),
                    ImageVersion::Commit(*commit),
                ]
            }
            Self::FileAt { commit, .. } => vec![ImageVersion::Commit(*commit)],
            Self::Unstaged { .. } => vec![ImageVersion::Index, ImageVersion::WorkingCopy],
            Self::Staged { .. } | Self::Rename { .. } => {
                vec![ImageVersion::Head, ImageVersion::Index]
            }
            Self::Conflict { .. } => vec![ImageVersion::Head, ImageVersion::WorkingCopy],
        }
    }

    fn hunk_renderer(&self) -> Arc<dyn DiffHunkRenderer> {
        match self {
            Self::Commit { .. }
            | Self::FileAt { .. }
            | Self::Rename { .. }
            | Self::Conflict { .. } => Arc::new(HiddenDiffHunkRenderer),
            Self::Unstaged { .. } => Arc::new(UnstagedDiffHunkRenderer),
            Self::Staged { .. } => Arc::new(StagedDiffHunkRenderer),
        }
    }

    /// What to say if there is nothing to compare.
    fn empty_message(&self) -> &'static str {
        match self {
            Self::Commit { file, .. } if file.old_text != file.new_text => {
                "Only the line endings have changed"
            }
            Self::Commit { .. } | Self::Rename { .. } => "The content of the file has not changed",
            Self::FileAt { .. } | Self::Conflict { .. } => "The file is empty",
            Self::Unstaged { .. } => "There are no unstaged changes",
            Self::Staged { .. } => "There are no staged changes",
        }
    }
}

/// What was loaded for a source.
enum Loaded {
    Diff {
        display_buffer: Entity<Buffer>,
        /// The buffer of the file in the working copy, unless a commit is shown.
        working_copy: Option<Entity<Buffer>>,
        diff: Entity<BufferDiff>,
    },
    File(Entity<Buffer>),
    Conflict(Entity<Buffer>),
    Image,
    Message(SharedString),
}

struct ShownDiff {
    path_key: PathKey,
    display_buffer: Entity<Buffer>,
    working_copy: Option<Entity<Buffer>>,
    diff: Entity<BufferDiff>,
    edits: Rc<Edits>,
    _subscriptions: Vec<Subscription>,
}

/// Keeps track of who has edited the working copy of a file, to know when it can be saved.
#[derive(Default)]
struct Edits {
    /// How often the user has edited the file here.
    count: Cell<usize>,
    /// Whether the latest edit is not known to have been made here.
    is_unclaimed: Cell<bool>,
    /// Whether there are unsaved edits that were made elsewhere, such as in a tab.
    has_foreign: Cell<bool>,
}

impl Edits {
    /// Buffers report an edit before the editor in which it was made does.
    fn on_buffer_edited(&self) {
        if self.is_unclaimed.replace(true) {
            self.has_foreign.set(true);
        }
    }

    /// Returns the number of the edit.
    fn claim(&self) -> usize {
        self.is_unclaimed.set(false);
        self.count.set(self.count.get() + 1);
        self.count.get()
    }

    fn on_saved(&self) {
        self.is_unclaimed.set(false);
        self.has_foreign.set(false);
    }
}

enum Content {
    Nothing,
    /// The changes are in the diff editor, which all files share.
    Diff(ShownDiff),
    File {
        editor: Entity<Editor>,
        buffer: Entity<Buffer>,
    },
    /// The editor adds buttons that resolve the conflicts.
    Conflict {
        editor: Entity<Editor>,
        _subscription: Subscription,
    },
    Image(Entity<ImageDiffView>),
    Message(SharedString),
}

pub(crate) struct FileDiffPane {
    git: GitContext,
    /// What was asked for last. It is not shown yet while it loads.
    requested: Option<FileDiffSource>,
    shown: Option<FileDiffSource>,
    content: Content,
    /// Is created once there are changes to show.
    diff_editor: Option<Entity<SplittableEditor>>,
    showing_full_file: bool,
    /// Whether long lines are wrapped, if that differs from the settings.
    soft_wrap: Option<bool>,
    focus_handle: FocusHandle,
    load_task: Task<()>,
    _editor_subscription: Option<Subscription>,
    _focus_subscription: Subscription,
}

impl FileDiffPane {
    pub(crate) fn new(git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.entity();
        let focus_subscription = cx.observe_in(&this, window, |this, _, window, cx| {
            this.keep_focus(window, cx)
        });
        Self {
            git,
            requested: None,
            shown: None,
            content: Content::Nothing,
            diff_editor: None,
            showing_full_file: false,
            soft_wrap: None,
            focus_handle: cx.focus_handle(),
            load_task: Task::ready(()),
            _editor_subscription: None,
            _focus_subscription: focus_subscription,
        }
    }

    /// Takes the focus from the diff editor once that is not drawn anymore, such as after the last
    /// change was staged. No key binding would work otherwise.
    fn keep_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.diff_editor else {
            return;
        };
        if self.has_changes(cx) {
            return;
        }
        let editor = editor.read(cx);
        let has_focus = [Some(editor.rhs_editor()), editor.lhs_editor()]
            .into_iter()
            .flatten()
            .any(|editor| editor.focus_handle(cx).is_focused(window));
        if has_focus {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Shows something else. Nothing happens if it is shown already.
    pub(crate) fn show(
        &mut self,
        source: FileDiffSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .requested
            .as_ref()
            .is_some_and(|requested| requested.is_same(&source))
        {
            return;
        }
        self.requested = Some(source.clone());
        let git = self.git.clone();
        self.load_task = cx.spawn_in(window, async move |this, cx| {
            let loaded = load(&source, &git, cx).await.unwrap_or_else(|error| {
                Loaded::Message(
                    if error.to_string() == project::git_store::BINARY_FILE_ERROR {
                        "This is a binary file".into()
                    } else {
                        format!("Cannot be shown: {error}").into()
                    },
                )
            });
            this.update_in(cx, |this, window, cx| {
                this.set_loaded(source, loaded, window, cx)
            })
            .log_err();
        });
    }

    /// Shows nothing.
    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.load_task = Task::ready(());
        self.requested = None;
        self.shown = None;
        self.remove_content(cx);
        cx.notify();
    }

    fn remove_content(&mut self, cx: &mut Context<Self>) {
        let content = std::mem::replace(&mut self.content, Content::Nothing);
        if let (Content::Diff(shown), Some(editor)) = (content, &self.diff_editor) {
            editor.update(cx, |editor, cx| {
                editor.remove_excerpts_for_path(shown.path_key, cx)
            });
        }
    }

    fn set_loaded(
        &mut self,
        source: FileDiffSource,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_focus = self.focus_handle(cx).contains_focused(window, cx);
        self.remove_content(cx);
        let content = match loaded {
            Loaded::Message(message) => Ok(Content::Message(message)),
            Loaded::Image => self.image_content(&source, cx),
            Loaded::File(buffer) => self.file_content(buffer, window, cx),
            Loaded::Conflict(buffer) => self.conflict_content(buffer, window, cx),
            Loaded::Diff {
                display_buffer,
                working_copy,
                diff,
            } => self.diff_content(&source, display_buffer, working_copy, diff, window, cx),
        };
        self.content = content.unwrap_or_else(|error| Content::Message(error.to_string().into()));
        self.shown = Some(source);
        if matches!(self.content, Content::Diff(_)) {
            self.update_excerpts(cx);
            self.reveal_start(window, cx);
        }
        self.apply_soft_wrap(cx);
        if had_focus {
            self.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn image_content(&self, source: &FileDiffSource, cx: &mut Context<Self>) -> Result<Content> {
        let fs = self.git.workspace.read_with(cx, |workspace, cx| {
            workspace.project().read(cx).fs().clone()
        })?;
        let path = source.path().clone();
        let versions = source.image_versions();
        let git = self.git.clone();
        let view = cx.new(|cx| ImageDiffView::new(path, versions, git, fs, cx));
        Ok(Content::Image(view))
    }

    fn file_content(
        &self,
        buffer: Entity<Buffer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Content> {
        let editor = cx.new(|cx| read_only_editor(buffer.clone(), None, window, cx));
        Ok(Content::File { editor, buffer })
    }

    fn conflict_content(
        &self,
        buffer: Entity<Buffer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Content> {
        let project = self
            .git
            .workspace
            .read_with(cx, |workspace, _| workspace.project().clone())?;
        let editor = cx.new(|cx| {
            let mut editor = Editor::for_buffer(buffer.clone(), Some(project), window, cx);
            editor.set_should_serialize(false, cx);
            editor.set_show_bookmarks(false, cx);
            editor.set_show_breakpoints(false, cx);
            editor
        });
        let edits = Rc::new(Edits::default());
        edits.has_foreign.set(true);
        let subscription = cx.subscribe(&buffer, move |this, buffer, event, cx| {
            if matches!(event, BufferEvent::Edited { .. }) {
                this.save_soon(buffer, edits.clone(), cx);
            }
        });
        Ok(Content::Conflict {
            editor,
            _subscription: subscription,
        })
    }

    fn diff_content(
        &mut self,
        source: &FileDiffSource,
        display_buffer: Entity<Buffer>,
        working_copy: Option<Entity<Buffer>>,
        diff: Entity<BufferDiff>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Content> {
        let editor = self.diff_editor(window, cx)?;
        let is_editable = matches!(source, FileDiffSource::Unstaged { .. });
        editor.update(cx, |editor, cx| {
            editor.set_diff_hunk_renderer(Some(source.hunk_renderer()), cx);
            editor
                .rhs_editor()
                .update(cx, |editor, _| editor.set_read_only(!is_editable));
        });

        let edits = Rc::new(Edits::default());
        let mut subscriptions = Vec::new();
        if let Some(working_copy) = &working_copy {
            edits.has_foreign.set(working_copy.read(cx).is_dirty());
            subscriptions.push(cx.subscribe(&diff, |this, _, event: &BufferDiffEvent, cx| {
                if matches!(event, BufferDiffEvent::DiffChanged(_)) {
                    this.follow_diff(cx);
                }
            }));
            let edits = edits.clone();
            subscriptions.push(cx.subscribe(
                working_copy,
                move |this, _, event: &BufferEvent, cx| match event {
                    BufferEvent::Edited { .. } => edits.on_buffer_edited(),
                    BufferEvent::Saved | BufferEvent::Reloaded => {
                        edits.on_saved();
                        this.follow_diff(cx);
                    }
                    _ => {}
                },
            ));
        }
        Ok(Content::Diff(ShownDiff {
            path_key: PathKey::for_buffer(&display_buffer, cx),
            display_buffer,
            working_copy,
            diff,
            edits,
            _subscriptions: subscriptions,
        }))
    }

    /// Returns the editor for changes, which is created first if needed.
    fn diff_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<SplittableEditor>> {
        if let Some(editor) = &self.diff_editor {
            return Ok(editor.clone());
        }
        let workspace = self
            .git
            .workspace
            .upgrade()
            .context("the workspace is closed")?;
        let project = workspace.read(cx).project().clone();
        let multibuffer = cx.new(|_| MultiBuffer::without_headers(language::Capability::ReadWrite));
        let editor = cx.new(|cx| {
            let style = EditorSettings::get_global(cx).diff_view_style;
            let editor = SplittableEditor::new(style, multibuffer, project, workspace, window, cx);
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_should_serialize(false, cx);
                editor.set_show_bookmarks(false, cx);
                editor.set_show_breakpoints(false, cx);
            });
            editor
        });
        self._editor_subscription = Some(cx.subscribe(&editor, Self::on_editor_event));
        self.diff_editor = Some(editor.clone());
        Ok(editor)
    }

    /// Saves what is restored or typed here, since usually no tab has the file open to do that.
    fn on_editor_event(
        &mut self,
        _: Entity<SplittableEditor>,
        event: &EditorEvent,
        cx: &mut Context<Self>,
    ) {
        let Content::Diff(shown) = &self.content else {
            return;
        };
        if !matches!(event, EditorEvent::Edited { .. })
            || !matches!(self.shown, Some(FileDiffSource::Unstaged { .. }))
        {
            return;
        }
        if let Some(buffer) = shown.working_copy.clone() {
            self.save_soon(buffer, shown.edits.clone(), cx);
        }
    }

    /// Saves a file unless it is edited again shortly.
    fn save_soon(&self, buffer: Entity<Buffer>, edits: Rc<Edits>, cx: &mut Context<Self>) {
        let edit = edits.claim();
        let was_deleted = is_deleted(&buffer, cx);
        let workspace = self.git.workspace.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            if edits.count.get() != edit {
                return Ok(());
            }
            let save = workspace.update(cx, |workspace, cx| {
                if !was_deleted && is_deleted(&buffer, cx) {
                    return Task::ready(Err(anyhow!("the file was deleted in the meantime")));
                }
                save_working_copy(workspace, buffer, &edits, cx)
            })?;
            if let Err(error) = save.await {
                workspace.update(cx, |workspace, cx| {
                    let id = NotificationId::unique::<FileDiffPane>();
                    workspace.show_toast(Toast::new(id, format!("Not saved: {error}")), cx);
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn follow_diff(&mut self, cx: &mut Context<Self>) {
        if let Content::Diff(shown) = &self.content
            && !shown.display_buffer.read(cx).is_dirty()
        {
            self.update_excerpts(cx);
        }
    }

    /// Makes the editor show the current hunks. What stays keeps its place on the screen.
    fn update_excerpts(&mut self, cx: &mut Context<Self>) {
        let (Content::Diff(shown), Some(editor)) = (&self.content, &self.diff_editor) else {
            return;
        };
        let hunks = hunk_ranges(&shown.display_buffer, &shown.diff, cx);
        let (ranges, context_line_count) = if self.showing_full_file && !hunks.is_empty() {
            let end = shown.display_buffer.read(cx).max_point();
            (vec![Point::zero()..end], 0)
        } else {
            (hunks, excerpt_context_lines(cx))
        };
        let path_key = shown.path_key.clone();
        let display_buffer = shown.display_buffer.clone();
        let diff = shown.diff.clone();
        editor.update(cx, |editor, cx| {
            editor.update_excerpts_for_path(
                path_key,
                display_buffer,
                ranges,
                context_line_count,
                diff,
                cx,
            );
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_allow_git_diff_scrollbar_markers(self.showing_full_file, cx);
            });
        });
        cx.notify();
    }

    /// Scrolls to the first change.
    fn reveal_start(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.rhs_editor(cx) else {
            return;
        };
        editor.update(cx, |editor, cx| {
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                selections.select_ranges([multi_buffer::Anchor::Min..multi_buffer::Anchor::Min])
            });
            editor.set_scroll_position(gpui::Point::default(), window, cx);
            let first_row = editor
                .buffer()
                .read(cx)
                .snapshot(cx)
                .diff_hunks()
                .next()
                .map(|hunk| hunk.row_range.start.0);
            if first_row.is_some_and(|row| row > excerpt_context_lines(cx)) {
                go_to_hunk(editor, Direction::Next, window, cx);
            }
        });
    }

    fn rhs_editor(&self, cx: &App) -> Option<Entity<Editor>> {
        matches!(self.content, Content::Diff(_))
            .then(|| self.diff_editor.as_ref())
            .flatten()
            .map(|editor| editor.read(cx).rhs_editor().clone())
    }

    /// The editor with the content, if it is text.
    fn text_editor(&self, cx: &App) -> Option<Entity<Editor>> {
        match &self.content {
            Content::File { editor, .. } | Content::Conflict { editor, .. } => Some(editor.clone()),
            _ => self.rhs_editor(cx),
        }
    }

    fn resize_code(&self, cx: &mut Context<Self>) {
        let editors = match (&self.content, &self.diff_editor) {
            (Content::File { editor, .. } | Content::Conflict { editor, .. }, _) => {
                vec![editor.clone()]
            }
            (Content::Diff(_), Some(editor)) => {
                let editor = editor.read(cx);
                let mut editors = vec![editor.rhs_editor().clone()];
                editors.extend(editor.lhs_editor().cloned());
                editors
            }
            _ => Vec::new(),
        };
        for editor in editors {
            match_row_text_size(&editor, cx);
        }
    }

    fn has_changes(&self, cx: &App) -> bool {
        self.rhs_editor(cx)
            .is_some_and(|editor| !editor.read(cx).buffer().read(cx).is_empty())
    }

    fn empty_message(&self, source: &FileDiffSource, cx: &App) -> &'static str {
        match &self.content {
            Content::Diff(shown) if shown.display_buffer.read(cx).is_empty() => "The file is empty",
            _ => source.empty_message(),
        }
    }

    fn go_to_change(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Conflict { editor, .. } = &self.content {
            editor.update(cx, |editor, cx| {
                go_to_conflict(editor, direction == Direction::Next, window, cx)
            });
        } else if let Some(editor) = self.rhs_editor(cx) {
            editor.update(cx, |editor, cx| go_to_hunk(editor, direction, window, cx));
        }
    }

    fn toggle_full_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_full_file = !self.showing_full_file;
        if let (Content::Diff(shown), Some(editor)) = (&self.content, &self.diff_editor) {
            let path_key = shown.path_key.clone();
            editor.update(cx, |editor, cx| {
                editor.remove_excerpts_for_path(path_key, cx)
            });
        }
        self.update_excerpts(cx);
        self.reveal_start(window, cx);
        cx.notify();
    }

    fn is_soft_wrapped(&self, cx: &App) -> bool {
        self.text_editor(cx).is_some_and(|editor| {
            matches!(
                editor.read(cx).soft_wrap_mode(cx),
                SoftWrap::EditorWidth | SoftWrap::Bounded(_)
            )
        })
    }

    fn toggle_soft_wrap(&mut self, cx: &mut Context<Self>) {
        self.soft_wrap = Some(!self.is_soft_wrapped(cx));
        self.apply_soft_wrap(cx);
        cx.notify();
    }

    fn apply_soft_wrap(&self, cx: &mut Context<Self>) {
        let Some(is_wrapped) = self.soft_wrap else {
            return;
        };
        let mode = if is_wrapped {
            language_settings::SoftWrap::EditorWidth
        } else {
            language_settings::SoftWrap::None
        };
        match (&self.content, &self.diff_editor) {
            (Content::File { editor, .. } | Content::Conflict { editor, .. }, _) => {
                editor.update(cx, |editor, cx| editor.set_soft_wrap_mode(mode, cx))
            }
            (Content::Diff(_), Some(editor)) => editor.update(cx, |editor, cx| {
                editor.update_editors(cx, |editor, cx| editor.set_soft_wrap_mode(mode, cx))
            }),
            _ => {}
        }
    }

    fn open_in_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.shown.clone() else {
            return;
        };
        if is_image_path(source.path()) {
            let versions = source.image_versions();
            ImageDiffView::open(source.path().clone(), versions, &self.git, window, cx);
            return;
        }
        match source {
            FileDiffSource::Commit { commit, file } => CommitView::open(
                commit.to_string(),
                self.git.repository.clone(),
                self.git.workspace.clone(),
                CommitViewOptions {
                    file_filter: Some(file.path.clone()),
                    ..Default::default()
                },
                window,
                cx,
            ),
            FileDiffSource::FileAt { .. } => self.open_file_in_tab(window, cx),
            FileDiffSource::Unstaged { path } => {
                self.open_working_copy_diff(path, DiffBase::Index, window, cx)
            }
            FileDiffSource::Staged { path } => {
                self.open_working_copy_diff(path, DiffBase::Staged, window, cx)
            }
            FileDiffSource::Rename { file } => {
                self.open_working_copy_file(file.path.clone(), window, cx)
            }
            FileDiffSource::Conflict { path } => self.open_working_copy_file(path, window, cx),
        }
    }

    fn mark_as_resolved(&mut self, cx: &mut Context<Self>) {
        let Some(FileDiffSource::Conflict { path }) = self.shown.clone() else {
            return;
        };
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let stage = repository.update(cx, |repository, cx| {
            repository.stage_entries(vec![path], cx)
        });
        let git = self.git.clone();
        cx.spawn(async move |_, cx| {
            if let Err(error) = stage.await {
                cx.update(|cx| git.show_error("add", error, cx));
            }
        })
        .detach();
    }

    fn open_working_copy_file(&self, path: RepoPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let Some(path) = repository.read(cx).repo_path_to_project_path(&path, cx) else {
            return;
        };
        self.git
            .workspace
            .update(cx, |workspace, cx| {
                workspace
                    .open_path(path, None, true, window, cx)
                    .detach_and_log_err(cx);
            })
            .log_err();
    }

    fn open_file_in_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Content::File { buffer, .. } = &self.content else {
            return;
        };
        let buffer = buffer.clone();
        self.git
            .workspace
            .update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let editor = cx.new(|cx| read_only_editor(buffer, Some(project), window, cx));
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
            .log_err();
    }

    fn open_working_copy_diff(
        &self,
        path: RepoPath,
        diff_base: DiffBase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let Some(status) = repository.read(cx).status_for_path(&path) else {
            return;
        };
        let entry = GitStatusEntry {
            repo_path: path,
            status: status.status,
            staging: status.status.staging(),
            diff_stat: None,
        };
        let workspace = self.git.workspace.clone();
        SoloDiffView::open_or_focus(entry, repository, diff_base, workspace.clone(), window, cx)
            .detach_and_notify_err(workspace, window, cx);
    }

    fn render_header(&self, source: &FileDiffSource, cx: &mut Context<Self>) -> impl IntoElement {
        let path = source.path();
        let has_changes = self.has_changes(cx);
        let has_conflicts = matches!(&self.content, Content::Conflict { editor, .. }
            if !conflict_rows(editor.read(cx), cx).is_empty());
        let is_text = self.text_editor(cx).is_some();
        let icon = FileIcons::get_icon(path.as_std_path(), cx)
            .map(Icon::from)
            .unwrap_or_else(|| Icon::new(IconName::File));
        let (full_file_icon, full_file_tooltip) = if self.showing_full_file {
            (IconName::ChevronDownUp, "Show Changes Only")
        } else {
            (IconName::ChevronUpDown, "Show Entire File")
        };
        let path = SharedString::from(path.as_unix_str().to_string());

        h_flex()
            .flex_none()
            .h(px(28.))
            .px_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                IconButton::new("previous-change", IconName::ChevronUp)
                    .icon_size(IconSize::Small)
                    .disabled(!has_changes && !has_conflicts)
                    .tooltip(Tooltip::text(if has_conflicts {
                        "Previous Conflict"
                    } else {
                        "Previous Change"
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_to_change(Direction::Prev, window, cx)
                    })),
            )
            .child(
                IconButton::new("next-change", IconName::ChevronDown)
                    .icon_size(IconSize::Small)
                    .disabled(!has_changes && !has_conflicts)
                    .tooltip(Tooltip::text(if has_conflicts {
                        "Next Conflict"
                    } else {
                        "Next Change"
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_to_change(Direction::Next, window, cx)
                    })),
            )
            .child(
                h_flex()
                    .id("file-path")
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .justify_center()
                    .child(icon.size(IconSize::Small).color(Color::Muted))
                    .child(
                        Label::new(path.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate_start(),
                    )
                    .tooltip(Tooltip::text(path)),
            )
            .when(
                matches!(self.content, Content::Conflict { .. }) && !has_conflicts,
                |this| {
                    this.child(
                        Button::new("mark-as-resolved", "Mark as Resolved")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .tooltip(Tooltip::text("Stage the file as it is now"))
                            .on_click(cx.listener(|this, _, _, cx| this.mark_as_resolved(cx))),
                    )
                },
            )
            .when(is_text, |this| {
                this.child(
                    IconButton::new("soft-wrap", IconName::TextWrap)
                        .icon_size(IconSize::Small)
                        .toggle_state(self.is_soft_wrapped(cx))
                        .tooltip(Tooltip::text("Wrap Long Lines"))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_soft_wrap(cx))),
                )
            })
            .when(has_changes, |this| {
                this.child(
                    IconButton::new("full-file", full_file_icon)
                        .icon_size(IconSize::Small)
                        .toggle_state(self.showing_full_file)
                        .tooltip(Tooltip::text(full_file_tooltip))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_full_file(window, cx)),
                        ),
                )
                .children(self.diff_editor.clone().map(DiffStyleControls::new))
            })
            .child(Divider::vertical())
            .child(
                IconButton::new("open-in-tab", IconName::ArrowUpRight)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Open in Editor Tab"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_in_tab(window, cx))),
            )
    }

    fn render_content(&self, source: &FileDiffSource, cx: &App) -> AnyElement {
        match &self.content {
            Content::Nothing => gpui::Empty.into_any_element(),
            Content::Diff(_) if self.has_changes(cx) => match &self.diff_editor {
                Some(editor) => editor.clone().into_any_element(),
                None => gpui::Empty.into_any_element(),
            },
            Content::Diff(_) => render_message(self.empty_message(source, cx).into()),
            Content::File { editor, .. } | Content::Conflict { editor, .. } => {
                editor.clone().into_any_element()
            }
            Content::Image(view) => view.clone().into_any_element(),
            Content::Message(message) => render_message(message.clone()),
        }
    }
}

/// Saves a file that was edited in the diff, unless that would write or overwrite something else.
fn save_working_copy(
    workspace: &Workspace,
    buffer: Entity<Buffer>,
    edits: &Edits,
    cx: &mut Context<Workspace>,
) -> Task<Result<()>> {
    if !buffer.read(cx).is_dirty() {
        return Task::ready(Ok(()));
    }
    if buffer.read(cx).has_conflict() {
        let path = buffer
            .read(cx)
            .file()
            .map(|file| file.path().as_unix_str().to_string())
            .unwrap_or_default();
        return Task::ready(Err(anyhow!(
            "{path} was changed on disk in the meantime. Open it in a tab to choose a version."
        )));
    }
    if edits.has_foreign.get() && is_open_in_tab(workspace, &buffer, cx) {
        return Task::ready(Ok(()));
    }
    workspace
        .project()
        .update(cx, |project, cx| project.save_buffer(buffer, cx))
}

fn is_deleted(buffer: &Entity<Buffer>, cx: &App) -> bool {
    buffer
        .read(cx)
        .file()
        .is_some_and(|file| file.disk_state().is_deleted())
}

fn is_open_in_tab(workspace: &Workspace, buffer: &Entity<Buffer>, cx: &App) -> bool {
    workspace.items(cx).any(|item| {
        item.act_as::<Editor>(cx).is_some_and(|editor| {
            editor
                .read(cx)
                .buffer()
                .read(cx)
                .all_buffers()
                .contains(buffer)
        })
    })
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

/// Makes the code in an editor as large as the text of the rows around it. It still follows the
/// zoom of code.
fn match_row_text_size(editor: &Entity<Editor>, cx: &mut App) {
    let ui_font_size = ThemeSettings::get_global(cx).ui_font_size(cx);
    let row_text_size = TextSize::Small.rems(cx).to_pixels(ui_font_size);
    let font_size = adjusted_font_size(row_text_size, cx);
    let refinement = TextStyleRefinement {
        font_size: Some(font_size.into()),
        ..Default::default()
    };
    editor.update(cx, |editor, _| editor.set_text_style_refinement(refinement));
}

/// Puts the cursor on the next or previous conflict, and starts over at the end.
fn go_to_conflict(
    editor: &mut Editor,
    goes_down: bool,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let snapshot = editor.snapshot(window, cx);
    let row = editor
        .selections
        .newest::<Point>(&snapshot.display_snapshot)
        .head()
        .row;
    let rows = conflict_rows(editor, cx);
    let target = if goes_down {
        rows.iter().find(|start| **start > row).or(rows.first())
    } else {
        rows.iter().rfind(|start| **start < row).or(rows.last())
    };
    if let Some(target) = target {
        let point = Point::new(*target, 0);
        let effects = SelectionEffects::scroll(Autoscroll::center());
        editor.change_selections(effects, window, cx, |selections| {
            selections.select_ranges([point..point])
        });
    }
}

fn read_only_editor(
    buffer: Entity<Buffer>,
    project: Option<Entity<Project>>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> Editor {
    let mut editor = Editor::for_buffer(buffer, project, window, cx);
    editor.set_read_only(true);
    editor.set_should_serialize(false, cx);
    editor
}

fn go_to_hunk(
    editor: &mut Editor,
    direction: Direction,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let snapshot = editor.snapshot(window, cx);
    let position = editor
        .selections
        .newest::<Point>(&snapshot.display_snapshot)
        .head();
    editor.go_to_hunk_before_or_after_position(&snapshot, position, direction, true, window, cx);
}

fn hunk_ranges(buffer: &Entity<Buffer>, diff: &Entity<BufferDiff>, cx: &App) -> Vec<Range<Point>> {
    let buffer = buffer.read(cx);
    diff.read(cx)
        .snapshot(cx)
        .hunks(buffer)
        .map(|hunk| {
            (
                hunk.buffer_range.to_point(buffer),
                hunk.diff_base_byte_range,
            )
        })
        .filter(|(range, base_range)| !range.is_empty() || !base_range.is_empty())
        .map(|(range, _)| range)
        .collect()
}

async fn load(
    source: &FileDiffSource,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<Loaded> {
    if is_image_path(source.path()) {
        return Ok(Loaded::Image);
    }
    if is_folder(source, git, cx).await? {
        return Ok(Loaded::Message(
            "This submodule has another commit checked out than the one that is recorded".into(),
        ));
    }
    match source {
        FileDiffSource::Commit { commit, file } => load_commit_file(*commit, file, git, cx).await,
        FileDiffSource::FileAt { commit, path } => load_file_at(*commit, path, git, cx).await,
        FileDiffSource::Unstaged { path } => {
            let (project, buffer) = open_working_copy(path, git, cx).await?;
            let diff = project
                .update(cx, |project, cx| {
                    project.open_unstaged_diff(buffer.clone(), cx)
                })
                .await?;
            Ok(Loaded::Diff {
                display_buffer: buffer.clone(),
                working_copy: Some(buffer),
                diff,
            })
        }
        FileDiffSource::Rename { file } => {
            let head = git.repository.read_with(cx, |repository, _| {
                repository
                    .head_commit
                    .as_ref()
                    .and_then(|commit| commit.sha.parse::<Oid>().ok())
            })?;
            load_commit_file(head.context("there is no commit yet")?, file, git, cx).await
        }
        FileDiffSource::Conflict { path } => {
            let (_, buffer) = open_working_copy(path, git, cx).await?;
            Ok(Loaded::Conflict(buffer))
        }
        FileDiffSource::Staged { path } => {
            let (project, buffer) = open_working_copy(path, git, cx).await?;
            let (diff, index_buffer) = project
                .update(cx, |project, cx| {
                    project.open_staged_diff(buffer.clone(), cx)
                })
                .await?;
            Ok(Loaded::Diff {
                display_buffer: index_buffer,
                working_copy: Some(buffer),
                diff,
            })
        }
    }
}

/// Opens the file on disk. If it was deleted there, its buffer is empty.
/// Whether the working copy has a folder there. Only submodules are listed like that.
async fn is_folder(
    source: &FileDiffSource,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<bool> {
    let (FileDiffSource::Unstaged { path } | FileDiffSource::Staged { path }) = source else {
        return Ok(false);
    };
    let fs = git.workspace.read_with(cx, |workspace, cx| {
        workspace.project().read(cx).fs().clone()
    })?;
    let path = git
        .repository
        .read_with(cx, |repository, _| repository.repo_path_to_abs_path(path))?;
    Ok(fs.is_dir(&path).await)
}

async fn open_working_copy(
    path: &RepoPath,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<(Entity<Project>, Entity<Buffer>)> {
    let project = git
        .workspace
        .read_with(cx, |workspace, _| workspace.project().clone())?;
    let project_path = git
        .repository
        .read_with(cx, |repository, cx| {
            repository.repo_path_to_project_path(path, cx)
        })?
        .context("the file is outside of the project")?;
    let buffer = project
        .update(cx, |project, cx| project.open_buffer(project_path, cx))
        .await?;
    Ok((project, buffer))
}

async fn load_commit_file(
    commit: Oid,
    file: &CommitFile,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<Loaded> {
    if file.is_binary {
        return Ok(Loaded::Message("The file is binary".into()));
    }
    let text = file.new_text.clone().unwrap_or_default();
    let is_deleted = file.new_text.is_none();
    let buffer = build_blob_buffer(commit, &file.path, text, is_deleted, git, cx).await?;
    let languages = git.workspace.read_with(cx, |workspace, cx| {
        workspace.project().read(cx).languages().clone()
    })?;
    let diff = build_buffer_diff(file.old_text.clone(), &buffer, &languages, cx).await?;
    Ok(Loaded::Diff {
        display_buffer: buffer,
        working_copy: None,
        diff,
    })
}

async fn load_file_at(
    commit: Oid,
    path: &RepoPath,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<Loaded> {
    let content = git
        .repository
        .update(cx, |repository, _| {
            repository.load_file_at(commit.to_string(), path.clone())
        })?
        .await??;
    let Some(content) = content else {
        return Ok(Loaded::Message("The commit does not have the file".into()));
    };
    if content.is_empty() {
        return Ok(Loaded::Message("The file is empty".into()));
    }
    let text = Some(content)
        .filter(|content| !content.contains(&0))
        .and_then(|content| String::from_utf8(content).ok());
    let Some(text) = text else {
        return Ok(Loaded::Message("The file is binary".into()));
    };
    let buffer = build_blob_buffer(commit, path, text, false, git, cx).await?;
    Ok(Loaded::File(buffer))
}

/// Creates a buffer with a version of a file that git has stored.
async fn build_blob_buffer(
    commit: Oid,
    path: &RepoPath,
    text: String,
    is_deleted: bool,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<Buffer>> {
    let repository = git
        .repository
        .upgrade()
        .context("the repository is closed")?;
    let (languages, worktree_id) = git.workspace.read_with(cx, |workspace, cx| {
        let project = workspace.project().read(cx);
        let worktree_id = worktree_id_for_repo_path(repository.read(cx), project, path, cx);
        (project.languages().clone(), worktree_id)
    })?;
    let file_name = path.file_name().unwrap_or_default();
    let blob = Arc::new(GitBlob {
        display_name: format!("{file_name} @ {}", commit.display_short()),
        path: path.clone(),
        worktree_id: worktree_id.context("the project has no folders")?,
        is_deleted,
        is_binary: false,
    });
    build_buffer(text, blob, &languages, cx).await
}

impl Focusable for FileDiffPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.text_editor(cx) {
            Some(editor)
                if self.has_changes(cx)
                    || matches!(
                        self.content,
                        Content::File { .. } | Content::Conflict { .. }
                    ) =>
            {
                editor.focus_handle(cx)
            }
            _ => self.focus_handle.clone(),
        }
    }
}

impl Render for FileDiffPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.resize_code(cx);
        let source = self.shown.clone();
        v_flex()
            .key_context("GitFileDiff")
            .track_focus(&self.focus_handle)
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(cx.theme().colors().editor_background)
            .children(source.map(|source| {
                v_flex()
                    .size_full()
                    .child(self.render_header(&source, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(self.render_content(&source, cx)),
                    )
            }))
    }
}

#[cfg(test)]
impl FileDiffPane {
    /// Returns the visible text or message.
    pub(crate) fn outline(&self, cx: &App) -> String {
        match (&self.content, &self.shown) {
            (Content::Diff(_), Some(source)) if !self.has_changes(cx) => {
                self.empty_message(source, cx).to_string()
            }
            (Content::Message(message), _) => message.to_string(),
            (Content::Image(view), _) => view.read(cx).outline().join(", "),
            _ => self.text_editor(cx).map_or_else(String::new, |editor| {
                editor.read(cx).buffer().read(cx).snapshot(cx).text()
            }),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use fs::{FakeFs, Fs as _};
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use settings::{DiffViewStyle, SettingsStore};
    use std::path::Path;
    use workspace::MultiWorkspace;

    const GIT_DIR: &str = "/project/.git";

    /// Opens a repository in `/project` with the given files besides `.git`.
    pub(crate) async fn open_repository(
        files: serde_json::Value,
        cx: &mut TestAppContext,
    ) -> (Arc<FakeFs>, GitContext, &mut VisualTestContext) {
        zlog::init_test();
        cx.update(|cx| {
            let mut settings = SettingsStore::test(cx);
            settings.update_user_settings(cx, |settings| {
                settings.editor.diff_view_style = Some(DiffViewStyle::Unified)
            });
            cx.set_global(settings);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            crate::init(cx);
        });
        let fs = FakeFs::new(cx.background_executor.clone());
        fs.insert_tree("/project", json!({".git": {}})).await;
        fs.insert_tree("/project", files).await;
        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let git = multi_workspace.read_with(cx, |multi_workspace, cx| GitContext {
            repository: project
                .read(cx)
                .active_repository(cx)
                .expect("a repository should be active")
                .downgrade(),
            workspace: multi_workspace.workspace().downgrade(),
        });
        (fs, git, cx)
    }

    pub(crate) fn commit_file(path: &str, old: Option<&str>, new: Option<&str>) -> CommitFile {
        CommitFile {
            path: RepoPath::new(path).expect("should be valid"),
            old_text: old.map(str::to_string),
            new_text: new.map(str::to_string),
            is_binary: false,
        }
    }

    fn path(path: &str) -> RepoPath {
        RepoPath::new(path).expect("should be valid")
    }

    fn commit() -> Oid {
        Oid::from_bytes(&[1; 20]).expect("should be valid")
    }

    fn commit_source(file: CommitFile) -> FileDiffSource {
        FileDiffSource::Commit {
            commit: commit(),
            file: Arc::new(file),
        }
    }

    fn show(pane: &Entity<FileDiffPane>, source: FileDiffSource, cx: &mut VisualTestContext) {
        pane.update_in(cx, |pane, window, cx| pane.show(source, window, cx));
    }

    fn outline(pane: &Entity<FileDiffPane>, cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        pane.read_with(cx, |pane, cx| pane.outline(cx))
    }

    fn numbered_lines(count: usize) -> String {
        (1..=count).map(|line| format!("{line}\n")).collect()
    }

    #[gpui::test]
    async fn test_commit_file(cx: &mut TestAppContext) {
        let (_, git, cx) = open_repository(json!({}), cx).await;
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));

        let old = numbered_lines(20);
        let new = old.replace("10\n", "ten\n");
        show(
            &pane,
            commit_source(commit_file("a.txt", Some(&old), Some(&new))),
            cx,
        );
        assert_eq!(outline(&pane, cx), "8\n9\n10\nten\n11\n12\n13");
        let is_read_only = pane.read_with(cx, |pane, cx| {
            pane.rhs_editor(cx)
                .is_some_and(|editor| editor.read(cx).read_only(cx))
        });
        assert!(is_read_only);

        pane.update_in(cx, |pane, window, cx| pane.toggle_full_file(window, cx));
        assert_eq!(outline(&pane, cx), old.replace("10\n", "10\nten\n"));
        pane.update_in(cx, |pane, window, cx| pane.toggle_full_file(window, cx));
        assert_eq!(outline(&pane, cx), "8\n9\n10\nten\n11\n12\n13");

        show(
            &pane,
            commit_source(commit_file("b.txt", Some("b\n"), Some("c\n"))),
            cx,
        );
        show(
            &pane,
            commit_source(commit_file("c.txt", Some("c\n"), None)),
            cx,
        );
        assert_eq!(outline(&pane, cx), "c\n");

        show(
            &pane,
            commit_source(commit_file("d.txt", None, Some(""))),
            cx,
        );
        assert_eq!(outline(&pane, cx), "The file is empty");
        let mut binary = commit_file("e.bin", None, Some(""));
        binary.is_binary = true;
        show(&pane, commit_source(binary), cx);
        assert_eq!(outline(&pane, cx), "The file is binary");
        show(&pane, commit_source(commit_file("f.png", None, None)), cx);
        assert_eq!(
            outline(&pane, cx),
            "Before 0101010: missing, Commit 0101010: missing"
        );

        pane.update(cx, |pane, cx| pane.clear(cx));
        assert_eq!(outline(&pane, cx), "");
    }

    #[gpui::test]
    async fn test_working_copy(cx: &mut TestAppContext) {
        let head = numbered_lines(20);
        let index = head.replace("3\n", "three\n").replace("1three\n", "13\n");
        let working_copy = index.replace("18\n", "eighteen\n");
        let (fs, git, cx) =
            open_repository(json!({"a.txt": working_copy, "new.txt": "x\ny\n"}), cx).await;
        let git_dir = Path::new(GIT_DIR);
        fs.set_head_for_repo(
            git_dir,
            &[("a.txt", head), ("gone.txt", "bye\n".into())],
            commit().to_string(),
        );
        fs.set_index_for_repo(git_dir, &[("a.txt", index), ("gone.txt", "bye\n".into())]);
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));

        let unstaged = FileDiffSource::Unstaged {
            path: path("a.txt"),
        };
        let staged = FileDiffSource::Staged {
            path: path("a.txt"),
        };
        show(&pane, unstaged.clone(), cx);
        assert_eq!(outline(&pane, cx), "16\n17\n18\neighteen\n19\n20\n");
        show(&pane, staged.clone(), cx);
        assert_eq!(outline(&pane, cx), "1\n2\n3\nthree\n4\n5\n6");

        fs.set_index_for_repo(git_dir, &[("a.txt", working_copy)]);
        assert_eq!(
            outline(&pane, cx),
            "1\n2\n3\nthree\n4\n5\n6\n16\n17\n18\neighteen\n19\n20\n"
        );
        show(&pane, unstaged, cx);
        assert_eq!(outline(&pane, cx), "There are no unstaged changes");

        fs.save(
            Path::new("/project/a.txt"),
            &numbered_lines(2).as_str().into(),
            Default::default(),
        )
        .await
        .expect("should be written");
        let text = outline(&pane, cx);
        assert!(text.contains("eighteen"), "{text}");

        show(
            &pane,
            FileDiffSource::Unstaged {
                path: path("new.txt"),
            },
            cx,
        );
        assert_eq!(outline(&pane, cx), "x\ny\n");
    }

    #[gpui::test]
    async fn test_deleted_file(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({}), cx).await;
        fs.set_head_and_index_for_repo(Path::new(GIT_DIR), &[("gone.txt", "bye\n".into())]);
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        show(
            &pane,
            FileDiffSource::Unstaged {
                path: path("gone.txt"),
            },
            cx,
        );
        assert_eq!(outline(&pane, cx), "bye\n");
    }

    #[gpui::test]
    async fn test_restored_hunk_is_saved(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({"a.txt": "a\nB\n"}), cx).await;
        fs.set_head_and_index_for_repo(Path::new(GIT_DIR), &[("a.txt", "a\nb\n".into())]);
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        show(
            &pane,
            FileDiffSource::Unstaged {
                path: path("a.txt"),
            },
            cx,
        );
        assert_eq!(outline(&pane, cx), "a\nb\nB\n");

        pane.update_in(cx, |pane, window, cx| {
            let editor = pane.rhs_editor(cx).expect("changes should be shown");
            editor.update(cx, |editor, cx| {
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                let hunks = snapshot.diff_hunks().collect();
                editor.apply_restore(hunks, window, cx);
            });
        });
        cx.run_until_parked();
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(outline(&pane, cx), "There are no unstaged changes");
        let saved = fs.load(Path::new("/project/a.txt")).await;
        assert_eq!(saved.expect("should exist"), "a\nb\n");
    }

    #[gpui::test]
    async fn test_file_at_commit(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({}), cx).await;
        fs.set_head_for_repo(
            Path::new(GIT_DIR),
            &[("a.txt", "a\nb\n".into())],
            commit().to_string(),
        );
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        let source = |name| FileDiffSource::FileAt {
            commit: commit(),
            path: path(name),
        };
        show(&pane, source("a.txt"), cx);
        assert_eq!(outline(&pane, cx), "a\nb\n");
        show(&pane, source("b.txt"), cx);
        assert_eq!(outline(&pane, cx), "The commit does not have the file");
    }
    #[gpui::test]
    async fn test_split_diff_follows_changes(cx: &mut TestAppContext) {
        let old = numbered_lines(200);
        let index = old.replace("\n50\n", "\nfifty\n");
        let new = index.replace("\n150\n", "\nmany\n");
        let (fs, git, cx) = open_repository(json!({"a.txt": new.clone()}), cx).await;
        let git_dir = Path::new(GIT_DIR);
        fs.set_head_and_index_for_repo(git_dir, &[("a.txt", old.clone())]);
        cx.update(|_, cx| {
            cx.update_global::<SettingsStore, _>(|settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.editor.diff_view_style = Some(DiffViewStyle::Split)
                })
            })
        });
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        let old_side = |cx: &VisualTestContext| {
            pane.read_with(cx, |pane, cx| {
                let editor = pane
                    .diff_editor
                    .as_ref()
                    .and_then(|it| it.read(cx).lhs_editor());
                editor.map(|it| it.read(cx).buffer().read(cx).snapshot(cx).text())
            })
        };
        show(
            &pane,
            commit_source(commit_file("b.txt", Some("b\n"), Some("c\n"))),
            cx,
        );
        assert_eq!(outline(&pane, cx), "c\n");
        assert_eq!(old_side(cx).as_deref(), Some("b\n"));

        show(
            &pane,
            FileDiffSource::Unstaged {
                path: path("a.txt"),
            },
            cx,
        );
        assert_eq!(
            outline(&pane, cx),
            "48\n49\nfifty\n51\n52\n53\n148\n149\nmany\n151\n152\n153"
        );
        pane.update_in(cx, |pane, window, cx| {
            pane.go_to_change(Direction::Next, window, cx);
            pane.go_to_change(Direction::Next, window, cx);
        });
        let line_at_cursor = |cx: &mut VisualTestContext| {
            pane.update_in(cx, |pane, window, cx| {
                let editor = pane.rhs_editor(cx).expect("changes should be shown");
                editor.update(cx, |editor, cx| {
                    let snapshot = editor.snapshot(window, cx);
                    let selection = editor
                        .selections
                        .newest::<Point>(&snapshot.display_snapshot);
                    let text = snapshot.buffer_snapshot().text();
                    text.lines()
                        .nth(selection.head().row as usize)
                        .map(str::to_string)
                })
            })
        };
        assert_eq!(line_at_cursor(cx).as_deref(), Some("many"));

        fs.set_index_for_repo(git_dir, &[("a.txt", index)]);
        assert_eq!(outline(&pane, cx), "148\n149\nmany\n151\n152\n153");
        assert_eq!(
            old_side(cx).as_deref(),
            Some("148\n149\n150\n151\n152\n153")
        );
        assert_eq!(line_at_cursor(cx).as_deref(), Some("many"));
    }

    #[gpui::test]
    async fn test_stage_hunk(cx: &mut TestAppContext) {
        let (fs, git, cx) = open_repository(json!({"a.txt": "a\nB\n"}), cx).await;
        fs.set_head_and_index_for_repo(Path::new(GIT_DIR), &[("a.txt", "a\nb\n".into())]);
        cx.run_until_parked();
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        let stage_all = |source, stage, cx: &mut VisualTestContext| {
            show(&pane, source, cx);
            assert_eq!(outline(&pane, cx), "a\nb\nB\n");
            pane.update_in(cx, |pane, window, cx| {
                let editor = pane.rhs_editor(cx).expect("changes should be shown");
                editor.update(cx, |editor, cx| {
                    let everything = multi_buffer::Anchor::Min..multi_buffer::Anchor::Max;
                    editor.stage_or_unstage_diff_hunks(stage, vec![everything], window, cx);
                });
            });
            outline(&pane, cx)
        };
        let unstaged = FileDiffSource::Unstaged {
            path: path("a.txt"),
        };
        let staged = FileDiffSource::Staged {
            path: path("a.txt"),
        };
        assert_eq!(
            stage_all(unstaged, true, cx),
            "There are no unstaged changes"
        );
        assert_eq!(stage_all(staged, false, cx), "There are no staged changes");
    }

    const A_PATH: &str = "/project/a.txt";

    /// Shows the unstaged changes of `a.txt`, which has the second line changed from `b` to `B`.
    /// If `tab_text` is set, a tab has the file open with that text typed at its end.
    async fn show_a_txt<'a>(
        tab_text: Option<&str>,
        cx: &'a mut TestAppContext,
    ) -> (
        Arc<FakeFs>,
        Entity<FileDiffPane>,
        Option<Entity<Editor>>,
        &'a mut VisualTestContext,
    ) {
        let (fs, git, cx) = open_repository(json!({"a.txt": "a\nB\n"}), cx).await;
        fs.set_head_and_index_for_repo(Path::new(GIT_DIR), &[("a.txt", "a\nb\n".into())]);
        cx.run_until_parked();
        let mut tab = None;
        if let Some(text) = tab_text {
            let project_path = git
                .repository
                .read_with(cx, |repository, cx| {
                    repository.repo_path_to_project_path(&path("a.txt"), cx)
                })
                .expect("should be open")
                .expect("should be in the project");
            let workspace = git.workspace.upgrade().expect("should be open");
            let item = workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_path(project_path, None, true, window, cx)
                })
                .await
                .expect("should open");
            let editor = item.downcast::<Editor>().expect("should be an editor");
            editor.update_in(cx, |editor, window, cx| {
                editor.move_to_end(&Default::default(), window, cx);
                editor.insert(text, window, cx);
            });
            tab = Some(editor);
        }
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        show(
            &pane,
            FileDiffSource::Unstaged {
                path: path("a.txt"),
            },
            cx,
        );
        cx.run_until_parked();
        (fs, pane, tab, cx)
    }

    fn type_text(pane: &Entity<FileDiffPane>, text: &str, cx: &mut VisualTestContext) {
        pane.update_in(cx, |pane, window, cx| {
            let editor = pane.rhs_editor(cx).expect("changes should be shown");
            editor.update(cx, |editor, cx| editor.insert(text, window, cx));
        });
        cx.run_until_parked();
    }

    fn restore_all(pane: &Entity<FileDiffPane>, cx: &mut VisualTestContext) {
        pane.update_in(cx, |pane, window, cx| {
            let editor = pane.rhs_editor(cx).expect("changes should be shown");
            editor.update(cx, |editor, cx| {
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                let hunks = snapshot.diff_hunks().collect();
                editor.apply_restore(hunks, window, cx);
            });
        });
        cx.run_until_parked();
    }

    async fn saved_text(fs: &FakeFs, cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        fs.load(Path::new(A_PATH)).await.expect("should exist")
    }

    #[gpui::test]
    async fn test_change_on_disk_is_not_overwritten(cx: &mut TestAppContext) {
        let (fs, pane, _, cx) = show_a_txt(None, cx).await;
        type_text(&pane, "typed ", cx);
        fs.save(
            Path::new(A_PATH),
            &"from elsewhere\n".into(),
            Default::default(),
        )
        .await
        .expect("should be written");
        cx.run_until_parked();
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(saved_text(&fs, cx).await, "from elsewhere\n");
        let workspace = pane.read_with(cx, |pane, _| pane.git.workspace.clone());
        let notifications = workspace
            .read_with(cx, |workspace, _| workspace.notification_ids().len())
            .expect("should be open");
        assert_eq!(notifications, 1);
    }

    #[gpui::test]
    async fn test_deleted_file_does_not_come_back(cx: &mut TestAppContext) {
        let (fs, pane, _, cx) = show_a_txt(None, cx).await;
        type_text(&pane, "typed ", cx);
        fs.remove_file(Path::new(A_PATH), Default::default())
            .await
            .expect("should be deleted");
        cx.run_until_parked();
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        assert!(!fs.is_file(Path::new(A_PATH)).await);
    }

    #[gpui::test]
    async fn test_unsaved_changes_of_tab_are_not_saved(cx: &mut TestAppContext) {
        let (fs, pane, tab, cx) = show_a_txt(Some("draft "), cx).await;
        type_text(&pane, "x", cx);
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(saved_text(&fs, cx).await, "a\nB\n");
        let tab = tab.expect("should be open");
        assert_eq!(tab.read_with(cx, |tab, cx| tab.text(cx)), "xa\nB\ndraft ");
    }

    #[gpui::test]
    async fn test_later_changes_of_tab_are_not_saved(cx: &mut TestAppContext) {
        let (fs, pane, tab, cx) = show_a_txt(Some(""), cx).await;
        let tab = tab.expect("should be open");

        type_text(&pane, "x", cx);
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(saved_text(&fs, cx).await, "xa\nB\n");

        tab.update_in(cx, |tab, window, cx| tab.insert("draft ", window, cx));
        cx.run_until_parked();
        type_text(&pane, "y", cx);
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(saved_text(&fs, cx).await, "xa\nB\n");
    }

    #[gpui::test]
    async fn test_saves_once_typing_pauses(cx: &mut TestAppContext) {
        let (fs, pane, _, cx) = show_a_txt(None, cx).await;
        type_text(&pane, "1", cx);
        cx.executor().advance_clock(SAVE_DELAY * 3 / 5);
        type_text(&pane, "2", cx);
        cx.executor().advance_clock(SAVE_DELAY * 3 / 5);
        assert_eq!(saved_text(&fs, cx).await, "a\nB\n");

        show(
            &pane,
            commit_source(commit_file("b.txt", Some("b\n"), Some("c\n"))),
            cx,
        );
        assert_eq!(outline(&pane, cx), "b\nc\n");
        drop(pane);
        cx.update(|window, _| window.remove_window());
        cx.executor().advance_clock(SAVE_DELAY);
        cx.executor().run_until_parked();
        let saved = fs.load(Path::new(A_PATH)).await;
        assert_eq!(saved.expect("should exist"), "12a\nB\n");
    }

    #[gpui::test]
    async fn test_focus_stays_when_no_changes_are_left(cx: &mut TestAppContext) {
        let (_, pane, _, cx) = show_a_txt(None, cx).await;
        let has_focus = |cx: &mut VisualTestContext| {
            pane.update_in(cx, |pane, window, _| pane.focus_handle.is_focused(window))
        };
        pane.update_in(cx, |pane, window, cx| {
            let focus_handle = pane.focus_handle(cx);
            window.focus(&focus_handle, cx);
        });
        assert!(!has_focus(cx));
        restore_all(&pane, cx);
        cx.executor().advance_clock(SAVE_DELAY);
        assert_eq!(outline(&pane, cx), "There are no unstaged changes");
        assert!(has_focus(cx));
    }

    #[gpui::test]
    async fn test_unusual_line_endings(cx: &mut TestAppContext) {
        let (_, git, cx) = open_repository(json!({}), cx).await;
        let (pane, cx) = cx.add_window_view(|window, cx| FileDiffPane::new(git, window, cx));
        let mut outline_of = |name, old, new| {
            show(
                &pane,
                commit_source(commit_file(name, Some(old), Some(new))),
                cx,
            );
            outline(&pane, cx)
        };
        assert_eq!(outline_of("a.txt", "a\r\nb\r\n", "a\r\nc\r\n"), "a\nb\nc\n");
        assert_eq!(outline_of("b.txt", "a", "b"), "a\nb");
        assert_eq!(
            outline_of("c.txt", "a\n", "a\n"),
            "The content of the file has not changed"
        );
        assert_eq!(
            outline_of("d.txt", "a\r\n", "a\n"),
            "Only the line endings have changed"
        );
        let end_of_file = outline_of("e.txt", "a\nb", "a\nb\n");
        assert!(end_of_file.starts_with("a\n"), "{end_of_file}");
    }
}
