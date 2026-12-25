//! Operations that combine or rewrite history, and the ones on tags, upstreams and submodules.
//!
//! Merging, rebasing, cherry-picking and reverting can stop halfway, to let the user resolve
//! conflicts or change a commit. Git then remembers the operation in the repository until it is
//! continued or aborted. See [`OperationInProgress`].

use crate::{
    Oid,
    repository::{
        AskPassDelegate, GitBinary, InitialGraphCommitData, RemoteCommandOutput, RepoPath,
        Signature,
    },
};
use anyhow::{Context as _, Result, bail, ensure};
use collections::{HashMap, HashSet};
use gpui::SharedString;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};
use util::{ResultExt as _, command::Stdio};

mod flow;

pub use flow::{FlowConfig, FlowKind, FlowOperation};

/// How to bring the commits of another branch into the current one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// Only move the branch if it has no commits of its own. Otherwise create a merge commit.
    #[default]
    FastForwardIfPossible,
    AlwaysCreateMergeCommit,
    FastForwardOnly,
    /// Stage the combined changes, without a commit and without recording the merge.
    Squash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InProgressKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl InProgressKind {
    fn subcommand(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    /// The name of the operation, at the start of a sentence.
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
        }
    }

    /// Whether git can leave out the commit it stopped at and go on with the next one.
    pub fn can_skip(self) -> bool {
        self != Self::Merge
    }
}

/// An operation that git started and that waits for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationInProgress {
    pub kind: InProgressKind,
    /// The number of the current step and of all steps.
    pub progress: Option<(usize, usize)>,
    /// The branch that is being rebased. `HEAD` is detached in the meantime.
    pub branch: Option<SharedString>,
}

/// What a rebase does with one commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RebaseAction {
    #[default]
    Pick,
    /// Pick the commit, then stop so that the user can change it.
    Edit,
    /// Combine the commit with the previous one, and combine their messages.
    Squash,
    /// Combine the commit with the previous one, and drop its message.
    Fixup,
    Drop,
}

impl RebaseAction {
    pub const ALL: [Self; 5] = [
        Self::Pick,
        Self::Edit,
        Self::Squash,
        Self::Fixup,
        Self::Drop,
    ];

    fn command(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Edit => "edit",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pick => "Pick",
            Self::Edit => "Edit",
            Self::Squash => "Squash",
            Self::Fixup => "Fixup",
            Self::Drop => "Drop",
        }
    }

    pub fn joins_previous(self) -> bool {
        matches!(self, Self::Squash | Self::Fixup)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseStep {
    pub action: RebaseAction,
    pub commit: String,
    /// Replaces the message of the resulting commit.
    pub message: Option<String>,
}

/// A commit that an interactive rebase can change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseCommit {
    pub sha: SharedString,
    pub author_name: SharedString,
    pub message: SharedString,
}

impl RebaseCommit {
    pub fn subject(&self) -> SharedString {
        match self.message.split_once('\n') {
            Some((subject, _)) => subject.to_string().into(),
            None => self.message.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: SharedString,
    /// The commit that the tag points to, also when it is an annotated tag.
    pub commit: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmoduleStatus {
    NotInitialized,
    UpToDate,
    /// A commit other than the recorded one is checked out.
    DifferentCommit,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submodule {
    pub path: SharedString,
    pub commit: SharedString,
    pub status: SubmoduleStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitOperation {
    Merge {
        revision: String,
        mode: MergeMode,
    },
    /// Replays the commits of the current branch on top of another commit.
    Rebase {
        onto: String,
    },
    /// Replays the commit `from` and all later ones as `steps` say.
    InteractiveRebase {
        from: String,
        steps: Vec<RebaseStep>,
    },
    CherryPick {
        commit: String,
    },
    Revert {
        commit: String,
    },
    Continue(InProgressKind),
    Skip(InProgressKind),
    Abort(InProgressKind),
    /// Checks out a commit without a branch.
    CheckoutCommit {
        commit: String,
    },
    /// Moves the current branch and discards all changes to tracked files.
    ResetHard {
        commit: String,
    },
    SetUpstream {
        branch: String,
        /// The name of a remote branch, such as `origin/main`.
        upstream: Option<String>,
    },
    StashBranch {
        name: String,
        index: usize,
    },
    PushTag {
        remote: String,
        tag: String,
    },
    PushAllTags {
        remote: String,
    },
    DeleteRemoteTag {
        remote: String,
        tag: String,
    },
    DeleteRemoteBranch {
        remote: String,
        branch: String,
    },
    UpdateSubmodules {
        /// All submodules if there is no path.
        path: Option<String>,
    },
    SetRemoteUrl {
        remote: String,
        url: String,
    },
    /// Creates a tag that has a message, an author and a date of its own.
    CreateAnnotatedTag {
        name: String,
        commit: String,
        message: String,
    },
    /// Writes the message and the changes of a commit to a file.
    SavePatch {
        commit: String,
        file: PathBuf,
    },
    /// Changes the working copy as a patch file says, or not at all if a part does not fit.
    ApplyPatch {
        file: PathBuf,
    },
    Flow(FlowOperation),
    Lfs(LfsOperation),
}

/// What can be done with Git LFS, which has to be installed for this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LfsOperation {
    /// Sets up the hooks and filters of this repository.
    Install,
    /// Stores the files that match a pattern such as `*.psd` with LFS from now on.
    Track {
        pattern: String,
    },
    Untrack {
        pattern: String,
    },
    /// Downloads the files of the current commit.
    Pull,
    /// Deletes local copies of old files that the remote has.
    Prune,
}

/// How a repository is set up for the tools that build on git.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workflow {
    pub flow: Option<FlowConfig>,
    /// The patterns in the `.gitattributes` file at the top of the repository.
    pub lfs_patterns: Vec<SharedString>,
}

#[derive(Clone, Debug)]
pub enum GitOperationOutcome {
    Completed(RemoteCommandOutput),
    /// The operation waits until the user has resolved the conflicts or changed the commit, and
    /// then continues it.
    Stopped {
        has_conflicts: bool,
        message: String,
    },
}

impl GitOperation {
    /// Whether the operation talks to a remote, so that it may need the user's credentials.
    pub fn uses_network(&self) -> bool {
        matches!(
            self,
            Self::PushTag { .. }
                | Self::PushAllTags { .. }
                | Self::DeleteRemoteTag { .. }
                | Self::DeleteRemoteBranch { .. }
                | Self::UpdateSubmodules { .. }
                | Self::Lfs(LfsOperation::Pull)
        )
    }

    /// Whether there can be a new tag afterwards.
    pub fn creates_tag(&self) -> bool {
        matches!(
            self,
            Self::CreateAnnotatedTag { .. } | Self::Flow(FlowOperation::Finish { .. })
        )
    }

    /// Whether git refuses the operation while another one is in progress.
    fn needs_idle_repository(&self) -> bool {
        matches!(
            self,
            Self::Merge { .. }
                | Self::Rebase { .. }
                | Self::InteractiveRebase { .. }
                | Self::CherryPick { .. }
                | Self::Revert { .. }
                | Self::CheckoutCommit { .. }
                | Self::Flow(FlowOperation::Start { .. } | FlowOperation::Finish { .. })
        )
    }

    /// The command for the user to read.
    pub fn summary(&self) -> String {
        match self {
            Self::Flow(operation) => operation.summary(),
            _ => match self.arguments() {
                Ok(arguments) => format!("git {}", arguments.join(" ")),
                Err(_) => "git".into(),
            },
        }
    }

    fn arguments(&self) -> Result<Vec<String>> {
        let arguments: Vec<&str> = match self {
            Self::Merge { revision, mode } => {
                let mode = match mode {
                    MergeMode::FastForwardIfPossible => "--ff",
                    MergeMode::AlwaysCreateMergeCommit => "--no-ff",
                    MergeMode::FastForwardOnly => "--ff-only",
                    MergeMode::Squash => "--squash",
                };
                vec!["merge", "--no-edit", mode, not_an_option(revision)?]
            }
            Self::Rebase { onto } => vec!["rebase", not_an_option(onto)?],
            Self::InteractiveRebase { from, .. } => {
                return Ok(vec![
                    "rebase".into(),
                    "--interactive".into(),
                    format!("{}^", not_an_option(from)?),
                ]);
            }
            Self::CherryPick { commit } => vec!["cherry-pick", not_an_option(commit)?],
            Self::Revert { commit } => vec!["revert", "--no-edit", not_an_option(commit)?],
            Self::Continue(kind) => vec![kind.subcommand(), "--continue"],
            Self::Skip(kind) => vec![kind.subcommand(), "--skip"],
            Self::Abort(kind) => vec![kind.subcommand(), "--abort"],
            Self::CheckoutCommit { commit } => {
                vec!["checkout", "--detach", not_an_option(commit)?]
            }
            Self::ResetHard { commit } => vec!["reset", "--hard", not_an_option(commit)?],
            Self::SetUpstream { branch, upstream } => {
                let branch = not_an_option(branch)?;
                match upstream {
                    Some(upstream) => {
                        return Ok(vec![
                            "branch".into(),
                            format!("--set-upstream-to={upstream}"),
                            branch.into(),
                        ]);
                    }
                    None => vec!["branch", "--unset-upstream", branch],
                }
            }
            Self::StashBranch { name, index } => {
                return Ok(vec![
                    "stash".into(),
                    "branch".into(),
                    not_an_option(name)?.into(),
                    format!("stash@{{{index}}}"),
                ]);
            }
            Self::PushTag { remote, tag } => {
                return Ok(vec![
                    "push".into(),
                    not_an_option(remote)?.into(),
                    format!("refs/tags/{tag}"),
                ]);
            }
            Self::PushAllTags { remote } => vec!["push", not_an_option(remote)?, "--tags"],
            Self::DeleteRemoteTag { remote, tag } => {
                return Ok(vec![
                    "push".into(),
                    not_an_option(remote)?.into(),
                    "--delete".into(),
                    format!("refs/tags/{tag}"),
                ]);
            }
            Self::DeleteRemoteBranch { remote, branch } => {
                return Ok(vec![
                    "push".into(),
                    not_an_option(remote)?.into(),
                    "--delete".into(),
                    format!("refs/heads/{branch}"),
                ]);
            }
            Self::UpdateSubmodules { path } => {
                let mut arguments = vec!["submodule", "update", "--init", "--recursive"];
                if let Some(path) = path {
                    arguments.extend(["--", path]);
                }
                arguments
            }
            Self::SetRemoteUrl { remote, url } => vec![
                "remote",
                "set-url",
                not_an_option(remote)?,
                not_an_option(url)?,
            ],
            Self::CreateAnnotatedTag {
                name,
                commit,
                message,
            } => {
                return Ok(vec![
                    "tag".into(),
                    "--annotate".into(),
                    "--cleanup=whitespace".into(),
                    format!("--message={message}"),
                    not_an_option(name)?.into(),
                    not_an_option(commit)?.into(),
                ]);
            }
            Self::SavePatch { commit, file } => {
                return Ok(vec![
                    "format-patch".into(),
                    "--max-count=1".into(),
                    "--no-cover-letter".into(),
                    format!("--output={}", path_argument(file)?),
                    not_an_option(commit)?.into(),
                ]);
            }
            Self::ApplyPatch { file } => vec!["apply", "--", path_argument(file)?],
            Self::Flow(_) => bail!("git-flow needs more than one command"),
            Self::Lfs(operation) => match operation {
                LfsOperation::Install => vec!["lfs", "install", "--local"],
                LfsOperation::Track { pattern } => vec!["lfs", "track", not_an_option(pattern)?],
                LfsOperation::Untrack { pattern } => {
                    vec!["lfs", "untrack", not_an_option(pattern)?]
                }
                LfsOperation::Pull => vec!["lfs", "pull"],
                LfsOperation::Prune => vec!["lfs", "prune"],
            },
        };
        Ok(arguments.into_iter().map(str::to_owned).collect())
    }
}

fn not_an_option(argument: &str) -> Result<&str> {
    ensure!(
        !argument.starts_with('-'),
        "invalid name {argument:?}: names cannot start with '-'"
    );
    ensure!(!argument.is_empty(), "a name cannot be empty");
    Ok(argument)
}

fn path_argument(path: &Path) -> Result<&str> {
    path.to_str().context("the path is not valid Unicode")
}

pub(crate) async fn run(
    git: &GitBinary,
    git_dir: &Path,
    operation: GitOperation,
    askpass: AskPassDelegate,
    env: &HashMap<String, String>,
) -> Result<GitOperationOutcome> {
    if operation.needs_idle_repository()
        && let Some(in_progress) = in_progress(git_dir).await
    {
        bail!(
            "a {} is in progress: continue or abort it first",
            in_progress.kind.label().to_lowercase()
        );
    }

    ensure!(
        git.is_trusted() || !matches!(operation, GitOperation::UpdateSubmodules { .. }),
        "submodules can run programs of the project, so trust the project first"
    );
    if let GitOperation::Flow(operation) = &operation {
        return flow::run(git, git_dir, operation, env).await;
    }

    let mut arguments = operation.arguments()?;
    let mut sequence_editor = ":".to_string();
    match &operation {
        GitOperation::CherryPick { commit } | GitOperation::Revert { commit } => {
            if parents(git, commit).await?.len() > 1 {
                arguments.splice(1..1, ["--mainline".into(), "1".into()]);
            }
        }
        GitOperation::SavePatch { commit, .. } => {
            ensure!(
                parents(git, commit).await?.len() < 2,
                "a merge commit cannot be saved as a patch"
            );
        }
        GitOperation::InteractiveRebase { from, steps } => {
            let base = parents(git, from).await?.into_iter().next();
            let current = rebase_commits(git, from).await?;
            if base.is_none()
                && let (Some(first), Some(step)) = (current.first(), steps.first())
            {
                ensure!(
                    step.commit == first.sha.as_ref() && step.action != RebaseAction::Drop,
                    "the first commit of the repository has to stay the first one"
                );
            }
            arguments = vec![
                "rebase".into(),
                "--interactive".into(),
                base.unwrap_or_else(|| "--root".into()),
            ];
            let todo_file = write_rebase_steps(git_dir, steps, &current).await?;
            sequence_editor = format!("cp {}", shell_quote(&todo_file)?);
            let config = [
                "rebase.autoSquash=false",
                "rebase.missingCommitsCheck=ignore",
                "rebase.rebaseMerges=false",
                "rebase.updateRefs=false",
            ];
            arguments.splice(
                0..0,
                config
                    .into_iter()
                    .flat_map(|setting| ["-c".to_string(), setting.to_string()]),
            );
        }
        _ => {}
    }

    let result = git
        .run_remote_command(Some(askpass), env, &arguments, |command| {
            command
                .env("GIT_EDITOR", ":")
                .env("GIT_SEQUENCE_EDITOR", sequence_editor)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        })
        .await;

    let can_stop = matches!(
        operation,
        GitOperation::Merge { .. }
            | GitOperation::Rebase { .. }
            | GitOperation::InteractiveRebase { .. }
            | GitOperation::CherryPick { .. }
            | GitOperation::Revert { .. }
            | GitOperation::Continue(_)
            | GitOperation::Skip(_)
    );
    let is_in_progress = in_progress(git_dir).await.is_some();
    if !is_in_progress {
        remove_rebase_directory(git_dir).await.log_err();
    }
    if can_stop {
        let has_conflicts = !git.run(&["ls-files", "--unmerged"]).await?.is_empty();
        if is_in_progress || (has_conflicts && result.is_err()) {
            let message = match result {
                Ok(output) => output.stderr,
                Err(error) => error.to_string(),
            };
            return Ok(GitOperationOutcome::Stopped {
                has_conflicts,
                message: message.trim().to_string(),
            });
        }
    }
    result.map(GitOperationOutcome::Completed)
}

async fn parents(git: &GitBinary, commit: &str) -> Result<Vec<String>> {
    let commit = not_an_option(commit)?;
    let commit_and_parents = git
        .run(&["rev-list", "--parents", "--max-count=1", commit, "--"])
        .await?;
    Ok(commit_and_parents
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect())
}

/// Reads which operation git remembers in the repository.
pub(crate) async fn in_progress(git_dir: &Path) -> Option<OperationInProgress> {
    let exists = async |name: &str| smol::fs::metadata(git_dir.join(name)).await.is_ok();
    let read = async |name: &str| {
        let contents = smol::fs::read_to_string(git_dir.join(name)).await.ok()?;
        Some(contents.trim().to_string())
    };

    for (directory, step, steps) in [
        (crate::REBASE_MERGE_DIR, "msgnum", "end"),
        (crate::REBASE_APPLY_DIR, "next", "last"),
    ] {
        if !exists(directory).await || exists(&format!("{directory}/applying")).await {
            continue;
        }
        let number = async |name| read(&format!("{directory}/{name}")).await?.parse().ok();
        let branch = read(&format!("{directory}/head-name")).await;
        return Some(OperationInProgress {
            kind: InProgressKind::Rebase,
            progress: number(step).await.zip(number(steps).await),
            branch: branch
                .and_then(|name| Some(name.strip_prefix("refs/heads/")?.to_string().into())),
        });
    }

    let kind = if exists("MERGE_HEAD").await {
        InProgressKind::Merge
    } else if exists("CHERRY_PICK_HEAD").await {
        InProgressKind::CherryPick
    } else if exists("REVERT_HEAD").await {
        InProgressKind::Revert
    } else {
        let todo = read(&format!("{}/todo", crate::SEQUENCER_DIR)).await?;
        if todo.starts_with("revert") {
            InProgressKind::Revert
        } else {
            InProgressKind::CherryPick
        }
    };
    Some(OperationInProgress {
        kind,
        progress: None,
        branch: None,
    })
}

/// Lists the commit `from` and all later ones on the current branch, from old to new.
pub(crate) async fn rebase_commits(git: &GitBinary, from: &str) -> Result<Vec<RebaseCommit>> {
    let parents = parents(git, from).await?;
    git.run(&["merge-base", "--is-ancestor", from, "HEAD"])
        .await
        .context("the commit is not part of the current branch")?;
    let range = match parents.first() {
        Some(base) => format!("{base}..HEAD"),
        None => "HEAD".to_string(),
    };
    let merges = git
        .run(&["rev-list", "--merges", "--max-count=1", &range, "--"])
        .await?;
    ensure!(
        merges.is_empty(),
        "there are merge commits among these commits, and an interactive rebase would remove them"
    );
    let log = git
        .run_raw(&[
            "log",
            "-z",
            "--reverse",
            "--topo-order",
            "--format=%H%x00%an%x00%B",
            &range,
            "--",
        ])
        .await?;
    let mut fields = log.split('\0');
    let mut commits = Vec::new();
    while let (Some(sha), Some(author_name), Some(message)) =
        (fields.next(), fields.next(), fields.next())
    {
        commits.push(RebaseCommit {
            sha: sha.to_string().into(),
            author_name: author_name.to_string().into(),
            message: message.trim_end().to_string().into(),
        });
    }
    Ok(commits)
}

pub(crate) async fn workflow(git: &GitBinary, work_directory: &Path) -> Workflow {
    let attributes = smol::fs::read_to_string(work_directory.join(".gitattributes")).await;
    Workflow {
        flow: FlowConfig::load(git).await,
        lfs_patterns: parse_lfs_patterns(&attributes.unwrap_or_default()),
    }
}

fn parse_lfs_patterns(attributes: &str) -> Vec<SharedString> {
    attributes
        .lines()
        .filter_map(|line| {
            let (pattern, attributes) = line.trim().split_once(char::is_whitespace)?;
            let is_lfs = attributes
                .split_whitespace()
                .any(|attribute| attribute == "filter=lfs");
            let pattern = pattern.replace("[[:space:]]", " ");
            (is_lfs && !pattern.starts_with('#')).then(|| pattern.into())
        })
        .collect()
}

/// Lists the files that a commit contains.
pub(crate) async fn files_at(git: &GitBinary, commit: &str) -> Result<Vec<RepoPath>> {
    let output = git
        .run_raw(&["ls-tree", "-r", "-z", "--full-tree", not_an_option(commit)?])
        .await?;
    Ok(output
        .split('\0')
        .filter_map(|line| {
            let (entry, path) = line.split_once('\t')?;
            if entry.split(' ').nth(1) != Some("blob") {
                return None;
            }
            RepoPath::new(path).log_err()
        })
        .collect())
}

pub(crate) async fn commit_authors(git: &GitBinary) -> Result<Vec<Signature>> {
    if !has_commits(git).await {
        return Ok(Vec::new());
    }
    let output = git
        .run_raw(&["log", "--format=%aN%x00%aE%x00%at", "--"])
        .await?;
    output
        .lines()
        .map(|line| {
            let mut fields = line.split('\0');
            let mut next = || fields.next().context("unexpected output of git log");
            Ok(Signature {
                name: next()?.to_string().into(),
                email: next()?.to_string().into(),
                timestamp: next()?.parse()?,
            })
        })
        .collect()
}

/// A new repository has no commits.
async fn has_commits(git: &GitBinary) -> bool {
    git.run(&["rev-parse", "--verify", "--quiet", "HEAD"])
        .await
        .is_ok()
}

/// Lists the newest messages on the current branch, without the ones of merges.
pub(crate) async fn recent_messages(git: &GitBinary, count: usize) -> Result<Vec<SharedString>> {
    if !has_commits(git).await {
        return Ok(Vec::new());
    }
    let count = format!("--max-count={count}");
    let output = git
        .run_raw(&["log", "-z", "--no-merges", "--format=%B", &count, "--"])
        .await?;
    let mut messages = Vec::<SharedString>::new();
    for message in output.split('\0') {
        let message = SharedString::from(message.trim().to_string());
        if !message.is_empty() && !messages.contains(&message) {
            messages.push(message);
        }
    }
    Ok(messages)
}

/// How the stashes look in the graph.
///
/// Git keeps a stash as a commit that merges the commit it was made on with one or two others,
/// which hold the index and the untracked files. Only the first one means something to the user.
#[derive(Default)]
pub(crate) struct StashCommits {
    /// The names, such as `stash@{0}`, by commit.
    names: HashMap<Oid, SharedString>,
    helpers: HashSet<Oid>,
}

impl StashCommits {
    pub(crate) async fn load(git: &GitBinary) -> Self {
        let output = git
            .run(&[
                "log",
                "--walk-reflogs",
                "--format=%H %P",
                "refs/stash",
                "--",
            ])
            .await
            .unwrap_or_default();
        let mut this = Self::default();
        for (index, line) in output.lines().enumerate() {
            let mut commits = line.split(' ').filter_map(|sha| sha.parse::<Oid>().ok());
            if let Some(stash) = commits.next() {
                let name = format!("stash@{{{index}}}");
                this.names.entry(stash).or_insert_with(|| name.into());
                this.helpers.extend(commits.skip(1));
            }
        }
        this
    }

    pub(crate) fn commits(&self) -> impl Iterator<Item = &Oid> {
        self.names.keys()
    }

    pub(crate) fn simplify(
        &self,
        mut commits: Vec<Arc<InitialGraphCommitData>>,
    ) -> Vec<Arc<InitialGraphCommitData>> {
        if self.names.is_empty() {
            return commits;
        }
        commits.retain(|commit| !self.helpers.contains(&commit.sha));
        for commit in &mut commits {
            if let Some(name) = self.names.get(&commit.sha) {
                let commit = Arc::make_mut(commit);
                commit.parents.truncate(1);
                commit.ref_names.retain(|name| name != "refs/stash");
                commit.ref_names.push(name.clone());
            }
        }
        commits
    }
}

pub(crate) async fn tags(git: &GitBinary) -> Result<Vec<Tag>> {
    let output = git
        .run(&[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname:strip=2)%00%(objectname)%00%(*objectname)",
            "refs/tags",
        ])
        .await?;
    Ok(output.lines().filter_map(parse_tag).collect())
}

fn parse_tag(line: &str) -> Option<Tag> {
    let mut fields = line.split('\0');
    let name = fields.next()?.to_string();
    let object = fields.next()?;
    let commit = fields.next().filter(|commit| !commit.is_empty());
    Some(Tag {
        name: name.into(),
        commit: commit.unwrap_or(object).to_string().into(),
    })
}

pub(crate) async fn submodules(git: &GitBinary, work_directory: &Path) -> Result<Vec<Submodule>> {
    if smol::fs::metadata(work_directory.join(".gitmodules"))
        .await
        .is_err()
    {
        return Ok(Vec::new());
    }
    let output = git.run_raw(&["submodule", "status"]).await?;
    Ok(output.lines().filter_map(parse_submodule).collect())
}

fn parse_submodule(line: &str) -> Option<Submodule> {
    let status = match line.chars().next()? {
        '-' => SubmoduleStatus::NotInitialized,
        '+' => SubmoduleStatus::DifferentCommit,
        'U' => SubmoduleStatus::Conflicted,
        _ => SubmoduleStatus::UpToDate,
    };
    let (commit, path) = line.get(1..)?.split_once(' ')?;
    let path = match path.rsplit_once(" (") {
        Some((path, name)) if name.ends_with(')') => path,
        _ => path,
    };
    Some(Submodule {
        path: path.to_string().into(),
        commit: commit.to_string().into(),
        status,
    })
}

/// Holds the steps of a rebase and the new messages. The messages have to stay there until the
/// rebase ends, because it can stop in between.
fn rebase_directory(git_dir: &Path) -> PathBuf {
    git_dir.join("flycode-rebase")
}

async fn remove_rebase_directory(git_dir: &Path) -> Result<()> {
    match smol::fs::remove_dir_all(rebase_directory(git_dir)).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Writes the list of steps in the format of `git rebase --interactive`.
async fn write_rebase_steps(
    git_dir: &Path,
    steps: &[RebaseStep],
    current: &[RebaseCommit],
) -> Result<PathBuf> {
    let current_commits = current
        .iter()
        .map(|commit| commit.sha.as_ref())
        .collect::<HashSet<_>>();
    let commits = steps
        .iter()
        .map(|step| step.commit.as_str())
        .collect::<HashSet<_>>();
    ensure!(
        commits == current_commits && commits.len() == steps.len(),
        "the branch has changed since its commits were listed"
    );
    let first = steps
        .iter()
        .find(|step| step.action != RebaseAction::Drop)
        .context("a rebase has to keep at least one commit")?;
    ensure!(
        !first.action.joins_previous(),
        "the first commit has no previous commit to be combined with"
    );

    remove_rebase_directory(git_dir).await?;
    let directory = rebase_directory(git_dir);
    smol::fs::create_dir_all(&directory).await?;
    let mut todo = String::new();
    for (index, step) in steps.iter().enumerate() {
        writeln!(todo, "{} {}", step.action.command(), step.commit)?;
        if let Some(message) = &step.message
            && step.action != RebaseAction::Drop
        {
            ensure!(!message.trim().is_empty(), "a commit needs a message");
            let message_file = directory.join(format!("message-{index}"));
            smol::fs::write(&message_file, message).await?;
            writeln!(
                todo,
                "exec git commit --amend --quiet --file={}",
                shell_quote(&message_file)?
            )?;
        }
    }
    let todo_file = directory.join("todo");
    smol::fs::write(&todo_file, todo).await?;
    Ok(todo_file)
}

/// Quotes a path for the shell that git runs commands with, on Windows too.
fn shell_quote(path: &Path) -> Result<String> {
    let path = path.to_str().context("the path is not valid Unicode")?;
    ensure!(!path.contains('\n'), "the path contains a line break");
    Ok(format!("'{}'", path.replace('\'', r"'\''")))
}

#[cfg(test)]
mod tests;
