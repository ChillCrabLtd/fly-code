//! Worktrees with a branch of their own, for work that is merged back later.
//!
//! [`create`] makes one next to the other worktrees of the repository and opens it in its own
//! window. Where it came from is recorded as a [`WorktreeOrigin`], so that the way back is known
//! even after a restart.

use crate::created_worktrees::record_created_worktree_for_repo;
use anyhow::{Context as _, Result, anyhow, bail};
use collections::HashSet;
use db::kvp::KeyValueStore;
use git::repository::CreateWorktreeTarget;
use gpui::{App, AsyncApp, Context, Entity, Task, Window, WindowHandle};
use project::{
    git_store::Repository,
    project_settings::ProjectSettings,
    trusted_worktrees::{PathTrust, TrustedWorktrees},
};
use serde::{Deserialize, Serialize};
use settings::Settings as _;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
};
use util::ResultExt as _;
use workspace::{AppState, MultiWorkspace, OpenMode, OpenResult, Workspace};

const NAMESPACE: &str = "worktree_origins";

/// Where a worktree was made from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeOrigin {
    /// The branch that was made for the worktree. It can have another one checked out by now.
    pub new_branch: String,
    /// The branch that was checked out there, unless there was none.
    pub branch: Option<String>,
    /// The commit that the new branch started at.
    pub commit: String,
    /// The folder that was open.
    pub folder: PathBuf,
}

impl WorktreeOrigin {
    /// Returns the origin of a worktree that was made with [`create`].
    pub fn of(worktree: &Path, cx: &App) -> Option<Self> {
        let value = KeyValueStore::global(cx)
            .scoped(NAMESPACE)
            .read(&worktree.to_string_lossy())
            .log_err()??;
        serde_json::from_str(&value).log_err()
    }

    /// What the work is compared with and merged into.
    pub fn base(&self) -> &str {
        self.branch.as_deref().unwrap_or(&self.commit)
    }

    fn record(&self, worktree: &Path, cx: &App) -> impl Future<Output = Result<()>> + use<> {
        let store = KeyValueStore::global(cx);
        let key = worktree.to_string_lossy().into_owned();
        let value = serde_json::to_string(self);
        async move { store.scoped(NAMESPACE).write(key, value?).await }
    }

    /// Forgets a worktree that does not exist anymore.
    pub fn forget(worktree: &Path, cx: &App) -> impl Future<Output = Result<()>> + use<> {
        let store = KeyValueStore::global(cx);
        let key = worktree.to_string_lossy().into_owned();
        async move { store.scoped(NAMESPACE).delete(key).await }
    }
}

/// A folder that was opened in a window of its own.
#[derive(Clone)]
pub struct OpenedFolder {
    pub window: WindowHandle<MultiWorkspace>,
    pub workspace: Entity<Workspace>,
}

/// Returns where the worktree for a new branch goes.
pub fn path_for(repository: &Entity<Repository>, branch: &str, cx: &App) -> Result<PathBuf> {
    let directory = &ProjectSettings::get_global(cx).git.worktree_directory;
    repository
        .read(cx)
        .path_for_new_linked_worktree(branch, directory)
}

/// Creates a branch at the checked out commit and a worktree for it, and opens that in a new
/// window. The new folder is only trusted if the folder of this workspace is.
pub fn create(
    workspace: &mut Workspace,
    repository: Entity<Repository>,
    branch: String,
    _: &mut Window,
    cx: &mut Context<Workspace>,
) -> Task<Result<OpenedFolder>> {
    let project = workspace.project().clone();
    let Some(folder) = project
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path())
        .find(|folder| {
            let root = &repository.read(cx).work_directory_abs_path;
            folder.starts_with(root) || root.starts_with(folder)
        })
    else {
        return Task::ready(Err(anyhow!("The project has no folder")));
    };
    let is_trusted = workspace.is_directory_trusted(&folder, cx);
    let app_state = workspace.app_state().clone();
    let path = path_for(&repository, &branch, cx);
    let (root, origin) = {
        let repository = repository.read(cx);
        let origin = repository
            .head_commit
            .as_ref()
            .map(|commit| WorktreeOrigin {
                new_branch: branch.clone(),
                branch: repository
                    .branch
                    .as_ref()
                    .map(|branch| branch.name().to_string()),
                commit: commit.sha.to_string(),
                folder: folder.to_path_buf(),
            });
        (repository.work_directory_abs_path.clone(), origin)
    };
    cx.spawn(async move |_, cx| {
        let origin = origin.context("The repository has no commit yet")?;
        let path = path?;
        if app_state.fs.metadata(&path).await?.is_some() {
            bail!("{} already exists", path.display());
        }
        let target = CreateWorktreeTarget::NewBranch {
            branch_name: branch,
            base_sha: Some(origin.commit.clone()),
        };
        repository
            .update(cx, |repository, _| {
                repository.create_worktree(target, path.clone())
            })
            .await
            .context("Creating the worktree was canceled")??;
        let path = app_state.fs.canonicalize(&path).await.unwrap_or(path);
        record_created_worktree_for_repo(&repository, &path, None, cx).await;
        cx.update(|cx| origin.record(&path, cx)).await.log_err();

        let subfolder = folder.strip_prefix(&root).unwrap_or(Path::new(""));
        let open_path = match app_state.fs.metadata(&path.join(subfolder)).await {
            Ok(Some(folder)) if folder.is_dir && !subfolder.as_os_str().is_empty() => {
                path.join(subfolder)
            }
            _ => path,
        };
        let folder = open_path.display().to_string();
        let opened = open_in_new_window(open_path, is_trusted, app_state, cx)
            .await
            .with_context(|| format!("The worktree is in {folder}, but it could not be opened"))?;
        opened
            .window
            .update(cx, |_, window, cx| {
                opened.workspace.update(cx, |workspace, cx| {
                    workspace.run_create_worktree_tasks(window, cx)
                })
            })
            .log_err();
        Ok(opened)
    })
}

/// Opens a folder in a new window and waits until its panels are there. If `is_trusted` is not
/// set, the user is asked about a folder that is not trusted yet, as always.
async fn open_in_new_window(
    folder: PathBuf,
    is_trusted: bool,
    app_state: Arc<AppState>,
    cx: &mut AsyncApp,
) -> Result<OpenedFolder> {
    let trusted_folder = is_trusted.then(|| folder.clone());
    let trust = move |workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
        let Some((folder, trusted)) = trusted_folder.zip(TrustedWorktrees::try_get_global(cx))
        else {
            return;
        };
        let store = workspace.project().read(cx).worktree_store();
        let worktree = store
            .read(cx)
            .worktrees()
            .find(|worktree| worktree.read(cx).abs_path().as_ref() == folder)
            .map(|worktree| PathTrust::Worktree(worktree.read(cx).id()));
        if let Some(worktree) = worktree {
            trusted.update(cx, |trusted, cx| {
                trusted.trust(&store, HashSet::from_iter([worktree]), cx)
            });
        }
    };
    let OpenResult {
        window, workspace, ..
    } = cx
        .update(|cx| {
            Workspace::new_local(
                vec![folder],
                app_state,
                None,
                None,
                Some(Box::new(trust)),
                OpenMode::NewWindow,
                cx,
            )
        })
        .await?;
    let panels = workspace.update(cx, |workspace, _| workspace.take_panels_task());
    if let Some(panels) = panels {
        panels.await.log_err();
    }
    Ok(OpenedFolder { window, workspace })
}

/// Finds the window that has a folder open.
pub fn find_open_folder(folder: &Path, cx: &App) -> Option<OpenedFolder> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<MultiWorkspace>())
        .find_map(|window| {
            let workspace = window
                .read(cx)
                .ok()?
                .workspaces()
                .find(|workspace| {
                    workspace
                        .read(cx)
                        .project()
                        .read(cx)
                        .visible_worktrees(cx)
                        .any(|worktree| worktree.read(cx).abs_path().as_ref() == folder)
                })?
                .clone();
            Some(OpenedFolder { window, workspace })
        })
}

/// Brings the window with a folder forward, or opens the folder in a new one. Waits until its
/// repository is known.
pub fn show_folder(
    folder: PathBuf,
    app_state: Arc<AppState>,
    cx: &mut App,
) -> Task<Result<(OpenedFolder, Entity<Repository>)>> {
    cx.spawn(async move |cx| {
        let is_folder = app_state
            .fs
            .metadata(&folder)
            .await?
            .is_some_and(|metadata| metadata.is_dir);
        if !is_folder {
            bail!("{} does not exist anymore", folder.display());
        }
        let opened = match cx.update(|cx| find_open_folder(&folder, cx)) {
            Some(opened) => {
                opened.window.update(cx, |windows, window, cx| {
                    window.activate_window();
                    windows.activate(opened.workspace.clone(), None, window, cx);
                })?;
                opened
            }
            None => open_in_new_window(folder, false, app_state, cx).await?,
        };
        let scan = opened.workspace.update(cx, |workspace, cx| {
            workspace.project().read(cx).wait_for_initial_scan(cx)
        });
        scan.await;
        let repository = opened
            .workspace
            .update(cx, |workspace, cx| {
                workspace.project().read(cx).active_repository(cx)
            })
            .context("The folder has no git repository")?;
        repository
            .update(cx, |repository, _| repository.barrier())
            .await
            .ok();
        Ok((opened, repository))
    })
}

/// The names of the branches and of the worktree folders that a new branch cannot have.
pub fn taken_names(repository: &Entity<Repository>, cx: &App) -> HashSet<String> {
    let repository = repository.read(cx);
    let branches = repository
        .branch_list
        .iter()
        .filter(|branch| !branch.is_remote())
        .map(|branch| branch.name().to_string());
    let folders = repository.linked_worktrees().iter().filter_map(|worktree| {
        let name = worktree.path.parent()?.file_name()?;
        Some(name.to_string_lossy().into_owned())
    });
    branches.chain(folders).collect()
}

/// Says what is wrong with a name for a branch, if git does not accept it.
pub fn check_branch_name(name: &str) -> Option<&'static str> {
    let has_bad_character = name.chars().any(|character| {
        character.is_whitespace()
            || character.is_control()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    });
    let has_bad_part = name.split('/').any(|part| {
        part.is_empty() || part.starts_with('.') || part.ends_with('.') || part.ends_with(".lock")
    });
    if name.is_empty() {
        Some("Enter a name")
    } else if has_bad_character || name.contains("..") || name.contains("@{") || name == "@" {
        Some("A branch name cannot have spaces or special characters")
    } else if has_bad_part || name.starts_with('-') || name == "HEAD" {
        Some("This is not a valid branch name")
    } else {
        None
    }
}

/// Makes a name for a branch from what the user has written, or a random one.
pub fn suggest_name(text: &str, taken: &HashSet<String>) -> String {
    const MAX_WORDS: usize = 5;
    const MAX_LENGTH: usize = 40;
    let line = text.lines().find(|line| !line.trim().is_empty());
    let mut name = String::new();
    for word in line
        .unwrap_or_default()
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(MAX_WORDS)
    {
        if name.len() + word.len() + 1 > MAX_LENGTH {
            break;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.push_str(&word.to_ascii_lowercase());
    }
    if name.len() < 3 {
        let names = taken.iter().map(String::as_str).collect::<Vec<_>>();
        return crate::worktree_names::generate_worktree_name(&names, &mut rand::rng())
            .unwrap_or_else(|| "worktree".into());
    }
    if !taken.contains(&name) {
        return name;
    }
    (2..)
        .map(|number| format!("{name}-{number}"))
        .find(|name| !taken.contains(name))
        .unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_names_that_are_free() {
        let taken = HashSet::from_iter(["fix-the-login".to_string()]);
        assert_eq!(suggest_name("Fix the login!", &taken), "fix-the-login-2");
        assert_eq!(suggest_name("\n  Add dark mode", &taken), "add-dark-mode");
        assert!(check_branch_name(&suggest_name("", &taken)).is_none());
        assert!(check_branch_name(&suggest_name("…", &taken)).is_none());
    }

    #[test]
    fn refuses_names_that_git_refuses() {
        for name in [
            "", "a b", "a..b", "/a", "a/", "-a", "a.lock", ".a", "HEAD", "a:b",
        ] {
            assert!(check_branch_name(name).is_some(), "{name:?}");
        }
        assert!(check_branch_name("feature/new-login_2").is_none());
    }
}
