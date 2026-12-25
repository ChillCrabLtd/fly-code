//! Keeps track of what has changed in the working copy of a repository.
//!
//! Git says that a file with a new name was deleted and another one added. Both are shown as one
//! renamed file, so everything that lists or counts changes gets them from here.

use crate::{
    git_panel::{GitPanel, GitStatusEntry},
    renames::find_renames,
};
use anyhow::Result;
use collections::HashMap;
use futures::channel::oneshot;
use git::{
    repository::RepoPath,
    status::{FileStatus, StatusCode, TrackedStatus},
};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString, Subscription, Task,
    WeakEntity,
};
use project::{
    Fs, Project,
    git_store::{CommitFile, Repository, RepositoryEvent},
};
use std::{future::Future, sync::Arc, time::Duration};
use util::ResultExt as _;

/// Changes often come in a row, such as when a command writes many files. Only the last one leads to
/// a search for renamed files.
const RENAMES_DELAY: Duration = Duration::from_millis(100);
/// With more deleted or added files, none of them is compared to find those that were renamed.
const MAX_RENAME_CANDIDATES: usize = 60;
/// Larger new files are not read to find out whether they were renamed.
const MAX_RENAMED_FILE_SIZE: u64 = 1024 * 1024;

/// Where a file with a new name comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rename {
    pub(crate) old_path: RepoPath,
    /// The file before and after, as if one commit had changed it.
    pub(crate) change: Arc<CommitFile>,
}

/// The renamed files by their new path.
pub(crate) type Renames = HashMap<RepoPath, Rename>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Unstaged,
    Staged,
}

impl Side {
    pub(crate) fn is_staged(self) -> bool {
        self == Self::Staged
    }

    /// Leaves out the changes that the other side has.
    pub(crate) fn status(self, status: FileStatus) -> FileStatus {
        let FileStatus::Tracked(tracked) = status else {
            return status;
        };
        let (index_status, worktree_status) = match self {
            Self::Staged => (tracked.index_status, StatusCode::Unmodified),
            Self::Unstaged => (StatusCode::Unmodified, tracked.worktree_status),
        };
        if index_status == worktree_status {
            return status;
        }
        FileStatus::Tracked(TrackedStatus {
            index_status,
            worktree_status,
        })
    }
}

/// The files of one side.
#[derive(Default)]
pub(crate) struct ChangedFiles {
    pub(crate) files: Vec<GitStatusEntry>,
    /// The deleted files that live on under another name, by that name. They are not listed.
    pub(crate) old_files: HashMap<RepoPath, GitStatusEntry>,
}

pub(crate) struct WorkingCopy {
    repository: WeakEntity<Repository>,
    fs: Arc<dyn Fs>,
    unstaged_renames: Renames,
    staged_renames: Renames,
    renames_task: Task<()>,
    /// The names of all remotes, even of those that nothing was fetched from.
    remotes: Vec<SharedString>,
    remotes_task: Task<()>,
    _subscriptions: [Subscription; 2],
}

/// The working copies that are looked at right now.
#[derive(Default)]
struct WorkingCopies(HashMap<gpui::EntityId, WeakEntity<WorkingCopy>>);

impl Global for WorkingCopies {}

impl WorkingCopy {
    pub(crate) fn of(
        repository: &Entity<Repository>,
        project: &Entity<Project>,
        cx: &mut App,
    ) -> Entity<Self> {
        let id = repository.entity_id();
        let copies = &mut cx.default_global::<WorkingCopies>().0;
        copies.retain(|_, copy| copy.is_upgradable());
        if let Some(copy) = copies.get(&id).and_then(WeakEntity::upgrade) {
            return copy;
        }
        let copy = cx.new(|cx| Self::new(repository, project, cx));
        let copies = &mut cx.default_global::<WorkingCopies>().0;
        copies.insert(id, copy.downgrade());
        copy
    }

    fn new(
        repository: &Entity<Repository>,
        project: &Entity<Project>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.subscribe(repository, |this, _, event, cx| match event {
                RepositoryEvent::StatusesChanged
                | RepositoryEvent::HeadChanged
                | RepositoryEvent::PendingOpsChanged { .. } => {
                    this.find_renames(cx);
                    cx.notify();
                }
                RepositoryEvent::BranchListChanged => this.load_remotes(cx),
                RepositoryEvent::TagsChanged
                | RepositoryEvent::StashEntriesChanged
                | RepositoryEvent::GitWorktreeListChanged
                | RepositoryEvent::GraphEvent(..) => {}
            }),
            cx.subscribe(project, |this, _, event, cx| {
                if let project::Event::WorktreeUpdatedEntries(worktree, entries) = event
                    && !this.unstaged_renames.is_empty()
                {
                    let has_changed = entries.iter().any(|(path, _, _)| {
                        let path = (*worktree, path.clone()).into();
                        let repository = this.repository.upgrade();
                        let path = repository.and_then(|repository| {
                            repository.read(cx).project_path_to_repo_path(&path, cx)
                        });
                        path.is_some_and(|path| this.unstaged_renames.contains_key(&path))
                    });
                    if has_changed {
                        this.find_renames(cx);
                    }
                }
            }),
        ];
        let mut this = Self {
            repository: repository.downgrade(),
            fs: project.read(cx).fs().clone(),
            unstaged_renames: Renames::default(),
            staged_renames: Renames::default(),
            renames_task: Task::ready(()),
            remotes: Vec::new(),
            remotes_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.load_remotes(cx);
        this.find_renames(cx);
        this
    }

    /// Returns the names of the remotes, if the repository is looked at.
    pub(crate) fn remotes(repository: &Entity<Repository>, cx: &App) -> Vec<SharedString> {
        cx.try_global::<WorkingCopies>()
            .and_then(|copies| copies.0.get(&repository.entity_id())?.upgrade())
            .map(|copy| copy.read(cx).remotes.clone())
            .unwrap_or_default()
    }

    fn load_remotes(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.repository.upgrade() else {
            return;
        };
        let urls = repository.update(cx, |repository, _| repository.remote_urls());
        self.remotes_task = cx.spawn(async move |this, cx| {
            if let Ok(Ok(urls)) = urls.await {
                this.update(cx, |this, _| {
                    this.remotes = urls.into_keys().map(SharedString::from).collect();
                })
                .ok();
            }
        });
    }

    pub(crate) fn renames(&self, side: Side) -> &Renames {
        match side {
            Side::Unstaged => &self.unstaged_renames,
            Side::Staged => &self.staged_renames,
        }
    }

    /// Lists the files of one side. Files that are partly staged are on both sides.
    pub(crate) fn files(&self, side: Side, cx: &App) -> ChangedFiles {
        let mut files = self.all_files(side, cx);
        let mut old_files = HashMap::default();
        for (new_path, rename) in self.renames(side) {
            if !files.iter().any(|file| file.repo_path == *new_path) {
                continue;
            }
            let old = files.iter().position(|file| {
                file.repo_path == rename.old_path && side.status(file.status).is_deleted()
            });
            if let Some(old) = old {
                old_files.insert(new_path.clone(), files.remove(old));
            }
        }
        ChangedFiles { files, old_files }
    }

    /// Counts the files of both sides.
    pub(crate) fn count(&self, cx: &App) -> usize {
        self.files(Side::Unstaged, cx).files.len() + self.files(Side::Staged, cx).files.len()
    }

    /// Lists the files as git does, with renamed ones as a deleted and an added one.
    fn all_files(&self, side: Side, cx: &App) -> Vec<GitStatusEntry> {
        let Some(repository) = self.repository.upgrade() else {
            return Vec::new();
        };
        let repository = repository.read(cx);
        repository
            .cached_status()
            .filter_map(|status| {
                let file = GitStatusEntry {
                    repo_path: status.repo_path,
                    status: status.status,
                    staging: status.status.staging(),
                    diff_stat: status.diff_stat,
                };
                let staging = GitPanel::stage_status_for_entry(&file, repository);
                let is_listed = match side {
                    Side::Unstaged => staging.has_unstaged(),
                    Side::Staged => staging.has_staged(),
                };
                is_listed.then_some(file)
            })
            .collect()
    }

    /// Finds out which files are deleted ones with another name. What was known before counts until
    /// then.
    fn find_renames(&mut self, cx: &mut Context<Self>) {
        let unstaged = Candidates::new(Side::Unstaged, &self.all_files(Side::Unstaged, cx));
        let staged = Candidates::new(Side::Staged, &self.all_files(Side::Staged, cx));
        if unstaged.is_none() && staged.is_none() {
            self.unstaged_renames.clear();
            self.staged_renames.clear();
            self.renames_task = Task::ready(());
            return;
        }
        let (repository, fs) = (self.repository.clone(), self.fs.clone());
        self.renames_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RENAMES_DELAY).await;
            let mut unstaged_renames = Renames::default();
            if let Some(files) = unstaged {
                let old_files = read_revision(&repository, "", files.deleted, cx).await;
                let new_files = read_working_copy(&repository, fs, files.added, cx).await;
                unstaged_renames = pair_files(old_files, new_files, cx).await;
            }
            let mut staged_renames = Renames::default();
            if let Some(files) = staged {
                let old_files = read_revision(&repository, "HEAD", files.deleted, cx).await;
                let new_files = read_revision(&repository, "", files.added, cx).await;
                staged_renames = pair_files(old_files, new_files, cx).await;
            }
            this.update(cx, |this, cx| {
                if this.unstaged_renames != unstaged_renames
                    || this.staged_renames != staged_renames
                {
                    this.unstaged_renames = unstaged_renames;
                    this.staged_renames = staged_renames;
                    cx.notify();
                }
            })
            .ok();
        });
    }
}

/// The files of one side among which there can be renamed ones.
struct Candidates {
    deleted: Vec<RepoPath>,
    added: Vec<RepoPath>,
}

impl Candidates {
    fn new(side: Side, files: &[GitStatusEntry]) -> Option<Self> {
        let paths = |matches: fn(FileStatus) -> bool| {
            files
                .iter()
                .filter(|file| matches(side.status(file.status)))
                .map(|file| file.repo_path.clone())
                .collect::<Vec<_>>()
        };
        let (deleted, added) = (paths(FileStatus::is_deleted), paths(FileStatus::is_created));
        let is_possible = !deleted.is_empty()
            && !added.is_empty()
            && deleted.len().max(added.len()) <= MAX_RENAME_CANDIDATES;
        is_possible.then_some(Self { deleted, added })
    }
}

/// Reads files as they are in a commit, or in the index if the revision is empty.
fn read_revision(
    repository: &WeakEntity<Repository>,
    revision: &str,
    paths: Vec<RepoPath>,
    cx: &mut AsyncApp,
) -> impl Future<Output = Vec<(RepoPath, String)>> + use<> {
    let contents = repository
        .update(cx, |repository, _| {
            paths
                .into_iter()
                .map(|path| {
                    let content = repository.load_file_at(revision.to_string(), path.clone());
                    (path, content)
                })
                .collect::<Vec<(_, oneshot::Receiver<Result<Option<Vec<u8>>>>)>>()
        })
        .unwrap_or_default();
    async move {
        let mut texts = Vec::with_capacity(contents.len());
        for (path, content) in contents {
            if let Ok(Ok(Some(content))) = content.await {
                texts.extend(to_text(content).map(|text| (path, text)));
            }
        }
        texts
    }
}

/// Reads files as they are on disk.
async fn read_working_copy(
    repository: &WeakEntity<Repository>,
    fs: Arc<dyn Fs>,
    paths: Vec<RepoPath>,
    cx: &mut AsyncApp,
) -> Vec<(RepoPath, String)> {
    let paths = repository
        .read_with(cx, |repository, _| {
            paths
                .into_iter()
                .map(|path| {
                    let abs_path = repository.repo_path_to_abs_path(&path);
                    (path, abs_path)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    cx.background_spawn(async move {
        let mut texts = Vec::with_capacity(paths.len());
        for (path, abs_path) in paths {
            let is_readable = fs
                .metadata(&abs_path)
                .await
                .log_err()
                .flatten()
                .is_some_and(|file| {
                    !file.is_dir && !file.is_symlink && file.len <= MAX_RENAMED_FILE_SIZE
                });
            if is_readable && let Some(content) = fs.load_bytes(&abs_path).await.log_err() {
                texts.extend(to_text(content).map(|text| (path, text)));
            }
        }
        texts
    })
    .await
}

fn to_text(content: Vec<u8>) -> Option<String> {
    let is_binary = content.contains(&0);
    String::from_utf8(content).ok().filter(|_| !is_binary)
}

async fn pair_files(
    old: Vec<(RepoPath, String)>,
    new: Vec<(RepoPath, String)>,
    cx: &AsyncApp,
) -> Renames {
    cx.background_spawn(async move {
        let old_texts = old
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>();
        let new_texts = new
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>();
        find_renames(&old_texts, &new_texts)
            .into_iter()
            .map(|(old_index, new_index)| {
                let (old_path, old_text) = old[old_index].clone();
                let (path, new_text) = new[new_index].clone();
                let change = Arc::new(CommitFile {
                    path: path.clone(),
                    old_text: Some(old_text),
                    new_text: Some(new_text),
                    is_binary: false,
                });
                (path, Rename { old_path, change })
            })
            .collect()
    })
    .await
}
