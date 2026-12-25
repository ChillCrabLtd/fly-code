//! The panel of the repository: its pages, branches, tags and stashes. The pages themselves are in
//! a tab of the workspace.
//!
//! The panel also keeps what is common to all git views: the active repository, the message of the
//! next commit, and the fetch, pull or push in progress.

mod commit_message;
mod remote;
mod repository;
mod stash;
#[cfg(test)]
mod tests;

pub(crate) use commit_message::commit_title_exceeds_limit;
pub(crate) use git_ui_core::notifications::show_error_toast;
pub(crate) use remote::{RemoteOperationKind, pull_request_url};
pub(crate) use repository::{show_local_changes, write_commit_message};

use crate::{
    git_graph::{ShowAllCommits, ShowLocalChanges},
    git_operations::{GitContext, render_operation_in_progress},
    git_panel_settings::GitPanelSettings,
    refs_sidebar::Page,
    working_copy::WorkingCopy,
};
use anyhow::Context as _;
use collections::BTreeMap;
use commit_message::{SerializedCommitMessage, SerializedGitPanel};
use db::kvp::KeyValueStore;
use editor::{Editor, MultiBuffer};
use flycode_actions::git_panel::ToggleFocus;
use git::{
    repository::{GitAccess, GitCommitTemplate, RepoPath},
    status::{DiffStat, FileStatus, StageStatus},
};
use gpui::{
    Action, AnyElement, AsyncWindowContext, Empty, Entity, EventEmitter, FocusHandle, Focusable,
    Pixels, Subscription, Task, WeakEntity, actions,
};
use language::Buffer;
use project::{
    Project,
    git_store::{GitStoreEvent, Repository, RepositoryEvent, pending_op},
};
use settings::Settings as _;
use ui::{ElevationIndex, KeyBinding, ProjectEmptyState, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
    notifications::NotificationId,
};

const GIT_PANEL_KEY: &str = "GitPanel";

actions!(
    git_panel,
    [
        /// Closes the git panel.
        Close,
        /// Toggles the git panel.
        Toggle,
        /// Focuses on the commit message editor.
        FocusEditor,
        /// Focuses on the changes list.
        FocusChanges,
    ]
);

actions!(
    dev,
    [
        /// Shows the current git job queue debug state for the active repository.
        ShowGitJobQueue,
    ]
);

pub fn register(workspace: &mut Workspace) {
    workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
        if workspace.toggle_panel_focus::<GitPanel>(window, cx) {
            repository::show_repository(workspace, window, cx);
        }
    });
    workspace.register_action(|workspace, _: &Toggle, window, cx| {
        if workspace.toggle_panel_focus::<GitPanel>(window, cx) {
            repository::show_repository(workspace, window, cx);
        } else {
            workspace.close_panel::<GitPanel>(window, cx);
        }
    });
    workspace.register_action(|workspace, _: &FocusEditor, window, cx| {
        write_commit_message(workspace, false, window, cx);
    });
    workspace.register_action(|workspace, _: &git::Commit, window, cx| {
        write_commit_message(workspace, false, window, cx);
    });
    workspace.register_action(|workspace, _: &git::Amend, window, cx| {
        write_commit_message(workspace, true, window, cx);
    });
    workspace.register_action(|workspace, _: &ShowLocalChanges, window, cx| {
        show_local_changes(workspace, window, cx);
    });
    workspace.register_action(|workspace, _: &ShowAllCommits, window, cx| {
        repository::show_page(workspace, Page::AllCommits, window, cx);
    });
    workspace.register_action(|workspace, _: &git::Init, window, cx| {
        if let Some(panel) = workspace.panel::<GitPanel>(cx) {
            panel.update(cx, |panel, cx| panel.git_init(window, cx));
        }
    });
    workspace.register_action(|workspace, _: &ShowGitJobQueue, window, cx| {
        if let Some(panel) = workspace.panel::<GitPanel>(cx) {
            panel.update(cx, |panel, cx| panel.show_git_job_queue(window, cx));
        }
    });
}

/// A changed file of the working copy.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct GitStatusEntry {
    pub(crate) repo_path: RepoPath,
    pub(crate) status: FileStatus,
    pub(crate) staging: StageStatus,
    pub(crate) diff_stat: Option<DiffStat>,
}

pub struct GitPanel {
    pub(crate) active_repository: Option<Entity<Repository>>,
    pub(crate) project: Entity<Project>,
    pub(crate) workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    working_copy: Option<(Entity<WorkingCopy>, Subscription)>,
    sidebar: Option<repository::Sidebar>,
    shown_page: repository::ShownPage,
    /// Missing until git has said whether the repository can be used.
    git_access: Option<Result<GitAccess, SharedString>>,
    git_access_task: Task<()>,
    /// The message of the next commit of the active repository.
    commit_message: Entity<Buffer>,
    commit_message_subscription: Option<Subscription>,
    commit_template: Option<GitCommitTemplate>,
    /// Messages of repositories that have not been opened since the app was started.
    pending_commit_message_restores: BTreeMap<String, SerializedCommitMessage>,
    reopen_commit_buffer_task: Task<()>,
    amend_pending: bool,
    /// What was written before the last commit is amended.
    original_commit_message: Option<String>,
    signoff_enabled: bool,
    skip_hooks_enabled: bool,
    pending_uncommit: Task<()>,
    pending_remote_operation: Option<RemoteOperationKind>,
    pending_serialization: Task<()>,
}

impl GitPanel {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new_test(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        Self::new(workspace, None, window, cx)
    }

    fn new(
        workspace: &mut Workspace,
        serialized: Option<SerializedGitPanel>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        let project = workspace.project().clone();
        let git_store = project.read(cx).git_store().clone();
        let active_repository = project.read(cx).active_repository(cx);
        let workspace_entity = cx.entity();
        let serialized = serialized.unwrap_or_default();

        cx.new(|cx| {
            cx.subscribe_in(
                &workspace_entity,
                window,
                |this: &mut Self, _, event, _, cx| {
                    if let workspace::Event::ActiveItemChanged = event {
                        this.follow_git_view(cx);
                    }
                },
            )
            .detach();
            cx.subscribe_in(
                &git_store,
                window,
                |this: &mut Self, _, event, window, cx| match event {
                    GitStoreEvent::RepositoryUpdated(
                        _,
                        RepositoryEvent::StatusesChanged | RepositoryEvent::HeadChanged,
                        true,
                    )
                    | GitStoreEvent::RepositoryAdded
                    | GitStoreEvent::RepositoryRemoved(_)
                    | GitStoreEvent::ActiveRepositoryChanged(_) => {
                        this.follow_repository(window, cx);
                    }
                    GitStoreEvent::GlobalConfigurationUpdated => this.check_access(cx),
                    GitStoreEvent::IndexWriteError(error) => {
                        this.workspace
                            .update(cx, |workspace, cx| {
                                workspace.show_error(format!("{error}"), cx);
                            })
                            .ok();
                    }
                    GitStoreEvent::RepositoryUpdated(_, _, _)
                    | GitStoreEvent::JobsUpdated
                    | GitStoreEvent::ConflictsUpdated
                    | GitStoreEvent::DiffBaseChanged(_) => {}
                },
            )
            .detach();

            cx.defer_in(window, |this: &mut Self, window, cx| {
                this.follow_git_view(cx);
                this.follow_working_copy(cx);
                this.check_access(cx);
                this.reopen_commit_buffer(window, cx);
            });

            Self {
                active_repository,
                project,
                workspace: workspace.weak_handle(),
                focus_handle: cx.focus_handle(),
                working_copy: None,
                sidebar: None,
                shown_page: Default::default(),
                git_access: None,
                git_access_task: Task::ready(()),
                commit_message: cx.new(|cx| Buffer::local("", cx)),
                commit_message_subscription: None,
                commit_template: None,
                pending_commit_message_restores: serialized.commit_messages,
                reopen_commit_buffer_task: Task::ready(()),
                amend_pending: false,
                original_commit_message: None,
                signoff_enabled: serialized.signoff_enabled,
                skip_hooks_enabled: false,
                pending_uncommit: Task::ready(()),
                pending_remote_operation: None,
                pending_serialization: Task::ready(()),
            }
        })
    }

    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: AsyncWindowContext,
    ) -> anyhow::Result<Entity<Self>> {
        let serialized_panel = match workspace
            .read_with(&cx, |workspace, cx| {
                Self::serialization_key(workspace).map(|key| (key, KeyValueStore::global(cx)))
            })
            .ok()
            .flatten()
        {
            Some((serialization_key, kvp)) => cx
                .background_spawn(async move { kvp.read_kvp(&serialization_key) })
                .await
                .context("loading git panel")
                .log_err()
                .flatten()
                .map(|panel| serde_json::from_str::<SerializedGitPanel>(&panel))
                .transpose()
                .log_err()
                .flatten(),
            None => None,
        };

        workspace.update_in(&mut cx, |workspace, window, cx| {
            Self::new(workspace, serialized_panel, window, cx)
        })
    }

    /// Shows the active repository, which may be another one or have changed.
    fn follow_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repository = self.project.read(cx).active_repository(cx);
        if repository != self.active_repository {
            self.set_skip_hooks_enabled(false, cx);
            if self.amend_pending {
                self.set_amend_pending(false, cx);
            }
            self.active_repository = repository;
            self.follow_git_view(cx);
            self.follow_working_copy(cx);
            self.check_access(cx);
        }
        self.reopen_commit_buffer(window, cx);
        cx.notify();
    }

    /// Keeps the number of changes at the icon of the panel up to date.
    fn follow_working_copy(&mut self, cx: &mut Context<Self>) {
        self.working_copy = self.active_repository.as_ref().map(|repository| {
            let working_copy = WorkingCopy::of(repository, &self.project, cx);
            let subscription = cx.observe(&working_copy, |_, _, cx| cx.notify());
            (working_copy, subscription)
        });
    }

    /// Asks git whether the repository can be used.
    fn check_access(&mut self, cx: &mut Context<Self>) {
        self.git_access = None;
        let Some(repository) = &self.active_repository else {
            return;
        };
        let access = repository.read(cx).access(cx);
        self.git_access_task = cx.spawn(async move |this, cx| {
            let access = access
                .await
                .map_err(|error| SharedString::from(format!("{error:#}").trim().to_owned()));
            this.update(cx, |this, cx| {
                this.git_access = Some(access);
                cx.notify();
            })
            .ok();
        });
    }

    /// Counts the changed files.
    fn changes_count(&self, cx: &App) -> usize {
        self.working_copy
            .as_ref()
            .map_or(0, |(working_copy, _)| working_copy.read(cx).count(cx))
    }

    pub fn can_stage_all(&self, cx: &App) -> bool {
        self.active_repository.as_ref().is_some_and(|repository| {
            let mut files = repository.read(cx).cached_status();
            files.any(|file| file.status.staging().has_unstaged())
        })
    }

    pub fn can_unstage_all(&self, cx: &App) -> bool {
        self.active_repository.as_ref().is_some_and(|repository| {
            let mut files = repository.read(cx).cached_status();
            files.any(|file| file.status.staging().has_staged())
        })
    }

    pub fn stage_all(&mut self, cx: &mut Context<Self>) {
        self.change_all_files_stage(true, cx);
    }

    pub fn unstage_all(&mut self, cx: &mut Context<Self>) {
        self.change_all_files_stage(false, cx);
    }

    fn change_all_files_stage(&mut self, stage: bool, cx: &mut Context<Self>) {
        let Some(repository) = self.active_repository.clone() else {
            return;
        };
        let task = repository.update(cx, |repository, cx| {
            if stage {
                repository.stage_all(cx)
            } else {
                repository.unstage_all(cx)
            }
        });
        self.report_stage_error(stage, task, cx);
    }

    fn report_stage_error(
        &mut self,
        stage: bool,
        task: Task<anyhow::Result<()>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let action = if stage { "add" } else { "reset" };
                this.update(cx, |this, cx| this.show_error_toast(action, error, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub(crate) fn stage_status_for_entry(entry: &GitStatusEntry, repo: &Repository) -> StageStatus {
        repo.pending_ops_for_path(&entry.repo_path)
            .and_then(|ops| {
                if ops.last_op_errored() || last_op_keeps_staged_changes(&ops) {
                    return None;
                }

                if ops.staging() || ops.staged() {
                    Some(StageStatus::Staged)
                } else {
                    Some(StageStatus::Unstaged)
                }
            })
            .or_else(|| {
                repo.status_for_path(&entry.repo_path)
                    .map(|status| status.status.staging())
            })
            .unwrap_or(entry.staging)
    }

    fn git_context(&self) -> Option<GitContext> {
        Some(GitContext {
            repository: self.active_repository.as_ref()?.downgrade(),
            workspace: self.workspace.clone(),
        })
    }

    fn show_error_toast(&self, action: impl Into<SharedString>, e: anyhow::Error, cx: &mut App) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        show_error_toast(workspace, action, e, cx)
    }

    fn show_git_job_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repository.as_ref() else {
            let workspace = self.workspace.clone();
            cx.defer(move |cx| {
                if let Some(workspace) = workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        struct GitJobQueueToast;
                        workspace.show_toast(
                            workspace::Toast::new(
                                NotificationId::unique::<GitJobQueueToast>(),
                                "No active repository",
                            )
                            .autohide(),
                            cx,
                        );
                    });
                }
            });
            return;
        };

        let repo_path = repo.read(cx).work_directory_abs_path.display().to_string();
        let queue_value = repo.read(cx).job_debug_queue().to_debug_value();
        let title = format!("Git Job Queue: {repo_path}");

        let json_language = self.project.read(cx).languages().language_for_name("JSON");
        let project = self.project.clone();
        let workspace = self.workspace.clone();

        window
            .spawn(cx, async move |cx| {
                let json_language = json_language.await.ok();

                let diagnostics = cx
                    .background_spawn(crate::git_runtime_diagnostics::gather())
                    .await;

                let mut combined = queue_value;
                if let serde_json::Value::Object(ref mut map) = combined
                    && let serde_json::Value::Object(diag_map) = diagnostics
                    && !diag_map.is_empty()
                {
                    map.insert(
                        "runtime_diagnostics".into(),
                        serde_json::Value::Object(diag_map),
                    );
                }

                let text = serde_json::to_string_pretty(&combined).unwrap_or_default();

                let buffer = project
                    .update(cx, |project, cx| {
                        project.create_buffer(json_language, false, cx)
                    })
                    .await?;

                buffer.update(cx, |buffer, cx| {
                    buffer.set_text(text, cx);
                    buffer.set_capability(language::Capability::ReadWrite, cx);
                });

                workspace.update_in(cx, |workspace, window, cx| {
                    let buffer =
                        cx.new(|cx| MultiBuffer::singleton(buffer, cx).with_title(title.clone()));

                    workspace.add_item_to_active_pane(
                        Box::new(cx.new(|cx| {
                            let mut editor =
                                Editor::for_multibuffer(buffer, Some(project.clone()), window, cx);
                            editor.set_breadcrumb_header(title);
                            editor.disable_mouse_wheel_zoom();
                            editor
                        })),
                        None,
                        true,
                        window,
                        cx,
                    );
                })?;

                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    fn has_write_access(&self, cx: &App) -> bool {
        !self.project.read(cx).is_read_only(cx)
    }

    /// Says why the branches of the repository cannot be shown.
    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match (&self.git_access, &self.active_repository) {
            (Some(Err(error)), Some(_)) => Self::render_repository_error_ui(error),
            (_, Some(repository)) => self.render_unsafe_repo_ui(repository, cx),
            (_, None) => self.render_uninitialized_ui(cx),
        };
        v_flex()
            .id("git-panel-empty-state")
            .flex_1()
            .items_center()
            .justify_center()
            .child(content)
    }

    fn render_repository_error_ui(error: &SharedString) -> AnyElement {
        v_flex()
            .px_4()
            .gap_1()
            .child(Label::new("Failed to open the repository").color(Color::Muted))
            .child(
                Label::new(error.clone())
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .into_any_element()
    }

    fn render_unsafe_repo_ui(
        &self,
        active_repository: &Entity<Repository>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let directory = active_repository.update(cx, |repository, _cx| {
            repository.snapshot().work_directory_abs_path
        });

        let message = format!(
            "Detected dubious ownership in repository at {}. \
            This happens when the .git/ directory is not owned by the current user. \
            If you want to learn more about safe directories, visit git's documentation.",
            directory.display()
        );

        v_flex()
                .px_4()
                .gap_1()
                .child(Label::new(message).color(Color::Muted))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Button::new("trust_directory", "Trust Directory")
                            .label_size(LabelSize::Small)
                            .layer(ElevationIndex::ModalSurface)
                            .style(ButtonStyle::Filled)
                            .tooltip(Tooltip::text(
                                format!("git config --global --add safe.directory {}", directory.display())
                            ))
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.add_safe_directory(window, cx);
                                })
                            )
                    )
                    .child(
                        Button::new("learn_more", "Learn More")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Outlined)
                            .end_icon(Icon::new(IconName::ArrowUpRight).size(IconSize::Small).color(Color::Muted))
                            .on_click(move |_, _, cx| cx.open_url("https://git-scm.com/docs/git-config#Documentation/git-config.txt-safedirectory"))
                    )
                )
                .into_any_element()
    }

    fn render_uninitialized_ui(&self, cx: &mut Context<Self>) -> AnyElement {
        let project = self.project.read(cx);
        let worktree_count = project.visible_worktrees(cx).count();
        let has_directory_worktree = project
            .visible_worktrees(cx)
            .any(|worktree| !worktree.read(cx).is_single_file());
        if worktree_count > 0 && self.active_repository.is_none() {
            v_flex()
                .gap_1()
                .items_center()
                .child(Label::new("No Git Repositories").color(Color::Muted))
                .when(has_directory_worktree, |this| {
                    this.child(
                        Button::new("initialize_repository", "Initialize Repository")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Outlined)
                            .tooltip(Tooltip::for_action_title_in(
                                "git init",
                                &git::Init,
                                &self.focus_handle,
                            ))
                            .on_click(move |_, _, cx| {
                                cx.defer(move |cx| {
                                    cx.dispatch_action(&git::Init);
                                })
                            }),
                    )
                })
                .into_any_element()
        } else if worktree_count == 0 {
            let focus_handle = self.focus_handle.clone();
            ProjectEmptyState::new(
                "Git Panel",
                focus_handle.clone(),
                KeyBinding::for_action_in(&workspace::Open::default(), &focus_handle, cx),
            )
            .on_open_project(|_, window, cx| {
                window.dispatch_action(workspace::Open::default().boxed_clone(), cx);
            })
            .on_clone_repo(|_, window, cx| {
                window.dispatch_action(git::Clone.boxed_clone(), cx);
            })
            .into_any_element()
        } else {
            Empty.into_any_element()
        }
    }
}

impl Render for GitPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_editable = self.has_write_access(cx);
        let operation = self
            .active_repository
            .as_ref()
            .filter(|_| !self.is_git_view_shown())
            .and_then(|repository| {
                render_operation_in_progress(repository, &self.workspace, true, cx)
            });
        v_flex()
            .id("git_panel")
            .key_context("GitPanel")
            .track_focus(&self.focus_handle)
            .when(is_editable, |this| {
                this.on_action(cx.listener(Self::toggle_skip_hooks))
                    .on_action(cx.listener(Self::toggle_signoff_enabled))
            })
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PanelEvent::Close)))
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background)
            .children(operation)
            .child(self.render_repository(window, cx))
    }
}

impl Focusable for GitPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for GitPanel {}

impl Panel for GitPanel {
    fn persistent_name() -> &'static str {
        "GitPanel"
    }

    fn panel_key() -> &'static str {
        GIT_PANEL_KEY
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        DockPosition::Left
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        position == DockPosition::Left
    }

    fn set_position(&mut self, _: DockPosition, _: &mut Window, _: &mut Context<Self>) {}

    fn default_size(&self, _: &Window, cx: &App) -> Pixels {
        GitPanelSettings::get_global(cx).default_width
    }

    fn icon(&self, _: &Window, cx: &App) -> Option<ui::IconName> {
        GitPanelSettings::get_global(cx)
            .button
            .then_some(ui::IconName::GitBranch)
    }

    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("Git Panel")
    }

    fn icon_label(&self, _: &Window, cx: &App) -> Option<String> {
        if !GitPanelSettings::get_global(cx).show_count_badge {
            return None;
        }
        let total = self.changes_count(cx);
        (total > 0).then(|| total.to_string())
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn starts_open(&self, _: &Window, cx: &App) -> bool {
        GitPanelSettings::get_global(cx).starts_open
    }

    fn activation_priority(&self) -> u32 {
        3
    }

    fn hide_button_setting(&self, _: &App) -> Option<workspace::HideStatusItem> {
        Some(workspace::HideStatusItem::new(|settings| {
            settings.git_panel.get_or_insert_default().button = Some(false);
        }))
    }
}

/// Discarding only unstaged changes leaves the index alone, so such an op says
/// nothing about whether the file is staged.
fn last_op_keeps_staged_changes(ops: &pending_op::PendingOps) -> bool {
    ops.ops
        .last()
        .is_some_and(|op| op.git_status == pending_op::GitStatus::RevertedUnstaged)
}
