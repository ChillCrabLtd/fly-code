//! The way back from a worktree that was made for a branch: comparing, merging and removing it.

use crate::{
    branch_diff::BranchDiff,
    git_operations::{GitContext, list_names, lost_commits},
    git_panel,
};
use anyhow::{Context as _, Result};
use git::{
    operation::{GitOperation, MergeMode},
    repository::WorktreeLosses,
};
use git_ui_core::{
    branch_worktree::{OpenedFolder, WorktreeOrigin, show_folder},
    created_worktrees::forget_created_worktree,
    worktree_losses::{describe_folder, describe_losses},
};
use gpui::{
    App, AsyncApp, AsyncWindowContext, Context, Entity, PromptLevel, SharedString, WeakEntity,
    Window,
};
use project::git_store::Repository;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use ui::{Color, IconName};
use util::ResultExt as _;
use workspace::{CloseIntent, Workspace, notifications::DetachAndPromptErr as _};

/// How long the state of the files can take to follow the last change of an agent.
const STATUS_DELAY: Duration = Duration::from_millis(500);
/// How long a closed window and its agents get before their folder is deleted.
const CLOSE_DELAY: Duration = Duration::from_millis(300);

/// The worktree that a workspace has open, and where it came from.
#[derive(Clone)]
pub struct BranchWorktree {
    pub repository: Entity<Repository>,
    pub origin: WorktreeOrigin,
}

impl BranchWorktree {
    /// Returns the worktree of a repository, if it was made for a branch of its own.
    pub fn of(repository: &Entity<Repository>, cx: &App) -> Option<Self> {
        let snapshot = repository.read(cx);
        if !snapshot.is_linked_worktree() {
            return None;
        }
        Some(Self {
            origin: WorktreeOrigin::of(&snapshot.work_directory_abs_path, cx)?,
            repository: repository.clone(),
        })
    }

    pub fn branch(&self, cx: &App) -> Option<SharedString> {
        let branch = self.repository.read(cx).branch.as_ref()?;
        Some(branch.name().to_string().into())
    }

    /// What is merged and compared: the branch, or the commit if none is checked out.
    fn revision(&self, cx: &App) -> Option<String> {
        self.branch(cx).map(Into::into).or_else(|| {
            let commit = self.repository.read(cx).head_commit.as_ref()?;
            Some(commit.sha.to_string())
        })
    }

    /// The files with changes that are not committed, by their path in the repository.
    pub fn uncommitted_files(&self, cx: &App) -> Vec<String> {
        self.repository
            .read(cx)
            .status()
            .map(|entry| entry.repo_path.as_unix_str().to_string())
            .collect()
    }

    /// Shows everything that was changed since the worktree was made, committed or not.
    pub fn show_changes(
        &self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let project = workspace.project().clone();
        BranchDiff::deploy_branch_diff_with_base_ref(
            workspace,
            project,
            self.repository.clone(),
            self.origin.base().to_string().into(),
            None,
            None,
            window,
            cx,
        );
    }

    /// Shows the changes that are not committed, with the field for the message.
    pub fn show_uncommitted_changes(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        git_panel::show_local_changes(workspace, window, cx);
    }

    /// Brings the window forward that the worktree was made from.
    pub fn show_origin(
        &self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let folder = self.origin.folder.clone();
        let show = show_folder(folder, workspace.app_state().clone(), cx);
        cx.spawn(async move |_, _| show.await.map(|_| ()))
            .detach_and_prompt_err("The project could not be opened", window, cx, |_, _, _| {
                None
            });
    }

    /// Asks, then merges the branch where the worktree was made from. The window there comes
    /// forward and shows the result.
    pub fn merge(
        &self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let (Some(revision), Some(base)) = (self.revision(cx), self.origin.branch.clone()) else {
            return;
        };
        let folder = self.origin.folder.clone();
        let app_state = workspace.app_state().clone();
        let uncommitted = self.uncommitted_files(cx);
        let mut detail = format!("It is merged in {}.", folder.display());
        let mut answers = vec!["Merge", "Cancel"];
        if !uncommitted.is_empty() {
            detail.push_str(&format!(
                "\n\nA merge only takes commits. {} not committed, so {} not part of it: {}.",
                count_files(uncommitted.len(), "is", "are"),
                if uncommitted.len() == 1 {
                    "it is"
                } else {
                    "they are"
                },
                list_names(&uncommitted)
            ));
            answers = vec!["Show Uncommitted Changes", "Merge Without Them", "Cancel"];
        }
        let answer = window.prompt(
            if uncommitted.is_empty() {
                PromptLevel::Info
            } else {
                PromptLevel::Warning
            },
            &format!("Merge “{revision}” into “{base}”?"),
            Some(&detail),
            &answers,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer
                .await
                .ok()
                .and_then(|index| answers.get(index).copied());
            match answer {
                Some("Show Uncommitted Changes") => {
                    this.update_in(cx, Self::show_uncommitted_changes)?;
                    return Ok(());
                }
                Some("Merge" | "Merge Without Them") => {}
                _ => return Ok(()),
            }
            let (opened, repository) = cx
                .update(|_, cx| show_folder(folder.clone(), app_state, cx))?
                .await?;
            opened.window.update(cx, |_, window, cx| {
                let checked_out = repository
                    .read(cx)
                    .branch
                    .as_ref()
                    .map(|branch| branch.name().to_string());
                if checked_out.as_ref() != Some(&base) {
                    let checked_out = checked_out
                        .map(|branch| format!("“{branch}”"))
                        .unwrap_or_else(|| "a single commit".into());
                    let detail = format!(
                        "{} has {checked_out} checked out. Check out “{base}” there, then merge \
                         again.",
                        folder.display()
                    );
                    let message = format!("“{revision}” was not merged");
                    drop(window.prompt(PromptLevel::Warning, &message, Some(&detail), &["OK"], cx));
                    return;
                }
                let git = GitContext {
                    repository: repository.downgrade(),
                    workspace: opened.workspace.downgrade(),
                };
                let mode = MergeMode::default();
                git.run(GitOperation::Merge { revision, mode }, window, cx)
                    .detach();
            })
        })
        .detach_and_prompt_err("The branch was not merged", window, cx, |error, _, _| {
            Some(format!("{error:#}"))
        });
    }

    /// Asks, then removes the worktree and its branch and closes the window. The question names
    /// what is lost, and is asked again if there is more of it by the time everything has stopped.
    ///
    /// `working_sessions` is how many agents are still working in this window. `stop` stops them.
    pub fn remove(
        &self,
        working_sessions: usize,
        stop: impl FnOnce(&mut App) + 'static,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let this = self.clone();
        let app_state = workspace.app_state().clone();
        let task = cx.spawn_in(window, async move |workspace, cx| {
            let losses = this.losses(&workspace, cx).await?;
            if !losses.confirm(&this, working_sessions, cx).await? {
                return Ok(());
            }
            cx.update(|_, cx| stop(cx))?;
            this.wait_for_status(cx).await;
            let current = this.losses(&workspace, cx).await?;
            if !losses.covers(&current) && !current.confirm(&this, 0, cx).await? {
                return Ok(());
            }

            let folder = this.folder_to_return_to(&app_state, cx).await;
            let (opened, repository) = cx
                .update(|_, cx| show_folder(folder, app_state, cx))?
                .await?;
            let close = workspace.update_in(cx, |workspace, window, cx| {
                workspace.prepare_to_close(CloseIntent::CloseWindow, window, cx)
            })?;
            if !close.await? {
                return Ok(());
            }
            let path = this.repository.read_with(cx, |repository, _| {
                repository.work_directory_abs_path.to_path_buf()
            });
            let branch = this
                .removable_branch(cx)
                .filter(|_| current.branch.is_some());
            let needs_force = current.content.needs_force();
            cx.update(|window, cx| {
                window.remove_window();
                finish_removal(path, branch, needs_force, &opened, repository, cx);
            })
        });
        task.detach_and_prompt_err("The worktree was not removed", window, cx, |error, _, _| {
            Some(format!("{error:#}"))
        });
    }

    /// The branch that goes with the worktree. Another one that was checked out later stays.
    fn removable_branch(&self, cx: &mut AsyncWindowContext) -> Option<String> {
        cx.update(|_, cx| self.branch(cx))
            .ok()
            .flatten()
            .map(String::from)
            .filter(|branch| *branch == self.origin.new_branch)
    }

    /// Waits until git has been asked for the state of the files after the last change.
    async fn wait_for_status(&self, cx: &mut AsyncWindowContext) {
        cx.background_executor().timer(STATUS_DELAY).await;
        self.repository
            .update(cx, |repository, _| repository.barrier())
            .await
            .ok();
    }

    async fn folder_to_return_to(
        &self,
        app_state: &workspace::AppState,
        cx: &mut AsyncWindowContext,
    ) -> PathBuf {
        let folder = self.origin.folder.clone();
        if app_state.fs.is_dir(&folder).await {
            return folder;
        }
        self.repository
            .read_with(cx, |repository, _| {
                repository.main_worktree_abs_path().map(Path::to_path_buf)
            })
            .unwrap_or(folder)
    }

    async fn losses(
        &self,
        workspace: &WeakEntity<Workspace>,
        cx: &mut AsyncWindowContext,
    ) -> Result<Losses> {
        let branch = self.removable_branch(cx);
        let commits = match &branch {
            Some(branch) => {
                let branch = branch.clone();
                cx.update(|_, cx| lost_commits(&self.repository, branch, cx))?
                    .await
            }
            None => None,
        };
        let path = self.repository.read_with(cx, |repository, _| {
            repository.work_directory_abs_path.to_path_buf()
        });
        let found = self
            .repository
            .update(cx, |repository, _| repository.worktree_losses(path))
            .await
            .context("the operation was canceled")??;
        let mut content = match found {
            Some(content) => content,
            None => WorktreeLosses {
                uncommitted: cx.update(|_, cx| self.uncommitted_files(cx))?,
                ..Default::default()
            },
        };
        if branch.is_some() {
            content.detached_commits.clear();
        }
        let unsaved = workspace.read_with(cx, |workspace, cx| {
            workspace.items(cx).filter(|item| item.is_dirty(cx)).count()
        })?;
        let head = self.repository.read_with(cx, |repository, _| {
            let commit = repository.head_commit.as_ref()?;
            Some(commit.sha.clone())
        });
        Ok(Losses {
            branch,
            commits,
            content,
            unsaved,
            head,
        })
    }
}

/// What is gone after a worktree was removed.
struct Losses {
    branch: Option<String>,
    /// Which commits only the branch has.
    commits: Option<String>,
    /// What only the folder has.
    content: WorktreeLosses,
    /// How many tabs have changes that are not saved.
    unsaved: usize,
    head: Option<SharedString>,
}

impl Losses {
    /// Whether an answer about these losses also holds for the others.
    fn covers(&self, others: &Self) -> bool {
        self.content.covers(&others.content)
            && others.unsaved <= self.unsaved
            && others.head == self.head
            && others.branch == self.branch
    }

    async fn confirm(
        &self,
        worktree: &BranchWorktree,
        working_sessions: usize,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        let folder = worktree.repository.read_with(cx, |repository, _| {
            repository.work_directory_abs_path.clone()
        });
        let mut losses = describe_losses(&self.content);
        if self.unsaved > 0 {
            losses.push("Changes that are not saved yet are lost.".to_string());
        }
        losses.extend(self.commits.clone());
        let has_losses = !losses.is_empty();
        if working_sessions > 0 {
            losses.push(match working_sessions {
                1 => "An agent is still working here and is stopped.".to_string(),
                count => format!("{count} agents are still working here and are stopped."),
            });
        }
        if !has_losses {
            losses.push(if self.branch.is_some() {
                "Everything is committed, and other branches have all commits.".to_string()
            } else {
                "Everything is committed, and the checked out branch stays.".to_string()
            });
        }
        losses.push(describe_folder(
            &folder.display().to_string(),
            &self.content,
        ));
        let question = match &self.branch {
            Some(branch) => format!("Remove the worktree and the branch “{branch}”?"),
            None => "Remove the worktree?".to_string(),
        };
        let answer = cx.update(|window, cx| {
            window.prompt(
                if has_losses {
                    PromptLevel::Critical
                } else {
                    PromptLevel::Info
                },
                &question,
                Some(&losses.join("\n\n")),
                &[
                    if has_losses {
                        "Remove Anyway"
                    } else {
                        "Remove"
                    },
                    "Cancel",
                ],
                cx,
            )
        })?;
        Ok(answer.await == Ok(0))
    }
}

/// Removes the worktree from the window that it was made from, once its own one has closed.
fn finish_removal(
    path: PathBuf,
    branch: Option<String>,
    needs_force: bool,
    opened: &OpenedFolder,
    repository: Entity<Repository>,
    cx: &mut App,
) {
    let git = GitContext {
        repository: repository.downgrade(),
        workspace: opened.workspace.downgrade(),
    };
    let message = match &branch {
        Some(branch) => format!("Removed the worktree and the branch {branch}"),
        None => "Removed the worktree".to_string(),
    };
    cx.spawn(async move |cx| {
        cx.background_executor().timer(CLOSE_DELAY).await;
        let result = remove_from_disk(path, branch, needs_force, &repository, cx).await;
        cx.update(|cx| match result {
            Ok(()) => git.show_toast(message, IconName::Check, Color::Success, cx),
            Err(error) => git.show_error("worktree remove", error, cx),
        });
    })
    .detach();
}

async fn remove_from_disk(
    path: PathBuf,
    branch: Option<String>,
    needs_force: bool,
    repository: &Entity<Repository>,
    cx: &mut AsyncApp,
) -> Result<()> {
    repository
        .update(cx, |repository, _| {
            repository.remove_worktree(path.clone(), needs_force)
        })
        .await
        .context("the operation was canceled")??;
    if let Some(parent) = path.parent().map(Path::to_path_buf) {
        cx.background_executor()
            .spawn(async move { std::fs::remove_dir(parent) })
            .await
            .ok();
    }
    let forget = cx.update(|cx| WorktreeOrigin::forget(&path, cx));
    forget.await.log_err();
    let forget = cx.update(|cx| forget_created_worktree(&path, None, cx));
    forget.await.log_err();
    if let Some(branch) = branch {
        repository
            .update(cx, |repository, _| {
                repository.delete_branch(false, branch, true)
            })
            .await
            .context("the operation was canceled")??;
    }
    Ok(())
}

/// Says how many files there are, followed by the right form of a verb.
fn count_files(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 file {one}"),
        count => format!("{count} files {many}"),
    }
}
