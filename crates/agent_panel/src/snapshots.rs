//! Remembers what the files of a project looked like, to show what an agent has changed and to
//! bring files back.
//!
//! The files are kept in private repositories outside of the project, one per folder. The
//! project's own repository is only read: its history, index and stash are never touched, and a
//! project needs none. Files that git ignores and very large ones are left out.

use crate::replace::{self, Content, Copies, Identity};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use collections::{BTreeMap, HashMap, HashSet};
use futures::{AsyncReadExt as _, AsyncWriteExt as _, lock::Mutex};
use gpui::{App, Entity, Task};
use project::Project;
use std::{
    ffi::OsStr,
    fs::File,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::Arc,
    time::{Duration, SystemTime},
};
use util::{ResultExt as _, command::Stdio};
use worktree::Snapshot as WorktreeSnapshot;

/// Files that are larger than this are left out.
const MAX_FILE_SIZE: u64 = 50 * 1024 * 1024;
/// A project with more than this is not remembered, because that would take too long.
const MAX_FILES: usize = 150_000;
const MAX_TOTAL_SIZE: u64 = 4 * 1024 * 1024 * 1024;
/// The same if there is no repository that has most of the files already.
const MAX_COPIED_SIZE: u64 = 1024 * 1024 * 1024;
/// Files that change all the time may not fill the disk with their versions.
const MAX_STORE_SIZE: u64 = 3 * 1024 * 1024 * 1024;
/// How much is read into memory at once.
const MAX_CHUNK_SIZE: u64 = 64 * 1024 * 1024;
/// When files are removed that belong to a run whose process cannot be checked.
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// Holds the ID of the process that uses the folder, which keeps the file locked.
const USED_FILE: &str = "used";

/// How the files of a project looked at some point.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    /// The tree of each folder of the project.
    trees: Arc<BTreeMap<PathBuf, String>>,
    /// Files and folders that existed but were left out. Without this, a file that is not ignored
    /// anymore would seem to be new, and would be deleted to bring back the earlier state.
    left_out: Arc<HashSet<PathBuf>>,
    /// Folders that existed without a file that is remembered.
    bare_folders: Arc<HashSet<PathBuf>>,
}

impl Snapshot {
    /// Whether nothing is known about a file, except that it may have existed.
    pub(crate) fn leaves_out(&self, path: &Path) -> bool {
        path.ancestors().any(|path| self.left_out.contains(path))
    }
}

/// A file that is not the same in two snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileChange {
    pub path: PathBuf,
    /// The content before, unless the file did not exist.
    pub old: Option<Blob>,
    pub new: Option<Blob>,
}

/// The content of a file in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Blob {
    root: PathBuf,
    mode: String,
    id: String,
}

impl Blob {
    /// Whether this is a file, and not a link or a nested repository.
    pub(crate) fn is_file(&self) -> bool {
        self.mode.starts_with("100")
    }

    fn is_link(&self) -> bool {
        self.mode == "120000"
    }

    fn is_repository(&self) -> bool {
        self.mode == "160000"
    }

    /// What the blob looks like on disk.
    fn content(&self, bytes: Vec<u8>) -> Result<Content> {
        Ok(if self.is_link() {
            Content::Link(path_from_bytes(&bytes)?)
        } else {
            Content::File {
                bytes,
                is_executable: self.mode == "100755",
            }
        })
    }
}

impl FileChange {
    /// Whether there is a link now, which must not be mistaken for the file that it leads to.
    pub(crate) fn becomes_link(&self) -> bool {
        self.new.as_ref().is_some_and(Blob::is_link)
    }

    fn root(&self) -> Option<&Path> {
        let blob = self.old.as_ref().or(self.new.as_ref())?;
        Some(&blob.root)
    }

    pub(crate) fn reversed(&self) -> Self {
        Self {
            path: self.path.clone(),
            old: self.new.clone(),
            new: self.old.clone(),
        }
    }
}

/// A folder that is remembered on its own.
struct Folder {
    path: PathBuf,
    worktree: WorktreeSnapshot,
    /// Repositories inside of the folder, which are folders of their own.
    nested: Vec<PathBuf>,
    /// The repository that the folder belongs to.
    repository: Option<Repository>,
}

#[derive(Clone)]
struct Repository {
    work_directory: PathBuf,
    directory: PathBuf,
}

/// Takes snapshots of one project.
pub(crate) struct Snapshots {
    project: Entity<Project>,
    storage: Arc<Mutex<Storage>>,
}

#[derive(Default)]
struct Storage {
    directory: Option<tempfile::TempDir>,
    /// Is locked for as long as the directory is in use.
    used_file: Option<File>,
    stores: HashMap<PathBuf, PathBuf>,
    /// The permissions of files that had others than usual when they were seen last.
    modes: HashMap<PathBuf, u32>,
}

impl Snapshots {
    pub(crate) fn new(project: Entity<Project>) -> Self {
        Self {
            project,
            storage: Default::default(),
        }
    }

    fn folders(&self, cx: &App) -> Result<Vec<Folder>> {
        let project = self.project.read(cx);
        ensure!(project.is_local(), "the project is on another machine");
        let repositories = project
            .repositories(cx)
            .values()
            .map(|repository| {
                let repository = repository.read(cx);
                Repository {
                    work_directory: repository.work_directory_abs_path.to_path_buf(),
                    directory: repository.common_dir_abs_path.to_path_buf(),
                }
            })
            .collect::<Vec<_>>();
        let mut folders = Vec::<Folder>::new();
        for worktree in project.visible_worktrees(cx) {
            let worktree = worktree.read(cx);
            if worktree.is_single_file() {
                continue;
            }
            let root = worktree.abs_path().to_path_buf();
            let inner = repositories
                .iter()
                .map(|repository| &repository.work_directory)
                .filter(|path| path.starts_with(&root) && **path != root);
            for path in std::iter::once(&root).chain(inner) {
                if folders.iter().any(|folder| folder.path == *path) {
                    continue;
                }
                folders.push(Folder {
                    path: path.clone(),
                    worktree: worktree.snapshot(),
                    nested: repositories
                        .iter()
                        .map(|repository| &repository.work_directory)
                        .filter(|nested| nested.starts_with(path) && *nested != path)
                        .cloned()
                        .collect(),
                    repository: repositories
                        .iter()
                        .filter(|repository| path.starts_with(&repository.work_directory))
                        .max_by_key(|repository| repository.work_directory.as_os_str().len())
                        .cloned(),
                });
            }
        }
        ensure!(!folders.is_empty(), "the project has no folder");
        Ok(folders)
    }

    /// Remembers the files as they are on disk now.
    pub(crate) fn take(&self, cx: &App) -> Task<Result<Snapshot>> {
        let (folders, storage) = (self.folders(cx), self.storage.clone());
        cx.background_executor()
            .spawn(async move { storage.lock().await.take(folders?).await })
    }

    /// Waits until it is known which files the project has and which of them are ignored.
    pub(crate) fn ready(&self, cx: &App) -> impl Future<Output = ()> + use<> {
        let scans = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .filter_map(|worktree| Some(worktree.read(cx).as_local()?.scan_complete()))
            .collect::<Vec<_>>();
        async move {
            futures::future::join_all(scans).await;
        }
    }

    /// Compares two snapshots.
    pub(crate) fn changes(
        &self,
        old: &Snapshot,
        new: &Snapshot,
        cx: &App,
    ) -> Task<Result<Vec<FileChange>>> {
        let (old, new) = (old.clone(), new.clone());
        let storage = self.storage.clone();
        cx.background_executor()
            .spawn(async move { storage.lock().await.changes(&old, &new).await })
    }

    /// The content of a file in a snapshot, or `None` if it did not exist.
    pub(crate) fn read_file(
        &self,
        snapshot: &Snapshot,
        path: &Path,
        cx: &App,
    ) -> Task<Result<Option<Vec<u8>>>> {
        let (snapshot, path) = (snapshot.clone(), path.to_path_buf());
        let storage = self.storage.clone();
        cx.background_executor()
            .spawn(async move { storage.lock().await.read_file(&snapshot, &path).await })
    }

    /// Replaces files on disk. Fails without changing anything if one of them is not what its
    /// change starts from. What is replaced is copied to a folder of the app before, together
    /// with `unsaved` text of the editor. Folders that are left empty are removed if `target`
    /// does not have them.
    pub(crate) fn replace(
        &self,
        changes: Vec<FileChange>,
        unsaved: Vec<(PathBuf, String)>,
        target: Option<Snapshot>,
        cx: &App,
    ) -> Task<Result<()>> {
        let storage = self.storage.clone();
        cx.background_executor().spawn(async move {
            storage
                .lock()
                .await
                .replace(&changes, &unsaved, target.as_ref())
                .await
        })
    }

    /// Settles files that were just written as text. If that is the text that a file had before,
    /// it gets exactly the bytes and the permissions that it had, since an editor does not keep
    /// line endings that differ within a file, for example.
    pub(crate) fn settle(
        &self,
        files: Vec<SettledFile>,
        is_same_text: fn(&[u8], &[u8]) -> bool,
        cx: &App,
    ) -> Task<Result<()>> {
        let storage = self.storage.clone();
        cx.background_executor()
            .spawn(async move { storage.lock().await.settle(files, is_same_text).await })
    }
}

/// A file that was written anew or deleted.
pub(crate) struct SettledFile {
    pub path: PathBuf,
    /// What the file contained before, unless it did not exist.
    pub blob: Option<Blob>,
    pub before: Snapshot,
    /// Whether there was no such file just before it was written.
    pub was_missing: bool,
}

impl Storage {
    async fn take(&mut self, folders: Vec<Folder>) -> Result<Snapshot> {
        let mut trees = BTreeMap::new();
        let mut left_out = HashSet::default();
        let mut bare_folders = HashSet::default();
        for folder in folders {
            let git = self.prepare(&folder, &mut bare_folders).await?;
            let ignored = git
                .run([
                    "ls-files",
                    "-z",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                ])
                .await?;
            left_out.extend(parse_paths(&folder.path, &ignored)?);
            left_out.extend(git.add_all().await?);
            git.ensure_small().await?;
            let tree = git.run(["write-tree"]).await?;
            trees.insert(folder.path, text(tree)?);
        }
        for root in trees.keys() {
            left_out.remove(root);
        }
        Ok(Snapshot {
            trees: Arc::new(trees),
            left_out: Arc::new(left_out),
            bare_folders: Arc::new(bare_folders),
        })
    }

    /// The private repository of a folder. It is created if needed, and told what to leave out.
    async fn prepare(
        &mut self,
        folder: &Folder,
        bare_folders: &mut HashSet<PathBuf>,
    ) -> Result<Git> {
        let directory = match &self.directory {
            Some(directory) => directory.path().to_path_buf(),
            None => {
                let parent = paths::temp_dir().join("agent-snapshots");
                smol::fs::create_dir_all(&parent).await?;
                remove_old(&parent).await.log_err();
                Copies::remove_old().log_err();
                let directory = tempfile::Builder::new()
                    .prefix("run-")
                    .tempdir_in(&parent)?;
                let path = directory.path().to_path_buf();
                replace::set_mode(&path, 0o700)?;
                let used_file = File::create(path.join(USED_FILE))?;
                used_file.try_lock().log_err();
                self.used_file = Some(used_file);
                self.directory = Some(directory);
                path
            }
        };
        let process = std::process::id().to_string();
        smol::fs::write(directory.join(USED_FILE), process).await?;
        let excludes = excludes(folder, bare_folders, &mut self.modes)?;
        if let Some(store) = self.stores.get(&folder.path) {
            smol::fs::remove_file(store.join("index.lock")).await.ok();
            smol::fs::write(store.join("info/exclude"), excludes).await?;
            return Ok(Git::new(store.clone(), folder.path.clone()));
        }

        let store = directory.join(self.stores.len().to_string());
        let mut format = "sha1".to_string();
        if let Some(repository) = &folder.repository {
            let git = Git::new(repository.directory.clone(), folder.path.clone());
            format = text(git.run(["rev-parse", "--show-object-format"]).await?)?;
        }
        let format = format!("--object-format={format}");
        let git = Git::new(store.clone(), folder.path.clone());
        git.run_plain([
            OsStr::new("init"),
            OsStr::new("--quiet"),
            OsStr::new("--bare"),
            OsStr::new("--template="),
            OsStr::new(&format),
            store.as_os_str(),
        ])
        .await?;
        let ignores_case = ignores_case(&folder.path);
        git.run(["config", "core.ignoreCase", &ignores_case.to_string()])
            .await?;
        smol::fs::create_dir_all(store.join("info")).await?;
        smol::fs::create_dir_all(store.join("objects/info")).await?;
        smol::fs::write(store.join("info/exclude"), excludes).await?;
        smol::fs::write(
            store.join("info/attributes"),
            "* -text -filter -ident -working-tree-encoding\n",
        )
        .await?;
        if let Some(repository) = &folder.repository {
            let mut objects = path_bytes(&repository.directory.join("objects"))?;
            if objects.contains(&b'\n') || objects.starts_with(b"\"") {
                objects.clear();
            }
            smol::fs::write(store.join("objects/info/alternates"), objects).await?;
        }
        self.stores.insert(folder.path.clone(), store);
        Ok(git)
    }

    fn git(&self, root: &Path) -> Result<Git> {
        let store = self
            .stores
            .get(root)
            .context("the folder is not remembered")?;
        Ok(Git::new(store.clone(), root.to_path_buf()))
    }

    async fn changes(&self, old: &Snapshot, new: &Snapshot) -> Result<Vec<FileChange>> {
        let mut changes = Vec::new();
        let shared_roots = new
            .trees
            .keys()
            .filter(|root| old.trees.contains_key(*root))
            .collect::<Vec<_>>();
        for (root, new_tree) in new.trees.iter() {
            let Some(old_tree) = old.trees.get(root) else {
                continue;
            };
            if old_tree == new_tree {
                continue;
            }
            let output = self
                .git(root)?
                .run([
                    "diff-tree",
                    "-r",
                    "-z",
                    "--no-renames",
                    "--full-index",
                    old_tree.as_str(),
                    new_tree.as_str(),
                ])
                .await?;
            changes.extend(parse_changes(root, &output)?.into_iter().filter(|change| {
                !shared_roots.iter().any(|other| {
                    other.starts_with(root) && *other != root && change.path.starts_with(other)
                })
            }));
        }
        changes.retain(|change| {
            let is_repository = [&change.old, &change.new]
                .into_iter()
                .flatten()
                .any(Blob::is_repository);
            !(is_repository
                || change.old.is_none() && old.leaves_out(&change.path)
                || change.new.is_none() && new.leaves_out(&change.path))
        });
        Ok(changes)
    }

    /// Finds a file in a snapshot.
    async fn blob(&self, snapshot: &Snapshot, path: &Path) -> Result<Option<Blob>> {
        let (root, tree) = snapshot
            .trees
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.as_os_str().len())
            .context("the file is outside of the project")?;
        let entry = self
            .git(root)?
            .run([
                OsStr::new("ls-tree"),
                OsStr::new("-z"),
                OsStr::new(tree),
                OsStr::new("--"),
                path.strip_prefix(root)?.as_os_str(),
            ])
            .await?;
        if entry.is_empty() {
            return Ok(None);
        }
        let entry = String::from_utf8_lossy(&entry);
        let mut fields = entry.split([' ', '\t']);
        let (Some(mode), Some(_), Some(id)) = (fields.next(), fields.next(), fields.next()) else {
            return Err(anyhow!("git lists files in an unknown way"));
        };
        Ok(Some(Blob {
            root: root.clone(),
            mode: mode.to_string(),
            id: id.to_string(),
        }))
    }

    async fn read_file(&self, snapshot: &Snapshot, path: &Path) -> Result<Option<Vec<u8>>> {
        let Some(blob) = self.blob(snapshot, path).await? else {
            return Ok(None);
        };
        let git = self.git(&blob.root)?;
        Ok(Some(git.run(["cat-file", "blob", blob.id.as_str()]).await?))
    }

    /// The contents of blobs. Those of the project's own repository are not copied, and it may
    /// have been cleaned up.
    async fn contents(&self, blobs: &[&Blob]) -> Result<HashMap<String, Vec<u8>>> {
        let mut by_root = BTreeMap::<&Path, String>::new();
        for blob in blobs {
            let ids = by_root.entry(&blob.root).or_default();
            ids.push_str(&blob.id);
            ids.push('\n');
        }
        let mut contents = HashMap::default();
        for (root, ids) in by_root {
            let output = self
                .git(root)?
                .run_with_input(["cat-file", "--batch"], ids.as_bytes())
                .await?;
            let mut rest = output.as_slice();
            while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
                let header = std::str::from_utf8(&rest[..end])?;
                let mut fields = header.split(' ');
                let (Some(id), Some("blob"), Some(size)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    bail!("some of the earlier files are not available anymore");
                };
                let start = end + 1;
                let size = size.parse::<usize>()?;
                let bytes = rest
                    .get(start..start + size)
                    .context("git has not returned a whole file")?;
                contents.insert(id.to_string(), bytes.to_vec());
                rest = rest.get(start + size + 1..).unwrap_or_default();
            }
        }
        Ok(contents)
    }

    /// Splits changes into groups that fit into memory. Fails if a file is not available.
    async fn chunks<'a>(&self, changes: &'a [FileChange]) -> Result<Vec<Vec<&'a FileChange>>> {
        let mut by_root = BTreeMap::<&Path, String>::new();
        for blob in changes.iter().flat_map(|change| [&change.old, &change.new]) {
            if let Some(blob) = blob {
                ensure!(!blob.is_repository(), "a repository cannot be brought back");
                let ids = by_root.entry(&blob.root).or_default();
                ids.push_str(&blob.id);
                ids.push('\n');
            }
        }
        let mut sizes = HashMap::<String, u64>::default();
        for (root, ids) in by_root {
            let output = self
                .git(root)?
                .run_with_input(["cat-file", "--batch-check"], ids.as_bytes())
                .await?;
            for line in std::str::from_utf8(&output)?.lines() {
                let mut fields = line.split(' ');
                let (Some(id), Some("blob"), Some(size)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    bail!("some of the earlier files are not available anymore");
                };
                sizes.insert(id.to_string(), size.parse()?);
            }
        }
        let mut chunks = Vec::<Vec<&FileChange>>::new();
        let mut chunk_size = 0;
        for change in changes {
            let size = [&change.old, &change.new]
                .into_iter()
                .flatten()
                .filter_map(|blob| sizes.get(&blob.id))
                .sum::<u64>();
            chunk_size += size;
            match chunks.last_mut() {
                Some(chunk) if chunk_size <= MAX_CHUNK_SIZE => chunk.push(change),
                _ => {
                    chunk_size = size;
                    chunks.push(vec![change]);
                }
            }
        }
        Ok(chunks)
    }

    async fn replace(
        &mut self,
        changes: &[FileChange],
        unsaved: &[(PathBuf, String)],
        target: Option<&Snapshot>,
    ) -> Result<()> {
        let existing_folders = match target {
            Some(target) => Some(self.folders_of(target).await?),
            None => None,
        };
        let removed = changes
            .iter()
            .filter(|change| change.new.is_none())
            .map(|change| change.path.as_path())
            .collect::<HashSet<_>>();
        let chunks = self.chunks(changes).await?;

        let mut identities = HashMap::<&Path, Option<Identity>>::default();
        for chunk in &chunks {
            let blobs = chunk
                .iter()
                .filter_map(|change| change.old.as_ref())
                .collect::<Vec<_>>();
            let mut contents = self.contents(&blobs).await?;
            for change in chunk {
                let root = change.root().context("the file never existed")?;
                let path = change.path.as_path();
                replace::ensure_real_folders(root, path, |folder| removed.contains(folder))?;
                let is_in_link = replace::ensure_real_folders(root, path, |_| false).is_err();
                let (identity, metadata, current) = if is_in_link {
                    (None, None, None)
                } else {
                    (Identity::of(path)?, replace::metadata(path)?, Some(path))
                };
                let expected = match &change.old {
                    Some(blob) => {
                        let bytes = contents
                            .get_mut(&blob.id)
                            .context("the earlier file is missing")?;
                        Some(blob.content(bytes.clone())?)
                    }
                    None => None,
                };
                let gives_way = metadata.as_ref().is_some_and(|metadata| metadata.is_dir())
                    && removed.iter().any(|removed| removed.starts_with(path));
                let is_expected = expected.is_none() && gives_way
                    || current.map(Content::read).transpose()?.flatten() == expected;
                ensure!(
                    is_expected,
                    "{} has changed in the meantime",
                    path.display()
                );
                if let Some(metadata) = metadata
                    && metadata.is_file()
                {
                    ensure!(
                        change.new.is_none() || !metadata.permissions().readonly(),
                        "{} is read-only",
                        path.display()
                    );
                    match replace::unusual_mode(&metadata) {
                        Some(mode) => self.modes.insert(change.path.clone(), mode),
                        None => self.modes.remove(path),
                    };
                }
                identities.insert(path, identity);
            }
        }

        let copies = Copies::new()?;
        for change in changes {
            if change.old.is_some()
                && let Some(root) = change.root()
            {
                copies.add(root, &change.path)?;
            }
        }
        for (path, text) in unsaved {
            if let Some(root) = changes
                .iter()
                .find(|change| change.path == *path)
                .and_then(FileChange::root)
            {
                copies.add_unsaved(root, path, text)?;
            }
        }

        let mut done = Vec::new();
        let result = self
            .replace_checked(&chunks, &identities, &removed, &mut done)
            .await;
        if let Err(error) = result {
            let mut lost = Vec::new();
            for change in done.iter().rev() {
                if let Some(root) = change.root()
                    && let Err(error) = copies.put_back(root, &change.path)
                {
                    log::error!("a file was not put back: {error:#}");
                    lost.push(change.path.display().to_string());
                }
            }
            ensure!(
                lost.is_empty(),
                "{error:#}. These files were not put back, but there are copies in {}: {}",
                Copies::parent().display(),
                lost.join(", ")
            );
            return Err(error);
        }
        if let Some(existing_folders) = existing_folders {
            for change in changes {
                if change.new.is_none()
                    && let Some(root) = change.root()
                {
                    remove_new_folders(root, &change.path, &existing_folders);
                }
            }
        }
        Ok(())
    }

    /// Replaces files that were checked before. Files are removed first, since one of them may be
    /// in the way of a folder.
    async fn replace_checked<'a>(
        &self,
        chunks: &[Vec<&'a FileChange>],
        identities: &HashMap<&Path, Option<Identity>>,
        removed: &HashSet<&Path>,
        done: &mut Vec<&'a FileChange>,
    ) -> Result<()> {
        let ensure_same = |change: &FileChange| {
            let is_in_the_way = change.old.is_none()
                && removed
                    .iter()
                    .any(|removed| removed.starts_with(&change.path));
            ensure!(
                is_in_the_way
                    || identities.get(change.path.as_path()) == Some(&Identity::of(&change.path)?),
                "{} has changed in the meantime",
                change.path.display()
            );
            Ok(())
        };
        for change in chunks.iter().flatten().copied() {
            if change.new.is_none() {
                ensure_same(change)?;
                done.push(change);
                replace::remove(&change.path)?;
            }
        }
        let mut written = HashSet::default();
        for chunk in chunks {
            let blobs = chunk
                .iter()
                .filter_map(|change| change.new.as_ref())
                .collect::<Vec<_>>();
            let contents = self.contents(&blobs).await?;
            for change in chunk.iter().copied() {
                let Some(blob) = &change.new else {
                    continue;
                };
                let bytes = contents
                    .get(&blob.id)
                    .context("the earlier file is missing")?;
                let content = blob.content(bytes.clone())?;
                let shared = replace::shared_file(&change.path)?;
                let was_written = shared.is_some_and(|file| written.contains(&file));
                if was_written {
                    if Content::read(&change.path)?.as_ref() == Some(&content) {
                        continue;
                    }
                } else {
                    ensure_same(change)?;
                }
                replace::ensure_real_folders(&blob.root, &change.path, |_| false)?;
                done.push(change);
                written.extend(shared);
                let mode = self.modes.get(&change.path).copied();
                replace::write(&change.path, &content, mode, was_written)?;
            }
        }
        Ok(())
    }

    async fn settle(
        &mut self,
        files: Vec<SettledFile>,
        is_same_text: fn(&[u8], &[u8]) -> bool,
    ) -> Result<()> {
        for file in &files {
            let Some(blob) = &file.blob else {
                let root = file
                    .before
                    .trees
                    .keys()
                    .filter(|root| file.path.starts_with(root))
                    .max_by_key(|root| root.as_os_str().len());
                if let Some(root) = root
                    && replace::metadata(&file.path)?.is_none()
                {
                    let existing_folders = self.folders_of(&file.before).await?;
                    remove_new_folders(root, &file.path, &existing_folders);
                }
                continue;
            };
            if !blob.is_file() {
                continue;
            }
            let Some(current @ Content::File { .. }) = Content::read(&file.path)? else {
                continue;
            };
            let bytes = self.contents(&[blob]).await?.remove(&blob.id);
            let earlier = blob.content(bytes.context("the earlier file is missing")?)?;
            let is_same = match (&current, &earlier) {
                (Content::File { bytes: current, .. }, Content::File { bytes: earlier, .. }) => {
                    current == earlier || is_same_text(current, earlier)
                }
                _ => false,
            };
            if !is_same {
                continue;
            }
            if current != earlier {
                replace::write(&file.path, &earlier, None, false)?;
            }
            if file.was_missing
                && let Some(mode) = self.modes.get(&file.path)
            {
                replace::set_mode(&file.path, *mode)?;
            }
        }
        Ok(())
    }

    /// All folders that a snapshot knows.
    async fn folders_of(&self, snapshot: &Snapshot) -> Result<HashSet<PathBuf>> {
        let mut folders = (*snapshot.bare_folders).clone();
        folders.extend(snapshot.left_out.iter().cloned());
        for (root, tree) in snapshot.trees.iter() {
            let output = self
                .git(root)?
                .run(["ls-tree", "-r", "-d", "-z", "--name-only", tree.as_str()])
                .await?;
            folders.extend(parse_paths(root, &output)?);
            folders.insert(root.clone());
        }
        Ok(folders)
    }
}

/// Removes the folders of a file that is gone, if they are empty and did not exist before.
fn remove_new_folders(root: &Path, path: &Path, existing: &HashSet<PathBuf>) {
    for folder in path.ancestors().skip(1) {
        if folder == root
            || !folder.starts_with(root)
            || existing.contains(folder)
            || std::fs::remove_dir(folder).is_err()
        {
            break;
        }
    }
}

/// Whether names that differ only in case mean the same file in a folder.
fn ignores_case(folder: &Path) -> bool {
    for path in folder.ancestors() {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        let swapped = name
            .chars()
            .map(|character| {
                if character.is_ascii_lowercase() {
                    character.to_ascii_uppercase()
                } else {
                    character.to_ascii_lowercase()
                }
            })
            .collect::<String>();
        if swapped != name {
            let (Ok(one), Ok(other)) = (
                Identity::of(path),
                Identity::of(&path.with_file_name(swapped)),
            ) else {
                return false;
            };
            return one.is_some() && one == other;
        }
    }
    false
}

/// Parses paths that end with zero bytes. Those of folders may have a slash at the end.
fn parse_paths(root: &Path, output: &[u8]) -> Result<Vec<PathBuf>> {
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            let path = path.strip_suffix(b"/").unwrap_or(path);
            Ok(root.join(path_from_bytes(path)?))
        })
        .collect()
}

/// Runs git with a private repository and without the settings of the user.
struct Git {
    store: PathBuf,
    root: PathBuf,
}

impl Git {
    fn new(store: PathBuf, root: PathBuf) -> Self {
        Self { store, root }
    }

    async fn run(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Vec<u8>> {
        self.run_with_input(args, &[]).await
    }

    async fn run_with_input(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: &[u8],
    ) -> Result<Vec<u8>> {
        let command = self.command_with_store(args);
        output(command, input).await?.into_result()
    }

    /// Runs git without a repository.
    async fn run_plain(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<()> {
        let mut command = self.command();
        command.args(args);
        output(command, &[]).await?.into_result().map(drop)
    }

    fn command_with_store(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> util::command::Command {
        let mut command = self.command();
        command
            .arg("--git-dir")
            .arg(&self.store)
            .arg("--work-tree")
            .arg(&self.root)
            .args(args);
        command
    }

    fn command(&self) -> util::command::Command {
        let mut command = util::command::new_command("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .current_dir(&self.root)
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        for setting in [
            "core.bare=false",
            "core.autocrlf=false",
            "core.safecrlf=false",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "core.hooksPath=/dev/null",
            "core.longpaths=true",
            "core.precomposeUnicode=false",
            "core.quotePath=false",
            "core.compression=1",
            "gc.auto=0",
            "maintenance.auto=false",
            "advice.addEmbeddedRepo=false",
        ] {
            command.args(["-c", setting]);
        }
        command
    }

    /// Remembers the files as they are, and returns those that cannot be read. Nothing is known
    /// about them, not even what they contained before.
    async fn add_all(&self) -> Result<Vec<PathBuf>> {
        let command = self.command_with_store(["add", "--all", "--ignore-errors", "--", "."]);
        let added = output(command, &[]).await?;
        if added.status.code() != Some(1) {
            added.into_result()?;
            return Ok(Vec::new());
        }
        log::warn!("some files are not remembered: {}", added.errors);
        let changed = self.run(["ls-files", "-z", "--modified"]).await?;
        if !changed.is_empty() {
            self.run_with_input(
                ["update-index", "-z", "--force-remove", "--stdin"],
                &changed,
            )
            .await?;
        }
        let unknown = self
            .run(["ls-files", "-z", "--others", "--exclude-standard"])
            .await?;
        let mut paths = parse_paths(&self.root, &changed)?;
        paths.extend(parse_paths(&self.root, &unknown)?);
        Ok(paths)
    }

    /// Fails if the private repository has become too large.
    async fn ensure_small(&self) -> Result<()> {
        let counts = text(self.run(["count-objects", "-v"]).await?)?;
        let size = counts
            .lines()
            .filter_map(|line| line.strip_prefix("size: ")?.parse::<u64>().ok())
            .sum::<u64>();
        ensure!(
            size * 1024 <= MAX_STORE_SIZE,
            "large files change too often"
        );
        Ok(())
    }
}

/// What came of running git.
struct Output {
    status: ExitStatus,
    bytes: Vec<u8>,
    errors: String,
}

impl Output {
    fn into_result(self) -> Result<Vec<u8>> {
        ensure!(self.status.success(), "git failed: {}", self.errors);
        Ok(self.bytes)
    }
}

async fn output(mut command: util::command::Command, input: &[u8]) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("git could not be started")?;
    let mut stdin = child.stdin.take().context("git has no input")?;
    let stdout = child.stdout.take().context("git has no output")?;
    let stderr = child.stderr.take().context("git has no output")?;
    let write = async {
        stdin.write_all(input).await.ok();
        stdin.close().await.ok();
        drop(stdin);
    };
    let (_, bytes, errors) = futures::join!(write, read_all(stdout), read_all(stderr));
    Ok(Output {
        status: child.status().await?,
        bytes: bytes?,
        errors: String::from_utf8_lossy(&errors?).trim().to_string(),
    })
}

async fn read_all(mut pipe: impl futures::AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match pipe.read(&mut buffer).await? {
            0 => return Ok(bytes),
            count => bytes.extend_from_slice(&buffer[..count]),
        }
    }
}

fn text(output: Vec<u8>) -> Result<String> {
    Ok(String::from_utf8(output)?.trim().to_string())
}

/// Parses the raw output of `git diff-tree -z`.
fn parse_changes(root: &Path, output: &[u8]) -> Result<Vec<FileChange>> {
    let mut parts = output.split(|byte| *byte == 0);
    let mut changes = Vec::new();
    while let (Some(info), Some(path)) = (parts.next(), parts.next()) {
        let info = std::str::from_utf8(info)?;
        let mut fields = info.trim_start_matches(':').split(' ');
        let (Some(old_mode), Some(new_mode), Some(old_id), Some(new_id)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(anyhow!("git lists changes in an unknown way"));
        };
        let blob = |mode: &str, id: &str| {
            (mode != "000000").then(|| Blob {
                root: root.to_path_buf(),
                mode: mode.to_string(),
                id: id.to_string(),
            })
        };
        changes.push(FileChange {
            path: root.join(path_from_bytes(path)?),
            old: blob(old_mode, old_id),
            new: blob(new_mode, new_id),
        });
    }
    Ok(changes)
}

/// The patterns of what is left out, or an error if the project is too large. Also finds folders
/// without files and files with unusual permissions.
fn excludes(
    folder: &Folder,
    bare_folders: &mut HashSet<PathBuf>,
    modes: &mut HashMap<PathBuf, u32>,
) -> Result<String> {
    let mut patterns = own_excludes(folder);
    for pattern in [".DS_Store", "Thumbs.db", ".hg/", ".svn/", ".jj/"] {
        patterns.push_str(pattern);
        patterns.push('\n');
    }
    for nested in &folder.nested {
        if let Ok(path) = nested.strip_prefix(&folder.path) {
            push_pattern(&mut patterns, path, true);
        }
    }
    let mut files = 0;
    let mut total_size = 0;
    let mut ignored_folder = None::<PathBuf>;
    for entry in folder.worktree.entries(true, 0) {
        let path = folder.worktree.absolutize(&entry.path);
        let Ok(relative) = path.strip_prefix(&folder.path) else {
            continue;
        };
        if ignored_folder
            .as_ref()
            .is_some_and(|ignored| path.starts_with(ignored))
            || folder.nested.iter().any(|nested| path.starts_with(nested))
        {
            continue;
        }
        if entry.is_dir() {
            bare_folders.insert(path.clone());
        }
        if entry.is_ignored && !relative.as_os_str().is_empty() {
            push_pattern(&mut patterns, relative, entry.is_dir());
            if entry.is_dir() {
                ignored_folder = Some(path);
            }
        } else if entry.is_file() {
            if entry.size > MAX_FILE_SIZE {
                push_pattern(&mut patterns, relative, false);
                continue;
            }
            files += 1;
            total_size += entry.size;
            for parent in path.ancestors().skip(1) {
                if !bare_folders.remove(parent) {
                    break;
                }
            }
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => match replace::unusual_mode(&metadata) {
                    Some(mode) => modes.insert(path, mode),
                    None => modes.remove(&path),
                },
                Err(_) => None,
            };
        }
    }
    let max_size = if folder.repository.is_some() {
        MAX_TOTAL_SIZE
    } else {
        MAX_COPIED_SIZE
    };
    ensure!(
        files <= MAX_FILES && total_size <= max_size,
        "the project is too large"
    );
    Ok(patterns)
}

/// What the user has excluded in the repository without writing it into the project. If only a
/// part of the repository is open, patterns that start at its top have no meaning.
fn own_excludes(folder: &Folder) -> String {
    let Some(repository) = &folder.repository else {
        return String::new();
    };
    let Ok(patterns) = std::fs::read(repository.directory.join("info/exclude")) else {
        return String::new();
    };
    let is_whole = repository.work_directory == folder.path;
    String::from_utf8_lossy(&patterns)
        .lines()
        .filter(|line| is_whole || !line.trim_end_matches('/').contains('/'))
        .fold(String::new(), |patterns, line| patterns + line + "\n")
}

/// Adds a pattern in the syntax of `.gitignore` that matches exactly one file or folder.
fn push_pattern(patterns: &mut String, path: &Path, is_folder: bool) {
    let path = path.to_string_lossy();
    if path.contains(['\n', '\r']) {
        return;
    }
    patterns.push('/');
    for character in path.chars() {
        match character {
            '\\' if cfg!(windows) => patterns.push('/'),
            '\\' | '*' | '?' | '[' | ' ' => {
                patterns.push('\\');
                patterns.push(character);
            }
            _ => patterns.push(character),
        }
    }
    if is_folder {
        patterns.push('/');
    }
    patterns.push('\n');
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Result<Vec<u8>> {
    let path = path.to_str().context("the path is not valid text")?;
    Ok(path.replace('\\', "/").into_bytes())
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf> {
    Ok(PathBuf::from(std::str::from_utf8(bytes)?))
}

/// Removes what earlier runs of the app have left behind.
async fn remove_old(parent: &Path) -> Result<()> {
    use futures::StreamExt as _;
    let mut entries = smol::fs::read_dir(parent).await?;
    while let Some(entry) = entries.next().await {
        let path = entry?.path();
        if let Ok(used_file) = File::open(path.join(USED_FILE))
            && used_file.try_lock().is_err()
        {
            continue;
        }
        let used = match smol::fs::metadata(path.join(USED_FILE)).await {
            Ok(metadata) => metadata.modified()?,
            Err(_) => smol::fs::metadata(&path).await?.modified()?,
        };
        let process = smol::fs::read_to_string(path.join(USED_FILE)).await;
        let has_ended = process.is_ok_and(|process| has_ended(process.trim()));
        let is_old = SystemTime::now()
            .duration_since(used)
            .is_ok_and(|age| age > MAX_AGE);
        if has_ended || is_old {
            smol::fs::remove_dir_all(path).await.log_err();
        }
    }
    Ok(())
}

/// Whether the process with this ID is known not to run anymore.
#[cfg(unix)]
fn has_ended(process: &str) -> bool {
    let Some(process) = process.parse::<i32>().ok().filter(|process| *process > 0) else {
        return false;
    };
    let result = unsafe { libc::kill(process, 0) };
    result != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn has_ended(_: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_exactly_one_path() {
        let mut patterns = String::new();
        push_pattern(&mut patterns, Path::new("a b/[x]*.txt"), false);
        push_pattern(&mut patterns, Path::new("target"), true);
        assert_eq!(patterns, "/a\\ b/\\[x]\\*.txt\n/target/\n");
    }

    #[test]
    fn changes_are_parsed() {
        let zero = "0".repeat(40);
        let id = "a".repeat(40);
        let output = format!(
            ":000000 100644 {zero} {id} A\0new file.rs\0:100644 000000 {id} {zero} D\0old.rs\0"
        );
        let changes = parse_changes(Path::new("/project"), output.as_bytes()).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, Path::new("/project/new file.rs"));
        assert!(changes[0].old.is_none() && changes[0].new.is_some());
        assert!(changes[1].old.is_some() && changes[1].new.is_none());
    }
}
