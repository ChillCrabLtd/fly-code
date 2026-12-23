use super::*;
use crate::repository::{GitRepository, LogOrder, LogSource, RealGitRepository};
use gpui::TestAppContext;
use std::{fs, sync::Arc};

struct TestRepo {
    directory: tempfile::TempDir,
    repository: RealGitRepository,
}

fn environment() -> HashMap<String, String> {
    HashMap::from_iter(
        [
            ("GIT_AUTHOR_NAME", "test"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_NAME", "test"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
            ("GIT_CONFIG_GLOBAL", ""),
            ("GIT_CONFIG_SYSTEM", ""),
        ]
        .map(|(key, value)| (key.to_string(), value.to_string())),
    )
}

#[allow(clippy::disallowed_methods)]
#[track_caller]
fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .envs(environment())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

impl TestRepo {
    /// Creates a repository in a directory whose name needs quoting in a shell.
    fn new(cx: &TestAppContext) -> Self {
        cx.executor().allow_parking();
        let directory = tempfile::Builder::new()
            .prefix("it's a repo")
            .tempdir()
            .unwrap();
        git(directory.path(), &["init", "-b", "main"]);
        let repository = RealGitRepository::new(
            &directory.path().join(".git"),
            None,
            Some("git".into()),
            cx.executor(),
        )
        .unwrap();
        repository.set_trusted(true);
        Self {
            directory,
            repository,
        }
    }

    #[track_caller]
    fn git(&self, arguments: &[&str]) -> String {
        git(self.directory.path(), arguments)
    }

    fn write(&self, file: &str, contents: &str) {
        fs::write(self.directory.path().join(file), contents).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.directory.path().join(file)).unwrap()
    }

    #[track_caller]
    fn commit(&self, file: &str, contents: &str, message: &str) -> String {
        self.write(file, contents);
        self.git(&["add", "--", file]);
        self.git(&["commit", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn subjects(&self) -> Vec<String> {
        self.git(&["log", "--reverse", "--format=%s"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn run(
        &self,
        operation: GitOperation,
        cx: &mut TestAppContext,
    ) -> Result<GitOperationOutcome> {
        let askpass = AskPassDelegate::new(&mut cx.to_async(), |_, _, _| {});
        self.repository
            .run_operation(operation, askpass, Arc::new(environment()))
            .await
    }

    #[track_caller]
    fn assert_idle(&self) {
        assert!(!rebase_directory(&self.directory.path().join(".git")).exists());
        assert_eq!(self.git(&["status", "--porcelain"]), "");
    }
}

#[track_caller]
fn assert_completed(outcome: Result<GitOperationOutcome>) {
    assert!(
        matches!(outcome, Ok(GitOperationOutcome::Completed(_))),
        "{outcome:?}"
    );
}

#[track_caller]
fn assert_stopped(outcome: Result<GitOperationOutcome>, expect_conflicts: bool) {
    match outcome {
        Ok(GitOperationOutcome::Stopped { has_conflicts, .. }) => {
            assert_eq!(has_conflicts, expect_conflicts)
        }
        outcome => panic!("expected the operation to stop, got {outcome:?}"),
    }
}

fn step(action: RebaseAction, commit: &str) -> RebaseStep {
    RebaseStep {
        action,
        commit: commit.into(),
        message: None,
    }
}

fn reword(commit: &str, message: &str) -> RebaseStep {
    RebaseStep {
        message: Some(message.into()),
        ..step(RebaseAction::Pick, commit)
    }
}

#[gpui::test]
async fn test_merge(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("base.txt", "base\n", "base");
    repo.git(&["checkout", "-b", "feature"]);
    repo.commit("feature.txt", "feature\n", "feature");
    repo.git(&["checkout", "main"]);

    let merge = |mode| GitOperation::Merge {
        revision: "feature".into(),
        mode,
    };
    assert_completed(repo.run(merge(MergeMode::Squash), cx).await);
    assert_eq!(repo.git(&["status", "--porcelain"]), "A  feature.txt");
    let discard = GitOperation::ResetHard {
        commit: "HEAD".into(),
    };
    assert_completed(repo.run(discard, cx).await);
    repo.assert_idle();

    assert_completed(
        repo.run(merge(MergeMode::AlwaysCreateMergeCommit), cx)
            .await,
    );
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        "Merge branch 'feature'"
    );
    repo.git(&["reset", "--hard", "HEAD~1"]);

    repo.commit("main.txt", "main\n", "main");
    let error = repo
        .run(merge(MergeMode::FastForwardOnly), cx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("fast-forward"), "{error}");
    assert_eq!(repo.repository.operation_in_progress().await, None);
}

#[gpui::test]
async fn test_merge_conflicts(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("file.txt", "base\n", "base");
    repo.git(&["checkout", "-b", "feature"]);
    repo.commit("file.txt", "feature\n", "feature");
    repo.git(&["checkout", "main"]);
    let main = repo.commit("file.txt", "main\n", "main");

    let merge = |mode| GitOperation::Merge {
        revision: "feature".into(),
        mode,
    };
    assert_stopped(repo.run(merge(MergeMode::default()), cx).await, true);
    assert_eq!(
        repo.repository.operation_in_progress().await,
        Some(OperationInProgress {
            kind: InProgressKind::Merge,
            progress: None,
            branch: None,
        })
    );
    let error = repo
        .run(merge(MergeMode::default()), cx)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("a merge is in progress"), "{error}");
    let resume = GitOperation::Continue(InProgressKind::Merge);
    assert_stopped(repo.run(resume.clone(), cx).await, true);

    assert_completed(
        repo.run(GitOperation::Abort(InProgressKind::Merge), cx)
            .await,
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), main);
    repo.assert_idle();

    assert_stopped(repo.run(merge(MergeMode::default()), cx).await, true);
    repo.write("file.txt", "both\n");
    repo.git(&["add", "file.txt"]);
    assert_completed(repo.run(resume, cx).await);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%P"]).split(' ').count(),
        2
    );
    repo.assert_idle();

    repo.git(&["reset", "--hard", &main]);
    assert_stopped(repo.run(merge(MergeMode::Squash), cx).await, true);
}

#[gpui::test]
async fn test_rebase(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("file.txt", "base\n", "base");
    repo.git(&["checkout", "-b", "feature"]);
    repo.commit("feature.txt", "feature\n", "clean");
    repo.commit("file.txt", "feature\n", "conflicting");
    repo.git(&["checkout", "main"]);
    repo.commit("file.txt", "main\n", "main");
    repo.git(&["checkout", "feature"]);

    let rebase = GitOperation::Rebase {
        onto: "main".into(),
    };
    assert_stopped(repo.run(rebase.clone(), cx).await, true);
    assert_eq!(
        repo.repository.operation_in_progress().await,
        Some(OperationInProgress {
            kind: InProgressKind::Rebase,
            progress: Some((2, 2)),
            branch: Some("feature".into()),
        })
    );
    repo.write("file.txt", "both\n");
    repo.git(&["add", "file.txt"]);
    let resume = GitOperation::Continue(InProgressKind::Rebase);
    assert_completed(repo.run(resume, cx).await);
    assert_eq!(repo.subjects(), ["base", "main", "clean", "conflicting"]);
    repo.assert_idle();

    repo.git(&["reset", "--hard", "ORIG_HEAD"]);
    assert_stopped(repo.run(rebase, cx).await, true);
    assert_completed(
        repo.run(GitOperation::Skip(InProgressKind::Rebase), cx)
            .await,
    );
    assert_eq!(repo.subjects(), ["base", "main", "clean"]);
    repo.assert_idle();
}

#[gpui::test]
async fn test_cherry_pick_and_revert(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("file.txt", "base\n", "base");
    repo.git(&["checkout", "-b", "feature"]);
    let picked = repo.commit("picked.txt", "picked\n", "picked");
    let conflicting = repo.commit("file.txt", "feature\n", "conflicting");
    repo.git(&["checkout", "main"]);
    repo.commit("file.txt", "main\n", "main");

    let cherry_pick = |commit: &str| GitOperation::CherryPick {
        commit: commit.into(),
    };
    let revert = |commit: &str| GitOperation::Revert {
        commit: commit.into(),
    };
    assert_completed(repo.run(cherry_pick(&picked), cx).await);
    assert_eq!(repo.read("picked.txt"), "picked\n");
    assert_completed(repo.run(revert("HEAD"), cx).await);
    assert_eq!(repo.subjects().last().unwrap(), "Revert \"picked\"");

    assert_stopped(repo.run(cherry_pick(&conflicting), cx).await, true);
    let kind = InProgressKind::CherryPick;
    let in_progress = repo.repository.operation_in_progress().await.unwrap();
    assert_eq!(in_progress.kind, kind);
    assert_completed(repo.run(GitOperation::Abort(kind), cx).await);
    repo.assert_idle();

    assert_stopped(repo.run(revert(&conflicting), cx).await, true);
    let kind = InProgressKind::Revert;
    let in_progress = repo.repository.operation_in_progress().await.unwrap();
    assert_eq!(in_progress.kind, kind);
    assert_completed(repo.run(GitOperation::Abort(kind), cx).await);
    repo.assert_idle();

    repo.git(&["checkout", "-b", "topic", "HEAD~2"]);
    repo.commit("topic.txt", "topic\n", "topic");
    repo.git(&["checkout", "main"]);
    repo.git(&["merge", "--no-ff", "-m", "merge", "topic"]);
    assert_completed(repo.run(revert("HEAD"), cx).await);
    assert!(!repo.directory.path().join("topic.txt").exists());
}

#[gpui::test]
async fn test_interactive_rebase(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.git(&["config", "rebase.autoSquash", "true"]);
    repo.git(&["config", "rebase.missingCommitsCheck", "error"]);
    repo.git(&["config", "rebase.updateRefs", "true"]);

    let base = repo.commit("base.txt", "base\n", "base");
    let a = repo.commit("a.txt", "a\n", "a");
    let b = repo.commit("b.txt", "b\n", "b\n\nbody of b");
    let c = repo.commit("c.txt", "c\n", "fixup! a");
    let d = repo.commit("d.txt", "d\n", "d");
    let e = repo.commit("e.txt", "e\n", "e");

    let commits = repo.repository.rebase_commits(a.clone()).await.unwrap();
    assert_eq!(
        commits
            .iter()
            .map(|commit| commit.sha.as_ref())
            .collect::<Vec<_>>(),
        [&a, &b, &c, &d, &e]
    );
    assert_eq!(commits[1].message, "b\n\nbody of b");
    assert_eq!(commits[1].subject(), "b");
    let all_commits = repo.repository.rebase_commits(base).await.unwrap();
    assert_eq!(all_commits.len(), 6);

    let rebase = |from: &str, steps| GitOperation::InteractiveRebase {
        from: from.into(),
        steps,
    };
    let steps = vec![
        reword(&b, "# new b\n\nit's \"quoted\" $HOME"),
        step(RebaseAction::Pick, &a),
        step(RebaseAction::Fixup, &c),
        step(RebaseAction::Drop, &d),
        step(RebaseAction::Squash, &e),
    ];
    assert_completed(repo.run(rebase(&a, steps), cx).await);
    assert_eq!(repo.subjects(), ["base", "# new b", "a"]);
    assert_eq!(
        repo.git(&["log", "-1", "--skip=1", "--format=%b"]),
        "it's \"quoted\" $HOME"
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%B"]), "a\n\ne");
    assert_eq!(repo.read("c.txt"), "c\n");
    assert!(!repo.directory.path().join("d.txt").exists());
    repo.assert_idle();

    let error = repo
        .run(rebase("HEAD", vec![step(RebaseAction::Pick, &a)]), cx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("has changed"), "{error}");
}

#[gpui::test]
async fn test_interactive_rebase_that_stops(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let root = repo.commit("base.txt", "base\n", "base");
    let first = repo.commit("file.txt", "1\n", "first");
    let second = repo.commit("file.txt", "2\n", "second");
    let third = repo.commit("other.txt", "3\n", "third");

    let rebase = |from: &str, steps| GitOperation::InteractiveRebase {
        from: from.into(),
        steps,
    };
    let resume = GitOperation::Continue(InProgressKind::Rebase);

    let steps = vec![
        step(RebaseAction::Drop, &first),
        reword(&second, "second, but better"),
        reword(&third, "third, but better"),
    ];
    assert_stopped(repo.run(rebase(&first, steps), cx).await, true);
    repo.write("file.txt", "2\n");
    repo.git(&["add", "file.txt"]);
    assert_completed(repo.run(resume.clone(), cx).await);
    assert_eq!(
        repo.subjects(),
        ["base", "second, but better", "third, but better"]
    );
    repo.assert_idle();

    let list_commits = async |from: &str| {
        let commits = repo.repository.rebase_commits(from.into()).await;
        commits.unwrap()
    };
    let commits = list_commits("HEAD~1").await;
    let steps = vec![
        step(RebaseAction::Edit, &commits[0].sha),
        step(RebaseAction::Pick, &commits[1].sha),
    ];
    assert_stopped(repo.run(rebase("HEAD~1", steps), cx).await, false);
    repo.write("file.txt", "edited\n");
    repo.git(&["commit", "--amend", "--all", "--no-edit"]);
    assert_completed(repo.run(resume, cx).await);
    assert_eq!(repo.git(&["show", "HEAD~1:file.txt"]), "edited");
    repo.assert_idle();

    let commits = list_commits("HEAD~1").await;
    let steps = |actions: &[RebaseAction], commits: &[RebaseCommit]| {
        actions
            .iter()
            .zip(commits)
            .map(|(action, commit)| step(*action, &commit.sha))
            .collect::<Vec<_>>()
    };
    let all_commits = list_commits(&root).await;
    use RebaseAction::{Drop, Fixup, Pick, Squash};
    for (operation, expected) in [
        (
            rebase("HEAD~1", steps(&[Squash, Pick], &commits)),
            "no previous",
        ),
        (
            rebase("HEAD~1", steps(&[Drop, Drop], &commits)),
            "at least one",
        ),
        (
            rebase(&root, steps(&[Drop, Pick, Pick], &all_commits)),
            "has to stay the first",
        ),
    ] {
        let error = repo.run(operation, cx).await.unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        repo.assert_idle();
    }

    let fixup = rebase(&root, steps(&[Pick, Fixup, Pick], &all_commits));
    assert_completed(repo.run(fixup, cx).await);
    assert_eq!(repo.subjects(), ["base", "third, but better"]);
    assert_eq!(list_commits("HEAD~1").await.len(), 2);
}

#[gpui::test]
async fn test_rebase_commits_refuses_what_a_rebase_would_lose(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("base.txt", "base\n", "base");
    repo.git(&["checkout", "-b", "feature"]);
    let feature = repo.commit("feature.txt", "feature\n", "feature");
    repo.git(&["checkout", "main"]);

    let error = repo.repository.rebase_commits(feature.clone()).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("not part of the current branch"), "{error}");

    repo.git(&["merge", "--no-ff", "-m", "merge", "feature"]);
    let error = repo.repository.rebase_commits(feature).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("merge commits"), "{error}");
}

#[gpui::test]
async fn test_remote_branches_and_tags(cx: &mut TestAppContext) {
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-b", "main"]);
    let repo = TestRepo::new(cx);
    repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
    let commit = repo.commit("file.txt", "contents\n", "initial");
    repo.git(&["push", "origin", "main", "main:feature"]);
    repo.git(&["tag", "light"]);
    repo.git(&["tag", "-a", "annotated", "-m", "message"]);

    let mut tags = repo.repository.tags().await.unwrap();
    tags.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(
        tags,
        ["annotated", "light"].map(|name| Tag {
            name: name.into(),
            commit: commit.clone().into(),
        })
    );

    let remote_refs = || git(remote.path(), &["for-each-ref", "--format=%(refname)"]);
    let origin = || "origin".to_string();
    let push_tag = GitOperation::PushTag {
        remote: origin(),
        tag: "light".into(),
    };
    assert_completed(repo.run(push_tag, cx).await);
    assert_eq!(
        remote_refs(),
        "refs/heads/feature\nrefs/heads/main\nrefs/tags/light"
    );
    assert_completed(
        repo.run(GitOperation::PushAllTags { remote: origin() }, cx)
            .await,
    );
    let delete_tag = GitOperation::DeleteRemoteTag {
        remote: origin(),
        tag: "light".into(),
    };
    assert_completed(repo.run(delete_tag, cx).await);
    let delete_branch = GitOperation::DeleteRemoteBranch {
        remote: origin(),
        branch: "feature".into(),
    };
    assert_completed(repo.run(delete_branch, cx).await);
    assert_eq!(remote_refs(), "refs/heads/main\nrefs/tags/annotated");

    let upstream = |upstream: Option<&str>| GitOperation::SetUpstream {
        branch: "main".into(),
        upstream: upstream.map(Into::into),
    };
    assert_completed(repo.run(upstream(Some("origin/main")), cx).await);
    let tracked = ["for-each-ref", "--format=%(upstream:short)", "refs/heads"];
    assert_eq!(repo.git(&tracked), "origin/main");
    assert_completed(repo.run(upstream(None), cx).await);
    assert_eq!(repo.git(&tracked), "");
}

#[gpui::test]
async fn test_annotated_tag_and_remote_url(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let commit = repo.commit("file.txt", "one\n", "first");
    repo.commit("file.txt", "two\n", "second");
    let message = "Version 1\n\n# is not a comment\n--force";
    let create_tag = || GitOperation::CreateAnnotatedTag {
        name: "v1".into(),
        commit: commit.clone(),
        message: message.into(),
    };
    assert_completed(repo.run(create_tag(), cx).await);
    assert_eq!(repo.git(&["cat-file", "-t", "v1"]), "tag");
    assert_eq!(repo.git(&["rev-parse", "v1^{commit}"]), commit);
    let contents = ["for-each-ref", "--format=%(contents)", "refs/tags/v1"];
    assert_eq!(repo.git(&contents), message);
    repo.run(create_tag(), cx).await.unwrap_err();

    repo.git(&["remote", "add", "origin", "https://example.com/old.git"]);
    let set_url = |remote: &str| GitOperation::SetRemoteUrl {
        remote: remote.into(),
        url: "git@example.com:new.git".into(),
    };
    assert_completed(repo.run(set_url("origin"), cx).await);
    assert_eq!(
        repo.git(&["remote", "get-url", "origin"]),
        "git@example.com:new.git"
    );
    repo.run(set_url("missing"), cx).await.unwrap_err();
}

#[gpui::test]
async fn test_patches(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.git(&["config", "format.coverLetter", "true"]);
    repo.git(&["config", "format.outputDirectory", "elsewhere"]);
    let first = repo.commit("a.txt", "one\ntwo\nthree\n", "first");
    fs::write(repo.directory.path().join("image.bin"), [0, 159, 146, 150]).unwrap();
    repo.write("b.txt", "new\n");
    repo.git(&["add", "--all"]);
    let second = repo.commit("a.txt", "one\n2\nthree\n", "second");

    let patches = tempfile::tempdir().unwrap();
    let file = patches.path().join("my change.patch");
    let save = |commit: &str| GitOperation::SavePatch {
        commit: commit.into(),
        file: file.clone(),
    };
    let apply = || GitOperation::ApplyPatch { file: file.clone() };
    assert_completed(repo.run(save(&second), cx).await);
    let patch = fs::read_to_string(&file).unwrap();
    assert!(patch.contains("Subject: [PATCH] second"), "{patch}");

    repo.git(&["reset", "--hard", &first]);
    assert_completed(repo.run(apply(), cx).await);
    assert_eq!(repo.read("a.txt"), "one\n2\nthree\n");
    assert_eq!(repo.read("b.txt"), "new\n");
    assert_eq!(
        fs::read(repo.directory.path().join("image.bin")).unwrap(),
        [0, 159, 146, 150]
    );
    assert_eq!(
        repo.git(&["status", "--porcelain"]),
        "M a.txt\n?? b.txt\n?? image.bin"
    );

    repo.git(&["clean", "--force"]);
    repo.write("a.txt", "something else\n");
    repo.run(apply(), cx).await.unwrap_err();
    assert_eq!(repo.git(&["status", "--porcelain"]), "M a.txt");
    assert_eq!(repo.read("a.txt"), "something else\n");
    repo.git(&["reset", "--hard"]);

    assert_completed(repo.run(save(&first), cx).await);
    let patch = fs::read_to_string(&file).unwrap();
    assert!(patch.contains("Subject: [PATCH] first"), "{patch}");
    repo.git(&["checkout", "-b", "side"]);
    repo.commit("side.txt", "side\n", "side");
    repo.git(&["checkout", "main"]);
    repo.git(&["merge", "--no-ff", "--no-edit", "side"]);
    let error = repo.run(save("HEAD"), cx).await.unwrap_err();
    assert!(error.to_string().contains("merge commit"), "{error}");
    assert_eq!(fs::read_to_string(&file).unwrap(), patch);
}

#[gpui::test]
async fn test_stash_branch_and_detached_checkout(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let first = repo.commit("file.txt", "1\n", "first");
    repo.write("file.txt", "stashed\n");
    repo.git(&["stash"]);
    repo.commit("file.txt", "2\n", "second");

    let stash_branch = GitOperation::StashBranch {
        name: "from-stash".into(),
        index: 0,
    };
    assert_completed(repo.run(stash_branch, cx).await);
    assert_eq!(repo.git(&["branch", "--show-current"]), "from-stash");
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), first);
    assert_eq!(repo.read("file.txt"), "stashed\n");

    let checkout = GitOperation::CheckoutCommit {
        commit: "main".into(),
    };
    let error = repo.run(checkout.clone(), cx).await.unwrap_err();
    assert!(error.to_string().contains("overwritten"), "{error}");
    repo.git(&["checkout", "--", "file.txt"]);
    assert_completed(repo.run(checkout, cx).await);
    assert_eq!(repo.git(&["branch", "--show-current"]), "");
}

#[gpui::test]
async fn test_submodules(cx: &mut TestAppContext) {
    let library = TestRepo::new(cx);
    let commit = library.commit("lib.txt", "library\n", "library");
    let repo = TestRepo::new(cx);
    assert_eq!(repo.repository.submodules().await.unwrap(), []);
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        library.directory.path().to_str().unwrap(),
        "my lib",
    ]);
    repo.git(&["commit", "-m", "add submodule"]);

    let submodule = |status| Submodule {
        path: "my lib".into(),
        commit: commit.clone().into(),
        status,
    };
    let submodules = async || repo.repository.submodules().await.unwrap();
    assert_eq!(submodules().await, [submodule(SubmoduleStatus::UpToDate)]);
    repo.git(&["submodule", "deinit", "-f", "my lib"]);
    assert_eq!(
        submodules().await,
        [submodule(SubmoduleStatus::NotInitialized)]
    );

    let update = GitOperation::UpdateSubmodules {
        path: Some("my lib".into()),
    };
    assert_completed(repo.run(update, cx).await);
    assert_eq!(submodules().await, [submodule(SubmoduleStatus::UpToDate)]);
    assert_eq!(repo.read("my lib/lib.txt"), "library\n");
}

#[test]
fn test_rejects_option_like_names() {
    let evil = || "--upload-pack=evil".to_string();
    for operation in [
        GitOperation::Merge {
            revision: evil(),
            mode: MergeMode::default(),
        },
        GitOperation::Rebase { onto: evil() },
        GitOperation::InteractiveRebase {
            from: evil(),
            steps: Vec::new(),
        },
        GitOperation::CherryPick { commit: evil() },
        GitOperation::Revert { commit: evil() },
        GitOperation::CheckoutCommit { commit: evil() },
        GitOperation::ResetHard { commit: evil() },
        GitOperation::SetUpstream {
            branch: evil(),
            upstream: None,
        },
        GitOperation::StashBranch {
            name: evil(),
            index: 0,
        },
        GitOperation::PushTag {
            remote: evil(),
            tag: "tag".into(),
        },
        GitOperation::PushAllTags { remote: evil() },
        GitOperation::DeleteRemoteTag {
            remote: evil(),
            tag: "tag".into(),
        },
        GitOperation::DeleteRemoteBranch {
            remote: evil(),
            branch: "branch".into(),
        },
        GitOperation::SetRemoteUrl {
            remote: evil(),
            url: "url".into(),
        },
        GitOperation::SetRemoteUrl {
            remote: "origin".into(),
            url: evil(),
        },
        GitOperation::CreateAnnotatedTag {
            name: evil(),
            commit: "HEAD".into(),
            message: "message".into(),
        },
        GitOperation::CreateAnnotatedTag {
            name: "tag".into(),
            commit: evil(),
            message: "message".into(),
        },
        GitOperation::SavePatch {
            commit: evil(),
            file: "/a.patch".into(),
        },
    ] {
        let error = operation.arguments().unwrap_err().to_string();
        assert!(error.contains("cannot start with '-'"), "{error}");
    }
}

#[gpui::test]
async fn test_flow_feature(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let workflow = async || repo.repository.workflow().await.unwrap();
    repo.commit("file.txt", "1\n", "first");
    assert_eq!(workflow().await, Workflow::default());
    let feature = || (FlowKind::Feature, "login".to_string());
    let start = |(kind, name)| GitOperation::Flow(FlowOperation::Start { kind, name });
    let finish = |(kind, name)| GitOperation::Flow(FlowOperation::Finish { kind, name });
    let error = repo.run(start(feature()), cx).await.unwrap_err();
    assert!(error.to_string().contains("not set up"), "{error}");

    let initialize = |main: &str| {
        GitOperation::Flow(FlowOperation::Initialize {
            main: main.into(),
            develop: "develop".into(),
        })
    };
    let error = repo.run(initialize("master"), cx).await.unwrap_err();
    assert!(error.to_string().contains("no branch named"), "{error}");
    assert_completed(repo.run(initialize("main"), cx).await);
    let config = FlowConfig::new("main", "develop");
    assert_eq!(workflow().await.flow, Some(config.clone()));
    assert_eq!(
        config.parse_branch("feature/a/b"),
        Some((FlowKind::Feature, "a/b"))
    );
    assert_eq!(config.parse_branch("develop"), None);

    assert_completed(repo.run(start(feature()), cx).await);
    assert_eq!(repo.git(&["branch", "--show-current"]), "feature/login");
    repo.commit("login.txt", "login\n", "login");
    repo.write("file.txt", "not committed\n");
    let error = repo.run(finish(feature()), cx).await.unwrap_err();
    assert!(error.to_string().contains("commit or stash"), "{error}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "feature/login");
    repo.git(&["checkout", "--", "file.txt"]);

    assert_completed(repo.run(finish(feature()), cx).await);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s", "develop"]),
        "Merge branch 'feature/login' into develop"
    );
    assert_eq!(
        repo.git(&["for-each-ref", "--format=%(refname:short)"]),
        "develop\nmain"
    );
    assert_eq!(repo.git(&["rev-list", "--count", "main"]), "1");
    let error = repo.run(finish(feature()), cx).await.unwrap_err();
    assert!(error.to_string().contains("no branch named"), "{error}");
}

#[gpui::test]
async fn test_flow_release_with_conflicts(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    repo.commit("file.txt", "1\n", "first");
    let initialize = GitOperation::Flow(FlowOperation::Initialize {
        main: "main".into(),
        develop: "develop".into(),
    });
    assert_completed(repo.run(initialize, cx).await);
    let (kind, name) = (FlowKind::Hotfix, "1.0.1".to_string());
    let start = GitOperation::Flow(FlowOperation::Start {
        kind,
        name: name.clone(),
    });
    let finish = GitOperation::Flow(FlowOperation::Finish { kind, name });
    assert_eq!(finish.summary(), "git flow hotfix finish 1.0.1");

    repo.git(&["checkout", "develop"]);
    repo.commit("file.txt", "developed\n", "develop");
    assert_completed(repo.run(start, cx).await);
    assert_eq!(repo.read("file.txt"), "1\n");
    repo.commit("file.txt", "fixed\n", "fix");

    assert_stopped(repo.run(finish.clone(), cx).await, true);
    assert_eq!(repo.git(&["show", "1.0.1:file.txt"]), "fixed");
    let error = repo.run(finish.clone(), cx).await.unwrap_err();
    assert!(error.to_string().contains("is in progress"), "{error}");
    repo.write("file.txt", "both\n");
    repo.git(&["add", "file.txt"]);
    let resume = GitOperation::Continue(InProgressKind::Merge);
    assert_completed(repo.run(resume, cx).await);

    let main = repo.git(&["rev-parse", "main"]);
    assert_completed(repo.run(finish, cx).await);
    assert_eq!(repo.git(&["rev-parse", "main"]), main);
    assert_eq!(repo.git(&["show", "develop:file.txt"]), "both");
    assert_eq!(
        repo.git(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/develop\nrefs/heads/main\nrefs/tags/1.0.1"
    );
    repo.assert_idle();
}

#[gpui::test]
async fn test_files_and_messages(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let messages = async || repo.repository.recent_messages(3).await.unwrap();
    assert!(messages().await.is_empty());
    let first = repo.commit("a b.txt", "1\n", "first\n\nwith details");
    fs::create_dir(repo.directory.path().join("dir")).unwrap();
    repo.commit("dir/ü.txt", "2\n", "second");
    repo.commit("a b.txt", "3\n", "second");
    assert_eq!(messages().await, ["second", "first\n\nwith details"]);

    let files = async |commit: &str| {
        let files = repo.repository.files_at(commit.into()).await.unwrap();
        let files = files.iter().map(|path| path.as_unix_str().to_string());
        files.collect::<Vec<_>>()
    };
    assert_eq!(files("HEAD").await, ["a b.txt", "dir/ü.txt"]);
    assert_eq!(files(&first).await, ["a b.txt"]);
}

#[test]
fn test_parse_lfs_patterns() {
    let attributes = "\
# *.old filter=lfs
*.psd filter=lfs diff=lfs merge=lfs -text
*.txt text
my[[:space:]]file.bin filter=lfs -text
";
    assert_eq!(parse_lfs_patterns(attributes), ["*.psd", "my file.bin"]);
}

#[gpui::test]
async fn test_graph_shows_stashes_and_lost_commits(cx: &mut TestAppContext) {
    let repo = TestRepo::new(cx);
    let first = repo.commit("file.txt", "1\n", "first");
    let lost = repo.commit("file.txt", "2\n", "lost");
    repo.git(&["reset", "--hard", "HEAD~1"]);
    for name in ["one", "two"] {
        repo.write("file.txt", name);
        repo.write("untracked.txt", name);
        repo.git(&["stash", "push", "--include-untracked", "-m", name]);
    }
    let graph = async |source: LogSource| {
        let (tx, rx) = smol::channel::unbounded();
        repo.repository
            .initial_graph_data(source, LogOrder::DateOrder, tx)
            .await
            .unwrap();
        let mut commits = Vec::new();
        while let Ok(chunk) = rx.try_recv() {
            commits.extend(chunk.into_iter().map(|commit| {
                (
                    commit.sha.to_string(),
                    commit
                        .parents
                        .iter()
                        .map(Oid::to_string)
                        .collect::<Vec<_>>(),
                    commit
                        .ref_names
                        .iter()
                        .map(|name| name.to_string())
                        .collect::<Vec<_>>(),
                )
            }));
        }
        commits.sort_by(|a, b| a.2.cmp(&b.2));
        commits
    };
    let stash = |index: usize| {
        let name = format!("stash@{{{index}}}");
        (
            repo.git(&["rev-parse", &name]),
            vec![first.clone()],
            vec![name],
        )
    };
    let head = (first.clone(), Vec::new(), vec!["HEAD -> main".to_string()]);
    assert_eq!(
        graph(LogSource::All).await,
        [head.clone(), stash(0), stash(1)]
    );
    assert_eq!(
        graph(LogSource::AllWithLostCommits).await,
        [
            (lost, vec![first.clone()], Vec::new()),
            head,
            stash(0),
            stash(1)
        ]
    );
}
