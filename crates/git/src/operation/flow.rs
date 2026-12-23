//! The branching model "git-flow".
//!
//! The settings are the ones that the command line tool `git-flow` uses, so that both can work on
//! the same repository. The tool itself is not needed.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlowKind {
    /// Starts from the development branch and goes back into it.
    Feature,
    /// Starts from the development branch and goes into both main branches.
    Release,
    /// Starts from the production branch and goes into both main branches.
    Hotfix,
}

impl FlowKind {
    pub const ALL: [Self; 3] = [Self::Feature, Self::Release, Self::Hotfix];

    pub fn label(self) -> &'static str {
        match self {
            Self::Feature => "Feature",
            Self::Release => "Release",
            Self::Hotfix => "Hotfix",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowOperation {
    /// Creates the development branch if there is none, and writes the settings.
    Initialize {
        main: String,
        develop: String,
    },
    Start {
        kind: FlowKind,
        name: String,
    },
    /// Merges the branch, tags the version of a release or hotfix, and deletes the branch. If it
    /// stops because of conflicts, it can be run again once the merge is finished.
    Finish {
        kind: FlowKind,
        name: String,
    },
}

impl FlowOperation {
    pub(super) fn summary(&self) -> String {
        let (action, kind, name) = match self {
            Self::Initialize { .. } => return "git flow init".into(),
            Self::Start { kind, name } => ("start", kind, name),
            Self::Finish { kind, name } => ("finish", kind, name),
        };
        format!("git flow {} {action} {name}", kind.label().to_lowercase())
    }
}

/// The names that the branches of a repository have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowConfig {
    /// The branch with what is in production.
    pub main: SharedString,
    pub develop: SharedString,
    pub feature_prefix: SharedString,
    pub release_prefix: SharedString,
    pub hotfix_prefix: SharedString,
    pub tag_prefix: SharedString,
}

impl FlowConfig {
    pub fn new(main: impl Into<SharedString>, develop: impl Into<SharedString>) -> Self {
        Self {
            main: main.into(),
            develop: develop.into(),
            feature_prefix: "feature/".into(),
            release_prefix: "release/".into(),
            hotfix_prefix: "hotfix/".into(),
            tag_prefix: "".into(),
        }
    }

    pub fn prefix(&self, kind: FlowKind) -> &SharedString {
        match kind {
            FlowKind::Feature => &self.feature_prefix,
            FlowKind::Release => &self.release_prefix,
            FlowKind::Hotfix => &self.hotfix_prefix,
        }
    }

    /// Splits the name of a branch such as `feature/login`.
    pub fn parse_branch<'a>(&self, branch: &'a str) -> Option<(FlowKind, &'a str)> {
        FlowKind::ALL.into_iter().find_map(|kind| {
            let prefix = self.prefix(kind);
            let name = branch.strip_prefix(prefix.as_ref())?;
            (!prefix.is_empty() && !name.is_empty()).then_some((kind, name))
        })
    }

    fn entries(&self) -> [(&'static str, &SharedString); 6] {
        [
            ("gitflow.branch.master", &self.main),
            ("gitflow.branch.develop", &self.develop),
            ("gitflow.prefix.feature", &self.feature_prefix),
            ("gitflow.prefix.release", &self.release_prefix),
            ("gitflow.prefix.hotfix", &self.hotfix_prefix),
            ("gitflow.prefix.versiontag", &self.tag_prefix),
        ]
    }

    /// Reads the settings of a repository. There are none if it does not use git-flow.
    pub(crate) async fn load(git: &GitBinary) -> Option<Self> {
        let output = git
            .run_raw(&["config", "--null", "--get-regexp", r"^gitflow\."])
            .await
            .ok()?;
        let settings = output
            .split('\0')
            .map(|entry| entry.split_once('\n').unwrap_or((entry, "")))
            .collect::<HashMap<_, _>>();
        let get = |key: &str| settings.get(key).map(|value| value.to_string());

        let mut config = Self::new(
            get("gitflow.branch.master")?,
            get("gitflow.branch.develop")?,
        );
        for (key, prefix) in [
            ("gitflow.prefix.feature", &mut config.feature_prefix),
            ("gitflow.prefix.release", &mut config.release_prefix),
            ("gitflow.prefix.hotfix", &mut config.hotfix_prefix),
            ("gitflow.prefix.versiontag", &mut config.tag_prefix),
        ] {
            if let Some(value) = get(key) {
                *prefix = value.into();
            }
        }
        Some(config)
    }
}

struct Runner<'a> {
    git: &'a GitBinary,
    git_dir: &'a Path,
    env: &'a HashMap<String, String>,
}

impl Runner<'_> {
    async fn run(&self, arguments: &[&str]) -> Result<RemoteCommandOutput> {
        self.git
            .run_remote_command(None, self.env, arguments, |command| {
                command
                    .env("GIT_EDITOR", ":")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
            })
            .await
    }

    async fn exists(&self, ref_name: &str) -> bool {
        self.git
            .run(&["show-ref", "--verify", "--quiet", ref_name])
            .await
            .is_ok()
    }

    async fn is_ancestor(&self, ancestor: &str, descendant: &str) -> bool {
        self.git
            .run(&["merge-base", "--is-ancestor", ancestor, descendant])
            .await
            .is_ok()
    }
}

pub(super) async fn run(
    git: &GitBinary,
    git_dir: &Path,
    operation: &FlowOperation,
    env: &HashMap<String, String>,
) -> Result<GitOperationOutcome> {
    let runner = Runner { git, git_dir, env };
    match operation {
        FlowOperation::Initialize { main, develop } => initialize(&runner, main, develop).await,
        FlowOperation::Start { kind, name } => start(&runner, *kind, name).await,
        FlowOperation::Finish { kind, name } => finish(&runner, *kind, name).await,
    }
}

async fn initialize(runner: &Runner<'_>, main: &str, develop: &str) -> Result<GitOperationOutcome> {
    let (main, develop) = (not_an_option(main)?, not_an_option(develop)?);
    ensure!(main != develop, "the two branches need different names");
    let main_ref = format!("refs/heads/{main}");
    ensure!(
        runner.exists(&main_ref).await,
        "there is no branch named {main:?}"
    );
    if !runner.exists(&format!("refs/heads/{develop}")).await {
        runner
            .run(&["branch", "--no-track", develop, &main_ref])
            .await?;
    }
    let mut output = RemoteCommandOutput {
        stdout: String::new(),
        stderr: String::new(),
    };
    for (key, value) in FlowConfig::new(main, develop).entries() {
        output = runner.run(&["config", "--local", key, value]).await?;
    }
    Ok(GitOperationOutcome::Completed(output))
}

async fn load_config(runner: &Runner<'_>) -> Result<FlowConfig> {
    FlowConfig::load(runner.git)
        .await
        .context("git-flow is not set up in this repository")
}

async fn start(runner: &Runner<'_>, kind: FlowKind, name: &str) -> Result<GitOperationOutcome> {
    let config = load_config(runner).await?;
    let base = match kind {
        FlowKind::Hotfix => &config.main,
        FlowKind::Feature | FlowKind::Release => &config.develop,
    };
    let branch = format!("{}{}", config.prefix(kind), not_an_option(name)?);
    let base = format!("refs/heads/{base}");
    let output = runner
        .run(&["checkout", "--no-track", "-b", &branch, &base])
        .await?;
    Ok(GitOperationOutcome::Completed(output))
}

async fn finish(runner: &Runner<'_>, kind: FlowKind, name: &str) -> Result<GitOperationOutcome> {
    let config = load_config(runner).await?;
    let branch = format!("{}{}", config.prefix(kind), not_an_option(name)?);
    let branch_ref = format!("refs/heads/{branch}");
    ensure!(
        runner.exists(&branch_ref).await,
        "there is no branch named {branch:?}"
    );
    let changes = runner
        .git
        .run(&["status", "--porcelain", "--untracked-files=no"])
        .await?;
    ensure!(changes.is_empty(), "commit or stash your changes first");

    let tag = (kind != FlowKind::Feature).then(|| format!("{}{name}", config.tag_prefix));
    let mut is_tagged = false;
    if let Some(tag) = &tag {
        let tag_ref = format!("refs/tags/{tag}");
        is_tagged = runner.exists(&tag_ref).await;
        ensure!(
            !is_tagged || runner.is_ancestor(&branch_ref, &tag_ref).await,
            "the tag {tag:?} exists already"
        );
    }

    let targets = match kind {
        FlowKind::Feature => vec![&config.develop],
        FlowKind::Release | FlowKind::Hotfix => vec![&config.main, &config.develop],
    };
    for target in targets {
        runner.run(&["checkout", target, "--"]).await?;
        let merge = runner
            .run(&["merge", "--no-ff", "--no-edit", &branch])
            .await;
        if let Err(error) = merge {
            if in_progress(runner.git_dir).await.is_none() {
                return Err(error);
            }
            let conflicts = runner.git.run(&["ls-files", "--unmerged"]).await?;
            return Ok(GitOperationOutcome::Stopped {
                has_conflicts: !conflicts.is_empty(),
                message: error.to_string().trim().to_string(),
            });
        }
        if let Some(tag) = &tag
            && *target == config.main
            && !is_tagged
        {
            runner.run(&["tag", "--annotate", "-m", tag, tag]).await?;
        }
    }

    ensure!(
        runner.is_ancestor(&branch_ref, "HEAD").await,
        "{branch:?} is not merged"
    );
    let output = runner
        .run(&["branch", "--delete", "--force", &branch])
        .await?;
    Ok(GitOperationOutcome::Completed(output))
}
