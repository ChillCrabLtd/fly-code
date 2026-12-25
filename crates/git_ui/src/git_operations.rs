//! Runs git operations for menus, the refs sidebar and the command palette, and tells the user
//! how they went.

use crate::{
    branch_diff::BranchDiff, create_tag_at_commit, git_panel::show_local_changes,
    interactive_rebase::InteractiveRebaseModal, picker_prompt, working_copy::WorkingCopy,
};
use anyhow::{Context as _, Result, anyhow};
use askpass::AskPassDelegate;
use editor::Editor;
use futures::{FutureExt as _, channel::oneshot};
use git::{
    Oid, normalize_branch_name,
    operation::{
        FlowOperation, GitOperation, GitOperationOutcome, InProgressKind, LfsOperation, MergeMode,
    },
    repository::{Branch, FetchOptions, PushOptions, Remote, ResetMode},
    stash::StashEntry,
};
pub(crate) use git_ui_core::worktree_losses::list_names;
use git_ui_core::{askpass_modal::AskPassModal, notifications::show_error_toast};
use gpui::{
    Action, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    PathPromptOptions, PromptLevel, SharedString, Task, WeakEntity, Window, actions,
};
use menu::{Cancel, Confirm};
use notifications::status_toast::StatusToast;
use project::git_store::Repository;
use std::path::Path;
use ui::{ContextMenu, ContextMenuEntry, IconPosition, KeyBinding, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace, notifications::DetachAndPromptErr as _};

actions!(
    git,
    [
        /// Merges another branch into the current one.
        MergeBranch,
        /// Replays the commits of the current branch on top of another branch.
        RebaseOntoBranch,
        /// Continues the merge, rebase, cherry-pick or revert that is in progress.
        ContinueOperation,
        /// Leaves out the commit that a rebase, cherry-pick or revert has stopped at.
        SkipOperation,
        /// Aborts the merge, rebase, cherry-pick or revert that is in progress.
        AbortOperation,
        /// Applies the changes of a patch file to the working copy.
        ApplyPatch,
    ]
);

/// The repository that an operation is about, and the workspace that shows its result.
#[derive(Clone)]
pub(crate) struct GitContext {
    pub(crate) repository: WeakEntity<Repository>,
    pub(crate) workspace: WeakEntity<Workspace>,
}

impl GitContext {
    /// Returns the active repository of a workspace.
    fn active(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<Self> {
        let repository = workspace.project().read(cx).active_repository(cx)?;
        Some(Self {
            repository: repository.downgrade(),
            workspace: cx.weak_entity(),
        })
    }

    pub(crate) fn working_copy(&self, cx: &mut App) -> Option<Entity<WorkingCopy>> {
        let repository = self.repository.upgrade()?;
        let project = self.workspace.upgrade()?.read(cx).project().clone();
        Some(WorkingCopy::of(&repository, &project, cx))
    }

    pub(crate) fn current_branch(&self, cx: &App) -> Option<SharedString> {
        let repository = self.repository.upgrade()?;
        let branch = repository.read(cx).branch.as_ref()?;
        Some(branch.name().to_string().into())
    }

    pub(crate) fn local_branches(&self, cx: &App) -> Vec<SharedString> {
        let Some(repository) = self.repository.upgrade() else {
            return Vec::new();
        };
        repository
            .read(cx)
            .branch_list
            .iter()
            .filter(|branch| !branch.is_remote())
            .map(|branch| branch.name().to_string().into())
            .collect()
    }

    /// Returns the stash that is stored as a commit.
    pub(crate) fn stash_at(&self, commit: Oid, cx: &App) -> Option<StashEntry> {
        let repository = self.repository.upgrade()?;
        let stashes = &repository.read(cx).stash_entries.entries;
        stashes.iter().find(|stash| stash.oid == commit).cloned()
    }

    /// Lists the remotes.
    fn remotes(&self, cx: &App) -> Vec<SharedString> {
        let Some(repository) = self.repository.upgrade() else {
            return Vec::new();
        };
        let mut remotes = WorkingCopy::remotes(&repository, cx);
        let repository = repository.read(cx);
        let of_branches = repository.branch_list.iter();
        remotes.extend(
            of_branches.filter_map(|branch| Some(branch.remote_name()?.to_string().into())),
        );
        if repository.remote_origin_url.is_some() {
            remotes.push("origin".into());
        }
        remotes.sort();
        remotes.dedup();
        remotes
    }

    fn askpass(&self, name: SharedString, window: &Window, cx: &App) -> AskPassDelegate {
        let workspace = self.workspace.clone();
        let window = window.window_handle();
        AskPassDelegate::new_with_cancellation(
            &mut cx.to_async(),
            move |prompt, tx, cancellation, cx| {
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.toggle_modal(window, cx, |window, cx| {
                                AskPassModal::new(
                                    name.clone(),
                                    prompt.into(),
                                    tx,
                                    cancellation,
                                    window,
                                    cx,
                                )
                            });
                        })
                    })
                    .log_err();
            },
        )
    }

    /// Starts an operation without telling the user about its result.
    pub(crate) fn start(
        &self,
        operation: GitOperation,
        window: &Window,
        cx: &mut App,
    ) -> Task<Result<GitOperationOutcome>> {
        let Some(repository) = self.repository.upgrade() else {
            return Task::ready(Err(anyhow!("the repository is not open anymore")));
        };
        let askpass = self.askpass(operation_name(&operation).into(), window, cx);
        let receiver = repository.update(cx, |repository, cx| {
            repository.run_operation(operation, askpass, cx)
        });
        cx.spawn(async move |_| receiver.await.context("the operation was canceled")?)
    }

    /// Runs an operation and shows its result. The task ends when the operation does.
    pub(crate) fn run(&self, operation: GitOperation, window: &Window, cx: &mut App) -> Task<()> {
        let name = operation_name(&operation);
        let success = success_message(&operation);
        let task = self.start(operation, window, cx);
        let this = self.clone();
        cx.spawn(async move |cx| {
            let outcome = task.await;
            cx.update(|cx| this.report(name, success, outcome, cx));
        })
    }

    pub(crate) fn report(
        &self,
        name: &'static str,
        success: SharedString,
        outcome: Result<GitOperationOutcome>,
        cx: &mut App,
    ) {
        match outcome {
            Ok(GitOperationOutcome::Completed(_)) => {
                self.show_toast(success, IconName::Check, Color::Success, cx)
            }
            Ok(GitOperationOutcome::Stopped {
                has_conflicts: true,
                ..
            }) => self.show_toast(
                format!("{name}: resolve the conflicts, then continue"),
                IconName::Warning,
                Color::Warning,
                cx,
            ),
            Ok(GitOperationOutcome::Stopped { message, .. }) => {
                log::info!("{name} stopped: {message}");
                let is_empty =
                    message.contains("is now empty") || message.contains("nothing to commit");
                let advice = if is_empty {
                    format!("{name}: the changes are here already, so skip it")
                } else {
                    format!("{name} has stopped. Change the commit, then continue")
                };
                self.show_toast(advice, IconName::Info, Color::Info, cx)
            }
            Err(error) => self.show_error(name, error, cx),
        }
    }

    /// Says that something went wrong. If the user can do something about it, that is said instead of
    /// showing what git has printed.
    pub(crate) fn show_error(&self, name: &'static str, error: anyhow::Error, cx: &mut App) {
        if let Some(advice) = describe_obstacle(&format!("{error:#}")) {
            log::warn!("{name} failed: {error:#}");
            self.show_toast(advice, IconName::Warning, Color::Warning, cx);
        } else if let Some(workspace) = self.workspace.upgrade() {
            show_error_toast(workspace, name, error, cx);
        }
    }

    pub(crate) fn show_toast(
        &self,
        message: impl Into<SharedString>,
        icon: IconName,
        color: Color,
        cx: &mut App,
    ) {
        let message = message.into();
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace
                .update(cx, |workspace, cx| {
                    let toast = StatusToast::new(message, cx, |toast, _| {
                        toast.icon(Icon::new(icon).size(IconSize::Small).color(color))
                    });
                    workspace.toggle_status_toast(toast, cx);
                })
                .log_err();
        });
    }

    /// Asks the user, then runs an operation that loses something.
    pub(crate) fn run_if_confirmed(
        &self,
        question: &str,
        detail: &str,
        answer: &str,
        operation: GitOperation,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<()> {
        let response = window.prompt(
            PromptLevel::Warning,
            question,
            Some(detail),
            &[answer, "Cancel"],
            cx,
        );
        let this = self.clone();
        window.spawn(cx, async move |cx| {
            if response.await == Ok(0) {
                let task = cx.update(|window, cx| this.run(operation, window, cx));
                if let Some(task) = task.log_err() {
                    task.await;
                }
            }
        })
    }

    /// Runs something that can only succeed or fail.
    pub(crate) fn update(
        &self,
        name: &'static str,
        success: impl Into<SharedString>,
        cx: &mut App,
        update: impl FnOnce(&mut Repository, &mut Context<Repository>) -> oneshot::Receiver<Result<()>>,
    ) {
        self.update_task(name, success, cx, update).detach();
    }

    /// Like [`Self::update`], for callers that have to know when it is done.
    pub(crate) fn update_task(
        &self,
        name: &'static str,
        success: impl Into<SharedString>,
        cx: &mut App,
        update: impl FnOnce(&mut Repository, &mut Context<Repository>) -> oneshot::Receiver<Result<()>>,
    ) -> Task<()> {
        let Some(repository) = self.repository.upgrade() else {
            return Task::ready(());
        };
        let receiver = repository.update(cx, update);
        let task = cx.spawn(async move |_| receiver.await.context("the operation was canceled")?);
        self.finish(name, success, task, cx)
    }

    fn finish(
        &self,
        name: &'static str,
        success: impl Into<SharedString>,
        task: Task<Result<()>>,
        cx: &mut App,
    ) -> Task<()> {
        let success = success.into();
        let this = self.clone();
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| match result {
                Ok(()) => this.show_toast(success, IconName::Check, Color::Success, cx),
                Err(error) => this.show_error(name, error, cx),
            });
        })
    }

    pub(crate) fn fetch_from(&self, remote: SharedString, window: &Window, cx: &mut App) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        let askpass = self.askpass("git fetch".into(), window, cx);
        let message = format!("Fetched from {remote}");
        let receiver = repository.update(cx, |repository, cx| {
            repository.fetch(
                FetchOptions::Remote(Remote { name: remote }),
                Some(askpass),
                cx,
            )
        });
        let task = cx.spawn(async move |_| {
            receiver.await.context("the operation was canceled")??;
            Ok(())
        });
        self.finish("fetch", message, task, cx).detach();
    }

    /// Shows what the working copy changes compared with where it diverged from a revision.
    fn show_changes_since(&self, revision: String, window: &mut Window, cx: &mut App) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        self.workspace
            .update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                BranchDiff::deploy_branch_diff_with_base_ref(
                    workspace,
                    project,
                    repository,
                    revision.into(),
                    None,
                    None,
                    window,
                    cx,
                );
            })
            .log_err();
    }

    fn checkout_branch(&self, branch: &Branch, cx: &mut App) {
        let name = branch.name().to_string();
        let message = match name.split_once('/') {
            Some((_, local_name)) if branch.is_remote() => {
                format!("Checked out {local_name}, which tracks {name}")
            }
            _ => format!("Checked out {name}"),
        };
        self.update("checkout", message, cx, |repository, _| {
            repository.change_branch(name)
        });
    }

    fn push_branch(
        &self,
        branch: SharedString,
        remote: SharedString,
        remote_branch: SharedString,
        window: &Window,
        cx: &mut App,
    ) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        let askpass = self.askpass("git push".into(), window, cx);
        let message = format!("Pushed {branch} to {remote}/{remote_branch}");
        let receiver = repository.update(cx, |repository, cx| {
            repository.push(
                branch,
                remote_branch,
                remote,
                Some(PushOptions::SetUpstream),
                askpass,
                cx,
            )
        });
        let task = cx.spawn(async move |_| {
            receiver.await.context("the operation was canceled")??;
            Ok(())
        });
        self.finish("push", message, task, cx).detach();
    }

    /// Asks, then deletes a stash. By then it can have another index than now.
    /// Applies a stash, or the latest one, to the working copy. If it is dropped too, that only
    /// happens once it has been applied without conflicts.
    pub(crate) fn take_stash(&self, commit: Option<Oid>, drops: bool, cx: &mut App) {
        let (name, message) = if drops {
            ("stash pop", "Popped the stash")
        } else {
            ("stash apply", "Applied the stash")
        };
        self.update(name, message, cx, |repository, cx| {
            let mut stashes = repository.stash_entries.entries.iter();
            let index = match commit {
                Some(commit) => stashes.find(|stash| stash.oid == commit),
                None => stashes.next(),
            }
            .map(|stash| stash.index);
            let task = match index {
                None => Task::ready(Err(anyhow!("the stash does not exist anymore"))),
                Some(_) if drops => repository.stash_pop(index, cx),
                Some(_) => repository.stash_apply(index, cx),
            };
            spawn_receiver(task, cx)
        });
    }

    pub(crate) fn drop_stash(&self, stash: StashEntry, window: &mut Window, cx: &mut App) {
        let branch = stash.branch.as_ref();
        let detail = match branch {
            Some(branch) => format!("The changes that were put aside on “{branch}” are lost."),
            None => "The changes that were put aside are lost.".to_string(),
        };
        let response = window.prompt(
            PromptLevel::Warning,
            &format!("Drop the stash “{}”?", stash.message),
            Some(&detail),
            &["Drop", "Cancel"],
            cx,
        );
        let git = self.clone();
        cx.spawn(async move |cx| {
            if response.await != Ok(0) {
                return;
            }
            cx.update(|cx| {
                let Some(StashEntry { index, .. }) = git.stash_at(stash.oid, cx) else {
                    let error = anyhow!("the stash does not exist anymore");
                    git.show_error("stash drop", error, cx);
                    return;
                };
                git.update("stash drop", "Dropped the stash", cx, |repository, cx| {
                    repository.stash_drop(Some(index), cx)
                });
            });
        })
        .detach();
    }

    /// Says which tracked files have changes that a hard reset throws away.
    fn describe_reset(&self, commit: Oid, cx: &App) -> (String, String) {
        let target = match self.current_branch(cx) {
            Some(branch) => format!("“{branch}”"),
            None => "HEAD".to_string(),
        };
        let paths = self.repository.upgrade().map_or(Vec::new(), |repository| {
            let statuses = repository.read(cx).cached_status();
            let tracked = statuses.filter(|entry| !entry.status.is_untracked());
            tracked
                .map(|entry| entry.repo_path.as_unix_str().to_string())
                .collect()
        });
        let changes = if paths.is_empty() {
            "There are no uncommitted changes to tracked files.".to_string()
        } else {
            format!(
                "The uncommitted changes to these files are lost: {}.",
                list_names(&paths)
            )
        };
        (
            format!("Hard reset {target} to {}?", commit.display_short()),
            format!(
                "{changes} Commits after {} stay only where another branch or tag has them.",
                commit.display_short()
            ),
        )
    }

    /// Asks, then deletes a local branch.
    pub(crate) fn delete_branch(&self, branch: SharedString, window: &mut Window, cx: &mut App) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        let lost = lost_commits(&repository, branch.to_string(), cx);
        let this = self.clone();
        window
            .spawn(cx, async move |cx| {
                let detail = lost.await;
                let level = match &detail {
                    Some(_) => PromptLevel::Critical,
                    None => PromptLevel::Info,
                };
                let detail = detail.unwrap_or_else(|| {
                    "Its commits are also on other branches or tags, so nothing is lost.".into()
                });
                let response = cx.update(|window, cx| {
                    let question = format!("Delete the branch “{branch}”?");
                    window.prompt(level, &question, Some(&detail), &["Delete", "Cancel"], cx)
                })?;
                if response.await == Ok(0) {
                    cx.update(|_, cx| {
                        let message = format!("Deleted {branch}");
                        this.update("delete branch", message, cx, |repository, _| {
                            repository.delete_branch(false, branch.to_string(), true)
                        });
                    })?;
                }
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    /// Asks for the name of a branch.
    pub(crate) fn ask_for_name(
        &self,
        title: impl Into<SharedString>,
        initial_name: &str,
        window: &mut Window,
        cx: &mut App,
        confirm: impl FnOnce(String, &GitContext, &mut Window, &mut App) + 'static,
    ) {
        let placeholder = "Branch name";
        self.ask(title, initial_name, placeholder, true, window, cx, confirm);
    }

    /// Asks for text that is used as it is.
    pub(crate) fn ask_for_text(
        &self,
        title: impl Into<SharedString>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut App,
        confirm: impl FnOnce(String, &GitContext, &mut Window, &mut App) + 'static,
    ) {
        self.ask(title, "", placeholder, false, window, cx, confirm);
    }

    /// Asks where to save the changes of a commit.
    fn save_patch(&self, commit: Oid, window: &mut Window, cx: &mut App) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        let directory = repository.read(cx).work_directory_abs_path.clone();
        let file_name = format!("{}.patch", commit.display_short());
        let file = cx.prompt_for_new_path(&directory, Some(&file_name));
        let this = self.clone();
        window
            .spawn(cx, async move |cx| {
                let Some(file) = file.await?? else {
                    return Ok(());
                };
                let commit = commit.to_string();
                let operation = GitOperation::SavePatch { commit, file };
                cx.update(|window, cx| this.run(operation, window, cx))?
                    .await;
                anyhow::Ok(())
            })
            .detach_and_prompt_err("Cannot save the patch", window, cx, |error, _, _| {
                Some(error.to_string())
            });
    }

    fn apply_patch(&self, window: &mut Window, cx: &mut App) {
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Apply Patch".into()),
        });
        let this = self.clone();
        window
            .spawn(cx, async move |cx| {
                let Some(file) = files.await??.and_then(|files| files.into_iter().next()) else {
                    return Ok(());
                };
                let operation = GitOperation::ApplyPatch { file };
                cx.update(|window, cx| this.run(operation, window, cx))?
                    .await;
                anyhow::Ok(())
            })
            .detach_and_prompt_err("Cannot apply the patch", window, cx, |error, _, _| {
                Some(error.to_string())
            });
    }

    pub(crate) fn ask(
        &self,
        title: impl Into<SharedString>,
        initial_text: &str,
        placeholder: &str,
        is_branch_name: bool,
        window: &mut Window,
        cx: &mut App,
        confirm: impl FnOnce(String, &GitContext, &mut Window, &mut App) + 'static,
    ) {
        let title = title.into();
        let this = self.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    let editor = cx.new(|cx| {
                        let mut editor = Editor::single_line(window, cx);
                        editor.set_placeholder_text(placeholder, window, cx);
                        editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
                        editor.set_text(initial_text, window, cx);
                        editor.select_all(&editor::actions::SelectAll, window, cx);
                        editor
                    });
                    NameModal {
                        title,
                        editor,
                        is_branch_name,
                        git: this,
                        confirm: Some(Box::new(confirm)),
                    }
                });
            })
            .log_err();
    }

    pub(crate) fn create_branch(
        &self,
        base: String,
        base_label: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let title = format!("Create Branch at {base_label}");
        self.ask_for_name(title, "", window, cx, move |name, git, _, cx| {
            let message = format!("Created and checked out {name}");
            git.update("create branch", message, cx, |repository, _| {
                repository.create_branch(name, Some(base))
            });
        });
    }

    pub(crate) fn rename_branch(&self, branch: SharedString, window: &mut Window, cx: &mut App) {
        let title = format!("Rename {branch}");
        let current_name = branch.clone();
        self.ask_for_name(title, &current_name, window, cx, move |name, git, _, cx| {
            let message = format!("Renamed {branch} to {name}");
            git.update("rename branch", message, cx, |repository, _| {
                repository.rename_branch(branch.to_string(), name)
            });
        });
    }
}

/// The name of an operation in messages and in the prompt for a password.
pub(crate) fn operation_name(operation: &GitOperation) -> &'static str {
    match operation {
        GitOperation::Merge { .. } => "Merge",
        GitOperation::Rebase { .. } | GitOperation::InteractiveRebase { .. } => "Rebase",
        GitOperation::CherryPick { .. } => "Cherry-pick",
        GitOperation::Revert { .. } => "Revert",
        GitOperation::Continue(kind) | GitOperation::Skip(kind) | GitOperation::Abort(kind) => {
            kind.label()
        }
        GitOperation::CheckoutCommit { .. } => "Checkout",
        GitOperation::ResetHard { .. } => "Reset",
        GitOperation::SetUpstream { .. } => "Set upstream",
        GitOperation::StashBranch { .. } => "Stash",
        GitOperation::PushTag { .. }
        | GitOperation::PushAllTags { .. }
        | GitOperation::DeleteRemoteTag { .. }
        | GitOperation::DeleteRemoteBranch { .. } => "Push",
        GitOperation::UpdateSubmodules { .. } => "Update submodules",
        GitOperation::SetRemoteUrl { .. } => "Edit remote",
        GitOperation::CreateAnnotatedTag { .. } => "Create tag",
        GitOperation::SavePatch { .. } => "Save patch",
        GitOperation::ApplyPatch { .. } => "Apply patch",
        GitOperation::Flow(_) => "Git flow",
        GitOperation::Lfs(_) => "Git LFS",
    }
}

pub(crate) fn success_message(operation: &GitOperation) -> SharedString {
    let short = |revision: &str| match Oid::try_from(revision) {
        Ok(oid) => oid.display_short(),
        Err(_) => revision.to_string(),
    };
    let file_name = |file: &Path| match file.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => file.display().to_string(),
    };
    match operation {
        GitOperation::Merge {
            revision,
            mode: MergeMode::Squash,
        } => format!("Staged the changes of {}", short(revision)),
        GitOperation::Merge { revision, .. } => format!("Merged {}", short(revision)),
        GitOperation::Rebase { onto } => format!("Rebased onto {}", short(onto)),
        GitOperation::InteractiveRebase { .. } => "Rebased".into(),
        GitOperation::CherryPick { commit } => format!("Cherry-picked {}", short(commit)),
        GitOperation::Revert { commit } => format!("Reverted {}", short(commit)),
        GitOperation::Continue(kind) | GitOperation::Skip(kind) => {
            format!("{} finished", kind.label())
        }
        GitOperation::Abort(kind) => format!("{} aborted", kind.label()),
        GitOperation::CheckoutCommit { commit } => format!("Checked out {}", short(commit)),
        GitOperation::ResetHard { commit } => format!("Reset to {}", short(commit)),
        GitOperation::SetUpstream { branch, upstream } => match upstream {
            Some(upstream) => format!("{branch} tracks {upstream}"),
            None => format!("{branch} does not track a remote branch anymore"),
        },
        GitOperation::StashBranch { name, .. } => {
            format!("Created {name} and applied the stash")
        }
        GitOperation::PushTag { remote, tag } => format!("Pushed {tag} to {remote}"),
        GitOperation::PushAllTags { remote } => format!("Pushed all tags to {remote}"),
        GitOperation::DeleteRemoteTag { remote, tag } => format!("Deleted {tag} on {remote}"),
        GitOperation::DeleteRemoteBranch { remote, branch } => {
            format!("Deleted {branch} on {remote}")
        }
        GitOperation::UpdateSubmodules { .. } => "Updated the submodules".into(),
        GitOperation::SetRemoteUrl { remote, .. } => format!("Changed the URL of {remote}"),
        GitOperation::CreateAnnotatedTag { name, commit, .. } => {
            format!("Created tag {name} at {}", short(commit))
        }
        GitOperation::SavePatch { commit, file } => {
            format!("Saved {} to {}", short(commit), file_name(file))
        }
        GitOperation::ApplyPatch { file } => format!("Applied {}", file_name(file)),
        GitOperation::Flow(operation) => match operation {
            FlowOperation::Initialize { main, develop } => {
                format!("Git flow uses {main} and {develop}")
            }
            FlowOperation::Start { kind, name } => {
                format!("Started the {} {name}", kind.label().to_lowercase())
            }
            FlowOperation::Finish { kind, name } => {
                format!("Finished the {} {name}", kind.label().to_lowercase())
            }
        },
        GitOperation::Lfs(operation) => match operation {
            LfsOperation::Install => "Set up Git LFS in this repository".into(),
            LfsOperation::Track { pattern } => {
                format!("Tracking {pattern}. Commit .gitattributes to share this")
            }
            LfsOperation::Untrack { pattern } => format!("Stopped tracking {pattern}"),
            LfsOperation::Pull => "Pulled the files of Git LFS".into(),
            LfsOperation::Prune => "Deleted old files of Git LFS".into(),
        },
    }
    .into()
}

/// A branch, tag or stash that a menu is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitRef {
    LocalBranch(Branch),
    RemoteBranch(Branch),
    Tag(SharedString),
    Stash(StashEntry),
}

impl GitRef {
    pub(crate) fn from_branch(branch: Branch) -> Self {
        if branch.is_remote() {
            Self::RemoteBranch(branch)
        } else {
            Self::LocalBranch(branch)
        }
    }

    /// Finds the ref that git calls `decoration` in its log, such as `HEAD -> main`.
    pub(crate) fn from_decoration(decoration: &str, branches: &[Branch]) -> Option<Self> {
        if let Some(tag) = decoration.strip_prefix("tag: ") {
            return Some(Self::Tag(tag.to_string().into()));
        }
        let name = decoration.strip_prefix("HEAD -> ").unwrap_or(decoration);
        let branch = branches
            .iter()
            .filter(|branch| branch.name() == name || branch.ref_name == name)
            .min_by_key(|branch| branch.is_remote())?;
        Some(Self::from_branch(branch.clone()))
    }

    pub(crate) fn name(&self) -> SharedString {
        match self {
            Self::LocalBranch(branch) | Self::RemoteBranch(branch) => {
                branch.name().to_string().into()
            }
            Self::Tag(name) => name.clone(),
            Self::Stash(stash) => format!("stash@{{{}}}", stash.index).into(),
        }
    }

    /// The full name, which no other ref has.
    fn revision(&self) -> String {
        match self {
            Self::LocalBranch(branch) | Self::RemoteBranch(branch) => branch.name().to_string(),
            Self::Tag(name) => format!("refs/tags/{name}"),
            Self::Stash(stash) => stash.oid.to_string(),
        }
    }

    fn is_checked_out(&self) -> bool {
        matches!(self, Self::LocalBranch(branch) if branch.is_head)
    }

    pub(crate) fn checkout(&self, git: &GitContext, window: &Window, cx: &mut App) {
        match self {
            Self::LocalBranch(branch) | Self::RemoteBranch(branch) => {
                git.checkout_branch(branch, cx)
            }
            Self::Tag(_) | Self::Stash(_) => {
                let commit = self.revision();
                git.run(GitOperation::CheckoutCommit { commit }, window, cx)
                    .detach();
            }
        }
    }

    /// Adds everything that can be done with the ref.
    pub(crate) fn add_menu_entries(
        &self,
        mut menu: ContextMenu,
        git: &GitContext,
        cx: &App,
    ) -> ContextMenu {
        if let Self::Stash(stash) = self {
            return add_stash_entries(menu, stash, git);
        }
        let current_branch = git.current_branch(cx);
        if !self.is_checked_out() {
            menu = menu.entry("Checkout", None, {
                let (this, git) = (self.clone(), git.clone());
                move |window, cx| this.checkout(&git, window, cx)
            });
            if let Some(current_branch) = &current_branch {
                menu = self.add_integration_entries(menu.separator(), current_branch, git);
            }
        }
        if !self.is_checked_out() {
            menu = menu
                .separator()
                .entry(format!("Changes Since “{}”", self.name()), None, {
                    let (this, git) = (self.clone(), git.clone());
                    move |window, cx| git.show_changes_since(this.revision(), window, cx)
                });
        }
        menu = menu
            .separator()
            .entry("Create Branch Here…", None, {
                let (this, git) = (self.clone(), git.clone());
                move |window, cx| git.create_branch(this.revision(), &this.name(), window, cx)
            })
            .separator();
        match self {
            Self::LocalBranch(branch) => Self::add_local_branch_entries(menu, branch, git, cx),
            Self::RemoteBranch(branch) => Self::add_remote_branch_entries(menu, branch, git),
            Self::Tag(tag) => Self::add_tag_entries(menu, tag, git, cx),
            Self::Stash(_) => menu,
        }
    }

    fn add_integration_entries(
        &self,
        menu: ContextMenu,
        current_branch: &SharedString,
        git: &GitContext,
    ) -> ContextMenu {
        let name = self.name();
        menu.submenu(format!("Merge into “{current_branch}”"), {
            let (revision, git) = (self.revision(), git.clone());
            move |menu, _, _| add_merge_entries(menu, &revision, &git)
        })
        .entry(
            format!("Rebase “{current_branch}” onto “{name}”"),
            None,
            {
                let (onto, git) = (self.revision(), git.clone());
                move |window, cx| {
                    let onto = onto.clone();
                    git.run(GitOperation::Rebase { onto }, window, cx).detach();
                }
            },
        )
    }

    fn add_local_branch_entries(
        mut menu: ContextMenu,
        branch: &Branch,
        git: &GitContext,
        cx: &App,
    ) -> ContextMenu {
        let name = SharedString::from(branch.name().to_string());
        let upstream = branch.upstream.as_ref().and_then(|upstream| {
            let name = upstream.ref_name.strip_prefix("refs/remotes/")?;
            Some(SharedString::from(name.to_string()))
        });

        let push_targets = match upstream.as_ref().and_then(|name| name.split_once('/')) {
            Some((remote, branch)) => vec![(remote.to_string().into(), branch.to_string().into())],
            None => git
                .remotes(cx)
                .into_iter()
                .map(|remote| (remote, name.clone()))
                .collect::<Vec<(SharedString, SharedString)>>(),
        };
        for (remote, remote_branch) in push_targets {
            let (name, git) = (name.clone(), git.clone());
            menu = menu.entry(
                format!("Push to “{remote}/{remote_branch}”"),
                None,
                move |window, cx| {
                    git.push_branch(
                        name.clone(),
                        remote.clone(),
                        remote_branch.clone(),
                        window,
                        cx,
                    )
                },
            );
        }

        menu.submenu("Upstream", {
            let (name, git) = (name.clone(), git.clone());
            move |menu, _, cx| add_upstream_entries(menu, &name, upstream.as_ref(), &git, cx)
        })
        .separator()
        .entry("Rename…", None, {
            let (name, git) = (name.clone(), git.clone());
            move |window, cx| git.rename_branch(name.clone(), window, cx)
        })
        .item(
            ContextMenuEntry::new("Delete…")
                .disabled(branch.is_head)
                .handler({
                    let git = git.clone();
                    move |window, cx| git.delete_branch(name.clone(), window, cx)
                }),
        )
    }

    fn add_remote_branch_entries(
        menu: ContextMenu,
        branch: &Branch,
        git: &GitContext,
    ) -> ContextMenu {
        let Some((remote, branch)) = branch.name().split_once('/') else {
            return menu;
        };
        let (remote, branch) = (remote.to_string(), branch.to_string());
        let git = git.clone();
        menu.entry(
            format!("Delete on “{remote}”…"),
            None,
            move |window, cx| {
                git.run_if_confirmed(
                    &format!("Delete the branch “{branch}” on “{remote}”?"),
                    "The branch is deleted for everyone who uses this remote.",
                    "Delete",
                    GitOperation::DeleteRemoteBranch {
                        remote: remote.clone(),
                        branch: branch.clone(),
                    },
                    window,
                    cx,
                )
                .detach();
            },
        )
    }

    fn add_tag_entries(
        mut menu: ContextMenu,
        tag: &SharedString,
        git: &GitContext,
        cx: &App,
    ) -> ContextMenu {
        let remotes = git.remotes(cx);
        for remote in &remotes {
            let (tag, remote, git) = (tag.to_string(), remote.to_string(), git.clone());
            menu = menu.entry(
                format!("Push to “{remote}”"),
                None,
                move |window, cx| {
                    let (tag, remote) = (tag.clone(), remote.clone());
                    git.run(GitOperation::PushTag { remote, tag }, window, cx)
                        .detach();
                },
            );
        }
        menu = menu.separator().entry("Delete…", None, {
            let (tag, git) = (tag.clone(), git.clone());
            move |window, cx| {
                let response = window.prompt(
                    PromptLevel::Warning,
                    &format!("Delete the tag “{tag}”?"),
                    Some("The tag stays on remotes that have it."),
                    &["Delete", "Cancel"],
                    cx,
                );
                let (tag, git) = (tag.clone(), git.clone());
                cx.spawn(async move |cx| {
                    if response.await == Ok(0) {
                        cx.update(|cx| {
                            let message = format!("Deleted {tag}");
                            git.update("delete tag", message, cx, |repository, _| {
                                repository.delete_ref(format!("refs/tags/{tag}"))
                            });
                        });
                    }
                })
                .detach();
            }
        });
        for remote in &remotes {
            let (tag, remote, git) = (tag.to_string(), remote.to_string(), git.clone());
            menu = menu.entry(
                format!("Delete on “{remote}”…"),
                None,
                move |window, cx| {
                    git.run_if_confirmed(
                        &format!("Delete the tag “{tag}” on “{remote}”?"),
                        "The tag is deleted for everyone who uses this remote.",
                        "Delete",
                        GitOperation::DeleteRemoteTag {
                            remote: remote.clone(),
                            tag: tag.clone(),
                        },
                        window,
                        cx,
                    )
                    .detach();
                },
            );
        }
        menu
    }
}

fn add_merge_entries(mut menu: ContextMenu, revision: &str, git: &GitContext) -> ContextMenu {
    for (label, mode) in [
        ("Fast-Forward if Possible", MergeMode::FastForwardIfPossible),
        (
            "Always Create a Merge Commit",
            MergeMode::AlwaysCreateMergeCommit,
        ),
        ("Fast-Forward Only", MergeMode::FastForwardOnly),
        ("Squash into Staged Changes", MergeMode::Squash),
    ] {
        let (revision, git) = (revision.to_string(), git.clone());
        menu = menu.entry(label, None, move |window, cx| {
            let revision = revision.clone();
            git.run(GitOperation::Merge { revision, mode }, window, cx)
                .detach();
        });
    }
    menu
}

fn add_upstream_entries(
    mut menu: ContextMenu,
    branch: &SharedString,
    upstream: Option<&SharedString>,
    git: &GitContext,
    cx: &App,
) -> ContextMenu {
    let Some(repository) = git.repository.upgrade() else {
        return menu;
    };
    let set_upstream = |upstream: Option<String>| {
        let (branch, git) = (branch.to_string(), git.clone());
        move |window: &mut Window, cx: &mut App| {
            let (branch, upstream) = (branch.clone(), upstream.clone());
            git.run(GitOperation::SetUpstream { branch, upstream }, window, cx)
                .detach();
        }
    };
    let remote_branches = repository
        .read(cx)
        .branch_list
        .iter()
        .filter(|branch| branch.is_remote())
        .map(|branch| SharedString::from(branch.name().to_string()))
        .collect::<Vec<_>>();
    if remote_branches.is_empty() {
        return menu.item(ContextMenuEntry::new("No Remote Branches").disabled(true));
    }
    for name in remote_branches {
        menu = menu.toggleable_entry(
            name.clone(),
            upstream == Some(&name),
            IconPosition::Start,
            None,
            set_upstream(Some(name.to_string())),
        );
    }
    menu.when(upstream.is_some(), |menu| {
        menu.separator()
            .entry("Stop Tracking", None, set_upstream(None))
    })
}

/// Adds everything that can be done with a stash, apart from looking at it.
pub(crate) fn add_stash_entries(
    menu: ContextMenu,
    stash: &StashEntry,
    git: &GitContext,
) -> ContextMenu {
    let commit = stash.oid;
    let index = stash.index;
    menu.entry("Apply", None, {
        let git = git.clone();
        move |_, cx| git.take_stash(Some(commit), false, cx)
    })
    .entry("Pop", None, {
        let git = git.clone();
        move |_, cx| git.take_stash(Some(commit), true, cx)
    })
    .entry("Create Branch from Stash…", None, {
        let git = git.clone();
        move |window, cx| {
            let title = "Create Branch from Stash";
            git.ask_for_name(title, "", window, cx, move |name, git, window, cx| {
                git.run(GitOperation::StashBranch { name, index }, window, cx)
                    .detach();
            });
        }
    })
    .separator()
    .entry("Drop…", None, {
        let (stash, git) = (stash.clone(), git.clone());
        move |window, cx| git.drop_stash(stash.clone(), window, cx)
    })
}

/// Says which commits are lost if a local branch is deleted, unless others have all of them.
pub(crate) fn lost_commits(
    repository: &Entity<Repository>,
    branch: String,
    cx: &mut App,
) -> Task<Option<String>> {
    let subjects = repository.update(cx, |repository, _| repository.commits_only_on(branch));
    cx.background_spawn(async move {
        let subjects = match subjects.await {
            Ok(Ok(Some(subjects))) => subjects,
            _ => return Some("Commits that are only on this branch are lost.".into()),
        };
        let names = subjects
            .iter()
            .map(|subject| format!("“{subject}”"))
            .collect::<Vec<_>>();
        match names.as_slice() {
            [] => None,
            [name] => Some(format!(
                "The commit {name} is only on this branch and is lost."
            )),
            _ => Some(format!(
                "{} commits are only on this branch and are lost: {}.",
                names.len(),
                list_names(&names)
            )),
        }
    })
}

/// Says what stands in the way of an operation, if git has refused it because of the working copy.
pub(crate) fn describe_obstacle(error: &str) -> Option<String> {
    if error.contains("CONFLICT (") && error.contains("stash") {
        return Some(
            "The stash conflicts with the files here. Resolve the conflicts in Local Changes. The \
             stash is kept."
                .into(),
        );
    }
    let list_files = |files: Vec<&str>| {
        let first = files.first()?.to_string();
        Some(match files.len() {
            1 => format!("“{first}”"),
            count => format!("“{first}” and {} more", count - 1),
        })
    };
    if error.contains("would be overwritten by") {
        let files = error
            .lines()
            .skip_while(|line| !line.contains("would be overwritten by"))
            .skip(1)
            .map_while(|line| line.strip_prefix('\t'))
            .collect::<Vec<_>>();
        let has = if files.len() == 1 { "has" } else { "have" };
        let files = list_files(files)?;
        return Some(if error.contains("untracked working tree files") {
            format!("{files} would be overwritten. Move or commit new files first.")
        } else {
            format!("{files} {has} changes that would be lost. Commit or stash them first.")
        });
    }
    if [
        "resolve your current index first",
        ": needs merge",
        "you have unmerged files",
    ]
    .iter()
    .any(|text| error.contains(text))
    {
        return Some("Resolve the conflicts in Local Changes first.".into());
    }
    if error.contains("reference already exists")
        && let Some((_, tag)) = error.split_once("'refs/tags/")
        && let Some((tag, _)) = tag.split_once('\'')
    {
        return Some(format!("A tag named '{tag}' already exists"));
    }
    let refused_name = error.lines().find_map(|line| {
        let (_, reason) = line.trim().split_once("fatal: ")?;
        let is_about_name =
            reason.ends_with(" already exists") || reason.contains("is not a valid");
        is_about_name.then_some(reason)
    });
    if let Some(reason) = refused_name {
        let mut characters = reason.chars();
        let first = characters.next()?;
        return Some(first.to_uppercase().chain(characters).collect());
    }
    if error.contains("already exists, no checkout") {
        let files = error
            .lines()
            .filter_map(|line| line.strip_suffix(" already exists, no checkout"));
        let files = files.map(str::trim).collect::<Vec<_>>();
        let exist = if files.len() == 1 { "exists" } else { "exist" };
        let files = list_files(files)?;
        return Some(format!(
            "{files} {exist} already, so the new files of the stash cannot be restored."
        ));
    }
    None
}

/// Turns a task into the kind of result that the other functions of a repository have.
fn spawn_receiver(
    task: Task<anyhow::Result<()>>,
    cx: &mut Context<Repository>,
) -> futures::channel::oneshot::Receiver<anyhow::Result<()>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    cx.background_spawn(task.map(|result| {
        tx.send(result).ok();
    }))
    .detach();
    rx
}

/// Adds everything that can be done with a commit, apart from looking at it.
pub(crate) fn add_commit_entries(
    menu: ContextMenu,
    commit: Oid,
    git: &GitContext,
    cx: &App,
) -> ContextMenu {
    let run = |operation: GitOperation| {
        let git = git.clone();
        move |window: &mut Window, cx: &mut App| {
            git.run(operation.clone(), window, cx).detach();
        }
    };
    let sha = commit.to_string();
    let is_last_commit = git.repository.upgrade().is_some_and(|repository| {
        let head = &repository.read(cx).head_commit;
        head.as_ref().is_some_and(|head| head.sha == sha)
    });
    let branch = git.current_branch(cx);
    let branch_label = match &branch {
        Some(branch) => format!("“{branch}”"),
        None => "HEAD".to_string(),
    };

    menu.separator()
        .entry(
            "Checkout Commit",
            None,
            run(GitOperation::CheckoutCommit {
                commit: sha.clone(),
            }),
        )
        .entry("Create Branch Here…", None, {
            let (sha, git) = (sha.clone(), git.clone());
            move |window, cx| {
                git.create_branch(sha.clone(), &commit.display_short(), window, cx);
            }
        })
        .entry("Create Tag Here…", None, {
            let git = git.clone();
            move |window, cx| {
                let Some(repository) = git.repository.upgrade() else {
                    return;
                };
                git.workspace
                    .update(cx, |workspace, cx| {
                        create_tag_at_commit(commit, false, repository, workspace, window, cx);
                    })
                    .log_err();
            }
        })
        .separator()
        .entry(
            "Cherry-Pick Commit",
            None,
            run(GitOperation::CherryPick {
                commit: sha.clone(),
            }),
        )
        .entry(
            "Revert Commit",
            None,
            run(GitOperation::Revert {
                commit: sha.clone(),
            }),
        )
        .when(is_last_commit, |menu| {
            menu.action("Undo Commit", git::Uncommit.boxed_clone())
        })
        .entry(
            format!("Rebase {branch_label} onto This Commit"),
            None,
            run(GitOperation::Rebase { onto: sha.clone() }),
        )
        .entry("Interactive Rebase from Here…", None, {
            let git = git.clone();
            move |window, cx| InteractiveRebaseModal::open(sha.clone(), &git, window, cx)
        })
        .submenu(format!("Reset {branch_label} to This Commit"), {
            let git = git.clone();
            move |menu, _, _| add_reset_entries(menu, commit, &git)
        })
        .separator()
        .entry("Save as Patch…", None, {
            let git = git.clone();
            move |window, cx| git.save_patch(commit, window, cx)
        })
}

fn add_reset_entries(menu: ContextMenu, commit: Oid, git: &GitContext) -> ContextMenu {
    let short_sha = commit.display_short();
    let reset = |mode: fn() -> ResetMode| {
        let git = git.clone();
        let message = format!("Reset to {short_sha}");
        move |_: &mut Window, cx: &mut App| {
            git.update("reset", message.clone(), cx, |repository, cx| {
                repository.reset(commit.to_string(), mode(), cx)
            });
        }
    };
    menu.entry("Soft: Keep Changes Staged", None, reset(|| ResetMode::Soft))
        .entry(
            "Mixed: Keep Changes Unstaged",
            None,
            reset(|| ResetMode::Mixed),
        )
        .entry("Hard: Discard All Changes…", None, {
            let git = git.clone();
            move |window, cx| {
                let (question, detail) = git.describe_reset(commit, cx);
                git.run_if_confirmed(
                    &question,
                    &detail,
                    "Hard Reset",
                    GitOperation::ResetHard {
                        commit: commit.to_string(),
                    },
                    window,
                    cx,
                )
                .detach();
            }
        })
}

/// Tells about a merge, rebase, cherry-pick or revert that waits for the user.
pub(crate) fn render_operation_in_progress(
    repository: &Entity<Repository>,
    workspace: &WeakEntity<Workspace>,
    offers_changes: bool,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let git = GitContext {
        repository: repository.downgrade(),
        workspace: workspace.clone(),
    };
    let repository = repository.read(cx);
    let operation = repository.operation_in_progress.clone()?;
    let kind = operation.kind;
    let conflicts = repository.status_summary().conflict;

    let mut title = format!("{} in progress", kind.label());
    if let Some(branch) = &operation.branch {
        title = format!("{} of “{branch}” in progress", kind.label());
    }
    if let Some((step, steps)) = operation.progress {
        title.push_str(&format!(" ({step}/{steps})"));
    }
    let has_staged_changes = repository
        .cached_status()
        .any(|file| file.status.staging().has_staged());
    let is_empty = matches!(kind, InProgressKind::CherryPick | InProgressKind::Revert)
        && conflicts == 0
        && !has_staged_changes;
    let obstacle = if conflicts > 0 {
        Some("Resolve the conflicts and stage the files first")
    } else if is_empty {
        Some("There is nothing to commit. Skip it instead")
    } else {
        None
    };
    let detail = match conflicts {
        0 if is_empty => "The changes are here already".to_string(),
        0 => "No conflicts are left".to_string(),
        1 => "1 file has conflicts".to_string(),
        count => format!("{count} files have conflicts"),
    };
    let button = |id: &'static str, label: &'static str, operation: GitOperation| {
        let git = git.clone();
        Button::new(id, label)
            .style(ButtonStyle::Subtle)
            .label_size(LabelSize::Small)
            .on_click(move |_, window, cx| {
                git.run(operation.clone(), window, cx).detach();
            })
    };

    Some(
        h_flex()
            .id("git-operation-in-progress")
            .w_full()
            .flex_none()
            .flex_wrap()
            .px_2()
            .py_1p5()
            .gap_1()
            .bg(cx.theme().status().warning_background.opacity(0.5))
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .flex_grow_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Warning)
                            .size(IconSize::Small)
                            .color(Color::Warning),
                    )
                    .child(Label::new(title).size(LabelSize::Small).truncate())
                    .child(
                        Label::new(detail)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .when(offers_changes && conflicts > 0, |this| {
                        let git = git.clone();
                        this.child(
                            Button::new("show-conflicts", "Show Conflicts")
                                .label_size(LabelSize::Small)
                                .tooltip(Tooltip::text("Resolve them in the local changes"))
                                .on_click(move |_, window, cx| {
                                    git.workspace
                                        .update(cx, |workspace, cx| {
                                            show_local_changes(workspace, window, cx)
                                        })
                                        .log_err();
                                }),
                        )
                    })
                    .child(
                        button(
                            "continue-git-operation",
                            "Continue",
                            GitOperation::Continue(kind),
                        )
                        .style(ButtonStyle::Filled)
                        .disabled(obstacle.is_some())
                        .when_some(obstacle, |button, obstacle| {
                            button.tooltip(Tooltip::text(obstacle))
                        }),
                    )
                    .when(kind.can_skip(), |this| {
                        this.child(
                            button("skip-git-operation", "Skip", GitOperation::Skip(kind))
                                .tooltip(Tooltip::text("Leave out this commit")),
                        )
                    })
                    .child({
                        let git = git.clone();
                        Button::new("abort-git-operation", "Abort")
                            .style(ButtonStyle::Subtle)
                            .label_size(LabelSize::Small)
                            .tooltip(Tooltip::text("Go back to where the branch was before"))
                            .on_click(move |_, window, cx| abort(kind, &git, window, cx))
                    }),
            ),
    )
}

fn abort(kind: InProgressKind, git: &GitContext, window: &mut Window, cx: &mut App) {
    git.run_if_confirmed(
        &format!("Abort the {}?", kind.label().to_lowercase()),
        "Everything goes back to how it was before. The conflicts you have resolved are lost.",
        "Abort",
        GitOperation::Abort(kind),
        window,
        cx,
    )
    .detach();
}

pub(crate) fn register(workspace: &mut Workspace) {
    workspace.register_action(|workspace, _: &MergeBranch, window, cx| {
        integrate_branch("Merge", workspace, window, cx, |revision| {
            GitOperation::Merge {
                revision,
                mode: MergeMode::default(),
            }
        });
    });
    workspace.register_action(|workspace, _: &RebaseOntoBranch, window, cx| {
        integrate_branch("Rebase onto", workspace, window, cx, |onto| {
            GitOperation::Rebase { onto }
        });
    });
    workspace.register_action(|workspace, _: &ContinueOperation, window, cx| {
        with_operation_in_progress(workspace, window, cx, |kind, git, window, cx| {
            git.run(GitOperation::Continue(kind), window, cx).detach();
        });
    });
    workspace.register_action(|workspace, _: &SkipOperation, window, cx| {
        with_operation_in_progress(workspace, window, cx, |kind, git, window, cx| {
            if kind.can_skip() {
                git.run(GitOperation::Skip(kind), window, cx).detach();
            } else {
                git.show_error("skip", anyhow!("a merge has no commits to skip"), cx);
            }
        });
    });
    workspace.register_action(|workspace, _: &AbortOperation, window, cx| {
        with_operation_in_progress(workspace, window, cx, abort);
    });
    workspace.register_action(|workspace, _: &ApplyPatch, window, cx| {
        if let Some(git) = GitContext::active(workspace, cx) {
            git.apply_patch(window, cx);
        }
    });
}

fn with_operation_in_progress(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    run: impl FnOnce(InProgressKind, &GitContext, &mut Window, &mut App),
) {
    let Some(git) = GitContext::active(workspace, cx) else {
        return;
    };
    let operation = git
        .repository
        .upgrade()
        .and_then(|repository| repository.read(cx).operation_in_progress.clone());
    match operation {
        Some(operation) => run(operation.kind, &git, window, cx),
        None => git.show_toast(
            "No merge, rebase, cherry-pick or revert is in progress",
            IconName::Info,
            Color::Muted,
            cx,
        ),
    }
}

/// Lets the user pick a branch to merge or to rebase onto.
fn integrate_branch(
    verb: &'static str,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    operation: fn(String) -> GitOperation,
) {
    let Some(git) = GitContext::active(workspace, cx) else {
        return;
    };
    let Some(repository) = git.repository.upgrade() else {
        return;
    };
    let branches = repository
        .read(cx)
        .branch_list
        .iter()
        .filter(|branch| !branch.is_head)
        .map(|branch| SharedString::from(branch.name().to_string()))
        .collect::<Vec<_>>();
    if branches.is_empty() {
        let message = "There is no other branch";
        git.show_toast(message, IconName::Info, Color::Muted, cx);
        return;
    }
    let prompt = format!("{verb}…");
    let is_only_branch = branches.len() == 1;
    let workspace = cx.weak_entity();
    cx.spawn_in(window, async move |_, cx| {
        let picked = cx
            .update(|window, cx| {
                picker_prompt::prompt(&prompt, branches.clone(), workspace, window, cx)
            })
            .log_err()?
            .await?;
        let branch = branches.get(picked)?.clone();
        if is_only_branch {
            let response = cx
                .update(|window, cx| {
                    window.prompt(
                        PromptLevel::Info,
                        &format!("{verb} “{branch}”?"),
                        None,
                        &[verb, "Cancel"],
                        cx,
                    )
                })
                .log_err()?;
            if response.await != Ok(0) {
                return None;
            }
        }
        cx.update(|window, cx| git.run(operation(branch.to_string()), window, cx))
            .log_err()?
            .await;
        Some(())
    })
    .detach();
}

/// Asks for the name and the address of a remote, and adds it.
pub(crate) struct AddRemoteModal {
    name: Entity<Editor>,
    url: Entity<Editor>,
    confirm: Option<Box<dyn FnOnce(String, String, &mut App)>>,
}

impl AddRemoteModal {
    pub(crate) fn new(
        initial_name: &str,
        confirm: impl FnOnce(String, String, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Name", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor.set_text(initial_name, window, cx);
            editor
        });
        let url = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("https://… or git@…", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });
        Self {
            name,
            url,
            confirm: Some(Box::new(confirm)),
        }
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn switch_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.focus_handle(cx);
        let next = if url.is_focused(window) {
            self.name.focus_handle(cx)
        } else {
            url
        };
        window.focus(&next, cx);
    }

    pub(crate) fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).text(cx).trim().to_string();
        let url = self.url.read(cx).text(cx).trim().to_string();
        if name.is_empty() || url.is_empty() {
            self.switch_field(window, cx);
            return;
        }
        if let Some(confirm) = self.confirm.take() {
            confirm(name, url, cx);
        }
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for AddRemoteModal {}
impl ModalView for AddRemoteModal {}

impl Focusable for AddRemoteModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.url.focus_handle(cx)
    }
}

impl Render for AddRemoteModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitAddRemoteModal")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|this, _: &editor::actions::Tab, window, cx| {
                this.switch_field(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &editor::actions::Backtab, window, cx| {
                    this.switch_field(window, cx)
                }),
            )
            .elevation_2(cx)
            .w(rems(34.))
            .gap_1p5()
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .gap_1p5()
                    .child(Icon::new(IconName::CloudDownload).size(IconSize::XSmall))
                    .child(Headline::new("Add Remote").size(HeadlineSize::XSmall)),
            )
            .child(modal_field("Name", &self.name))
            .child(modal_field("URL", &self.url))
            .child(modal_footer("Add Remote", self.name.focus_handle(cx), cx))
    }
}

/// A labeled input of a dialog that has several.
pub(crate) fn modal_field(label: &'static str, editor: &Entity<Editor>) -> impl IntoElement {
    h_flex()
        .px_3()
        .gap_2()
        .child(
            div()
                .w(rems(4.))
                .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
        )
        .child(div().flex_1().child(editor.clone()))
}

/// The buttons at the bottom of a dialog. They do the same as Escape and Enter in its input.
pub(crate) fn modal_footer(
    confirm_label: &'static str,
    focus_handle: FocusHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let button = |label: &'static str, action: Box<dyn Action>| {
        let focus_handle = focus_handle.clone();
        Button::new(label, label)
            .label_size(LabelSize::Small)
            .on_click(move |_, window, cx| {
                focus_handle.dispatch_action(action.as_ref(), window, cx);
            })
    };
    let confirm_key = KeyBinding::for_action_in(&Confirm, &focus_handle, cx);
    h_flex()
        .w_full()
        .p_1p5()
        .gap_1()
        .justify_end()
        .border_t_1()
        .border_color(cx.theme().colors().border_variant)
        .child(button("Cancel", Box::new(Cancel)))
        .child(button(confirm_label, Box::new(Confirm)).key_binding(confirm_key))
}

impl NameModal {
    /// Returns what the title says that is done, such as "Rename".
    fn confirm_label(&self) -> &'static str {
        ["Create", "Rename", "Start", "Track"]
            .into_iter()
            .find(|verb| self.title.starts_with(verb))
            .unwrap_or("OK")
    }
}

type ConfirmName = Box<dyn FnOnce(String, &GitContext, &mut Window, &mut App)>;

/// Asks for the name of a branch, or for other text.
struct NameModal {
    title: SharedString,
    editor: Entity<Editor>,
    is_branch_name: bool,
    git: GitContext,
    confirm: Option<ConfirmName>,
}

impl NameModal {
    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text(cx);
        let name = if self.is_branch_name {
            normalize_branch_name(&text)
        } else {
            text.trim().to_string()
        };
        if name.is_empty() {
            return;
        }
        if let Some(confirm) = self.confirm.take() {
            confirm(name, &self.git, window, cx);
        }
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for NameModal {}
impl ModalView for NameModal {}

impl Focusable for NameModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for NameModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitNameModal")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_2(cx)
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::GitBranch).size(IconSize::XSmall))
                    .child(Headline::new(self.title.clone()).size(HeadlineSize::XSmall)),
            )
            .child(div().px_3().pb_2().w_full().child(self.editor.clone()))
            .child(modal_footer(
                self.confirm_label(),
                self.editor.focus_handle(cx),
                cx,
            ))
    }
}

#[cfg(test)]
mod tests;
