use super::*;
use crate::{
    commit_files, git_workflow,
    image_diff_view::{ImageDiffView, ImageVersion},
    refs_sidebar::{RefsSidebar, edit_remote_url},
};
use fs::FakeFs;
use git::{
    operation::{
        FlowConfig, FlowKind, InProgressKind, OperationInProgress, RebaseAction, RebaseCommit,
        RebaseStep, Submodule, SubmoduleStatus, Workflow,
    },
    repository::RepoPath,
    stash::GitStash,
};
use gpui::{TestAppContext, VisualTestContext};
use menu::{SelectFirst, SelectNext};
use project::Project;
use serde_json::json;
use settings::SettingsStore;
use std::{path::Path, sync::Arc};
use workspace::MultiWorkspace;

const GIT_DIR: &str = "/project/.git";

struct TestRepository {
    fs: Arc<FakeFs>,
    workspace: Entity<Workspace>,
    git: GitContext,
}

impl TestRepository {
    /// Opens a repository with the branches `main`, which is checked out, `feature` and
    /// `origin/main`.
    async fn open(cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
        zlog::init_test();
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            crate::init(cx);
        });
        let fs = FakeFs::new(cx.background_executor.clone());
        fs.insert_tree("/project", json!({".git": {}, "a.txt": "a"}))
            .await;
        fs.insert_branches(Path::new(GIT_DIR), &["main", "feature", "origin/main"]);
        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let git = workspace.update(cx, |workspace, cx| {
            GitContext::active(workspace, cx).expect("a repository should be active")
        });
        (Self { fs, workspace, git }, cx)
    }

    fn operations(&self) -> Vec<GitOperation> {
        self.fs
            .with_git_state(Path::new(GIT_DIR), false, |state| state.operations.clone())
            .expect("the repository should exist")
    }

    fn branches(&self) -> Vec<String> {
        let branches = self
            .fs
            .with_git_state(Path::new(GIT_DIR), false, |state| state.branches.clone())
            .expect("the repository should exist");
        let mut branches = branches.into_iter().collect::<Vec<_>>();
        branches.sort();
        branches
    }

    fn branch(&self, name: &str, cx: &VisualTestContext) -> GitRef {
        let repository = self.git.repository.upgrade().expect("should be open");
        repository.read_with(cx, |repository, _| {
            GitRef::from_decoration(name, &repository.branch_list).expect("the branch should exist")
        })
    }

    /// Chooses the entry at `index` in the menu of a ref.
    fn choose(&self, git_ref: GitRef, index: usize, cx: &mut VisualTestContext) {
        let git = self.git.clone();
        let menu = cx.update(|window, cx| {
            ContextMenu::build(window, cx, move |menu, _, cx| {
                git_ref.add_menu_entries(menu, &git, cx)
            })
        });
        Self::choose_in(menu, index, cx);
    }

    fn choose_in(menu: Entity<ContextMenu>, index: usize, cx: &mut VisualTestContext) {
        menu.update_in(cx, |menu, window, cx| {
            menu.select_first(&SelectFirst, window, cx);
            for _ in 0..index {
                menu.select_next(&SelectNext, window, cx);
            }
            menu.confirm(&Confirm, window, cx);
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn test_refs_sidebar(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.fs
        .with_git_state(Path::new(GIT_DIR), true, |state| {
            state
                .refs
                .insert("refs/tags/v1.0".to_string(), "1".repeat(40));
            state.stash_entries = GitStash {
                entries: [StashEntry {
                    index: 0,
                    oid: Oid::from_bytes(&[2; 20]).unwrap(),
                    message: "half done".to_string(),
                    branch: Some("main".to_string()),
                    timestamp: 1,
                }]
                .into(),
            };
            state.submodules = vec![Submodule {
                path: "vendor/library".into(),
                commit: "3".repeat(40).into(),
                status: SubmoduleStatus::UpToDate,
            }];
        })
        .unwrap();
    cx.run_until_parked();

    let repository = test.git.repository.upgrade().unwrap();
    let workspace = test.workspace.downgrade();
    let project = test
        .workspace
        .read_with(cx, |workspace, _| workspace.project().clone());
    let sidebar = cx.new_window_entity(|window, cx| {
        RefsSidebar::new(&repository, &project, workspace, window, cx)
    });
    cx.run_until_parked();
    let outline = |cx: &VisualTestContext| sidebar.read_with(cx, |sidebar, _| sidebar.outline());
    assert_eq!(
        outline(cx),
        [
            "Branches 2",
            "  feature",
            "  main",
            "Remotes 1",
            "  origin",
            "  origin/main",
            "Tags 1",
            "  v1.0",
            "Stashes 1",
            "  half done",
            "Worktrees 0",
            "Submodules 1",
            "  vendor/library",
        ]
    );

    sidebar.update(cx, |sidebar, cx| sidebar.collapse_branches(cx));
    assert_eq!(outline(cx)[..2], ["Branches 2", "Remotes 1"]);

    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.set_filter("MAIN", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        outline(cx),
        [
            "Branches 1",
            "  main",
            "Remotes 1",
            "  origin",
            "  origin/main"
        ]
    );
    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.set_filter("feature", window, cx)
    });
    cx.run_until_parked();

    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.double_click("feature", window, cx)
    });
    cx.run_until_parked();
    let branch = cx.update(|_, cx| test.git.current_branch(cx));
    assert_eq!(branch, Some("feature".into()));

    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.set_filter("v1", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(outline(cx), ["Tags 1", "  v1.0"]);
    test.choose(GitRef::Tag("v1.0".into()), 6, cx);
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    assert_eq!(outline(cx), Vec::<String>::new());
    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.set_filter("feature", window, cx)
    });
    cx.run_until_parked();

    test.fs.insert_branches(Path::new(GIT_DIR), &["feature-2"]);
    cx.run_until_parked();
    assert_eq!(outline(cx), ["Branches 2", "  feature", "  feature-2"]);
}

#[gpui::test]
async fn test_refs_sidebar_folders(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.fs.insert_branches(
        Path::new(GIT_DIR),
        &[
            "refs/heads/topic/a",
            "refs/heads/topic/deep/b",
            "refs/heads/topic/deep/c",
            "zebra",
        ],
    );
    cx.run_until_parked();
    let repository = test.git.repository.upgrade().unwrap();
    let workspace = test.workspace.downgrade();
    let project = test
        .workspace
        .read_with(cx, |workspace, _| workspace.project().clone());
    let sidebar = cx.new_window_entity(|window, cx| {
        RefsSidebar::new(&repository, &project, workspace, window, cx)
    });
    cx.run_until_parked();
    let branches = |cx: &VisualTestContext| {
        let outline = sidebar.read_with(cx, |sidebar, _| sidebar.outline());
        outline
            .into_iter()
            .take_while(|row| !row.starts_with("Remotes"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        branches(cx),
        [
            "Branches 6",
            "  feature",
            "  main",
            "  topic/",
            "  topic/a",
            "    deep/",
            "  topic/deep/b",
            "  topic/deep/c",
            "  zebra",
        ]
    );

    sidebar.update(cx, |sidebar, cx| sidebar.collapse_folder("topic/deep", cx));
    assert_eq!(
        branches(cx)[3..],
        ["  topic/", "  topic/a", "    deep/", "  zebra"]
    );
    sidebar.update(cx, |sidebar, cx| sidebar.collapse_folder("topic", cx));
    assert_eq!(branches(cx)[3..], ["  topic/", "  zebra"]);

    sidebar.update_in(cx, |sidebar, window, cx| {
        sidebar.set_filter("deep/b", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        branches(cx),
        ["Branches 1", "  topic/", "    deep/", "  topic/deep/b"]
    );
}

#[gpui::test]
async fn test_add_remote(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    let repository = test.git.repository.upgrade().unwrap();
    let workspace = test.workspace.downgrade();
    let project = test
        .workspace
        .read_with(cx, |workspace, _| workspace.project().clone());
    let sidebar = cx.new_window_entity(|window, cx| {
        RefsSidebar::new(&repository, &project, workspace, window, cx)
    });
    cx.run_until_parked();

    sidebar.update_in(cx, |sidebar, window, cx| sidebar.add_remote(window, cx));
    let modal = test
        .workspace
        .read_with(cx, |workspace, cx| {
            workspace.active_modal::<AddRemoteModal>(cx)
        })
        .expect("the user should be asked for the remote");
    modal.update_in(cx, |modal, window, cx| {
        assert_eq!(modal.name.read(cx).text(cx), "origin");
        modal.confirm(&Confirm, window, cx);
        assert!(modal.confirm.is_some());
        modal.name.update(cx, |editor, cx| {
            editor.set_text("upstream", window, cx);
        });
        modal.url.update(cx, |editor, cx| {
            editor.set_text("https://example.com/upstream.git", window, cx);
        });
        modal.confirm(&Confirm, window, cx);
    });
    cx.run_until_parked();
    let outline = sidebar.read_with(cx, |sidebar, _| sidebar.outline());
    assert_eq!(
        outline,
        [
            "Branches 2",
            "  feature",
            "  main",
            "Remotes 2",
            "  origin",
            "  origin/main",
            "  upstream",
            "Tags 0",
            "Stashes 0",
            "Worktrees 0",
        ]
    );
}

#[gpui::test]
async fn test_edit_remote_url(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.fs
        .insert_branches(Path::new(GIT_DIR), &["origin/HEAD"]);
    cx.run_until_parked();
    let repository = test.git.repository.upgrade().unwrap();
    let workspace = test.workspace.downgrade();
    let project = test
        .workspace
        .read_with(cx, |workspace, _| workspace.project().clone());
    let sidebar = cx.new_window_entity(|window, cx| {
        RefsSidebar::new(&repository, &project, workspace, window, cx)
    });
    cx.run_until_parked();
    let outline = sidebar.read_with(cx, |sidebar, _| sidebar.outline());
    assert!(outline.contains(&"  origin/main".to_string()));
    assert!(!outline.contains(&"  origin/HEAD".to_string()));

    let edit = |new_url: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let (remote, url) = ("origin".into(), "https://example.com/old.git".into());
            edit_remote_url(remote, url, &test.git, &sidebar.downgrade(), window, cx)
        });
        let modal = test
            .workspace
            .read_with(cx, |workspace, cx| workspace.active_modal::<NameModal>(cx))
            .expect("the user should be asked for the URL");
        modal.update_in(cx, |modal, window, cx| {
            assert_eq!(
                modal.editor.read(cx).text(cx),
                "https://example.com/old.git"
            );
            modal
                .editor
                .update(cx, |editor, cx| editor.set_text(new_url, window, cx));
            modal.confirm(&Confirm, window, cx);
        });
        cx.run_until_parked();
    };
    edit("https://example.com/old.git", cx);
    assert_eq!(test.operations(), []);
    edit(" git@example.com:new.git ", cx);
    assert_eq!(
        test.operations(),
        [GitOperation::SetRemoteUrl {
            remote: "origin".to_string(),
            url: "git@example.com:new.git".to_string(),
        }]
    );
}

#[gpui::test]
async fn test_patches(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    let commit = Oid::from_bytes(&[1; 20]).unwrap();
    let git = test.git.clone();
    cx.update(|window, cx| git.save_patch(commit, window, cx));
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert_eq!(test.operations(), []);

    cx.update(|window, cx| git.save_patch(commit, window, cx));
    cx.simulate_new_path_selection(|directory| Some(directory.join("a.patch")));
    cx.run_until_parked();
    let file = Path::new("/project/a.patch").to_path_buf();
    let save = GitOperation::SavePatch {
        commit: commit.to_string(),
        file: file.clone(),
    };
    assert_eq!(test.operations(), [save.clone()]);

    test.workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&workspace.focus_handle(cx), cx)
    });
    cx.dispatch_action(ApplyPatch);
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.multiple);
        Some(vec![file.clone()])
    });
    cx.run_until_parked();
    assert_eq!(test.operations(), [save, GitOperation::ApplyPatch { file }]);
}

#[gpui::test]
async fn test_branch_menu(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;

    let feature = test.branch("feature", cx);
    test.choose(feature.clone(), 2, cx);
    assert_eq!(
        test.operations(),
        [GitOperation::Rebase {
            onto: "feature".to_string()
        }]
    );

    test.choose(feature.clone(), 8, cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(test.branches(), ["feature", "main", "origin/main"]);

    test.choose(feature, 8, cx);
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    assert_eq!(test.branches(), ["main", "origin/main"]);

    test.choose(test.branch("origin/main", cx), 5, cx);
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    assert_eq!(
        test.operations().last(),
        Some(&GitOperation::DeleteRemoteBranch {
            remote: "origin".to_string(),
            branch: "main".to_string(),
        })
    );
}

#[gpui::test]
async fn test_rename_branch(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.choose(test.branch("feature", cx), 7, cx);
    let modal = test
        .workspace
        .read_with(cx, |workspace, cx| workspace.active_modal::<NameModal>(cx))
        .expect("the user should be asked for the name");
    modal.update_in(cx, |modal, window, cx| {
        modal.editor.update(cx, |editor, cx| {
            assert_eq!(editor.text(cx), "feature");
            editor.set_text("new name", window, cx);
        });
        modal.confirm(&Confirm, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(test.branches(), ["main", "new-name", "origin/main"]);
}

#[gpui::test]
async fn test_operation_in_progress(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;

    cx.dispatch_action(AbortOperation);
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(test.operations(), []);

    test.fs
        .with_git_state(Path::new(GIT_DIR), true, |state| {
            state.operation_in_progress = Some(OperationInProgress {
                kind: InProgressKind::Rebase,
                progress: Some((1, 3)),
                branch: Some("feature".into()),
            });
        })
        .unwrap();
    cx.run_until_parked();
    let repository = test.git.repository.upgrade().unwrap();
    let is_shown = cx.update(|_, cx| {
        render_operation_in_progress(&repository, &test.git.workspace, false, cx).is_some()
    });
    assert!(is_shown);

    cx.dispatch_action(ContinueOperation);
    cx.dispatch_action(SkipOperation);
    cx.run_until_parked();
    cx.dispatch_action(AbortOperation);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Abort");
    cx.run_until_parked();
    assert_eq!(
        test.operations(),
        [
            GitOperation::Continue(InProgressKind::Rebase),
            GitOperation::Skip(InProgressKind::Rebase),
            GitOperation::Abort(InProgressKind::Rebase),
        ]
    );
}

#[gpui::test]
async fn test_interactive_rebase(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.fs
        .with_git_state(Path::new(GIT_DIR), true, |state| {
            state.rebase_commits = ["one", "two", "three"]
                .map(|message| RebaseCommit {
                    sha: message.into(),
                    author_name: "Somebody".into(),
                    message: message.into(),
                })
                .into();
        })
        .unwrap();
    cx.update(|window, cx| {
        InteractiveRebaseModal::open("one".to_string(), &test.git, window, cx);
    });
    cx.run_until_parked();
    let active_modal = |cx: &VisualTestContext| {
        test.workspace.read_with(cx, |workspace, cx| {
            workspace.active_modal::<InteractiveRebaseModal>(cx)
        })
    };
    let modal = active_modal(cx).expect("the dialog should be open");
    let outline = |cx: &VisualTestContext| modal.read_with(cx, |modal, _| modal.outline());
    assert_eq!(outline(cx), ["Pick three", "Pick two", "Pick one"]);

    cx.simulate_keystrokes("s");
    assert_eq!(outline(cx), ["Pick three", "Pick two", "Squash one"]);
    assert!(modal.read_with(cx, |modal, _| modal.problem_message().is_some()));

    cx.simulate_keystrokes("alt-up");
    assert_eq!(outline(cx), ["Pick three", "Squash one", "Pick two"]);
    assert_eq!(
        modal.read_with(cx, |modal, _| modal.problem_message()),
        None
    );
    modal.update_in(cx, |modal, window, cx| {
        modal.set_message("two and one", window, cx)
    });
    cx.dispatch_action(Confirm);
    cx.dispatch_action(Confirm);
    cx.simulate_input("details");
    cx.dispatch_action(Cancel);
    cx.run_until_parked();
    assert!(active_modal(cx).is_some());

    modal.update_in(cx, |modal, window, cx| modal.confirm_rebase(window, cx));
    cx.run_until_parked();
    assert!(active_modal(cx).is_none());
    let step = |action, commit: &str, message: Option<&str>| RebaseStep {
        action,
        commit: commit.to_string(),
        message: message.map(str::to_string),
    };
    assert_eq!(
        test.operations(),
        [GitOperation::InteractiveRebase {
            from: "one".to_string(),
            steps: vec![
                step(RebaseAction::Pick, "two", None),
                step(RebaseAction::Squash, "one", Some("two and one\ndetails")),
                step(RebaseAction::Pick, "three", None),
            ],
        }]
    );
}

#[gpui::test]
async fn test_ref_from_decoration(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    assert!(matches!(
        test.branch("HEAD -> main", cx),
        GitRef::LocalBranch(branch) if branch.name() == "main"
    ));
    assert!(matches!(
        test.branch("origin/main", cx),
        GitRef::RemoteBranch(branch) if branch.name() == "origin/main"
    ));
    assert_eq!(
        GitRef::from_decoration("tag: v1", &[]),
        Some(GitRef::Tag("v1".into()))
    );
    assert_eq!(GitRef::from_decoration("HEAD", &[]), None);
}

#[gpui::test]
async fn test_browse_files(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    let commit = "a".repeat(40);
    let files = [
        ("a.txt", "old\n".to_string()),
        ("data.bin", "\0".to_string()),
        ("red.pnm", "P3 1 1 255 255 0 0\n".to_string()),
    ];
    test.fs
        .set_head_for_repo(Path::new(GIT_DIR), &files, commit.clone());
    cx.run_until_parked();
    let commit = commit.parse::<Oid>().unwrap();
    let open = |name: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| commit_files::browse(commit, &test.git, window, cx));
        cx.run_until_parked();
        cx.simulate_input(name);
        cx.run_until_parked();
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
    };

    open("a.txt", cx);
    test.workspace.read_with(cx, |workspace, cx| {
        let editor = workspace.active_item_as::<Editor>(cx).unwrap();
        assert_eq!(editor.read(cx).text(cx), "old\n");
        assert!(editor.read(cx).read_only(cx));
        let title = workspace.active_item(cx).unwrap().tab_content_text(0, cx);
        assert_eq!(title, "a.txt @ aaaaaaa");
    });

    open("red.pnm", cx);
    let view = test.workspace.read_with(cx, |workspace, cx| {
        workspace.active_item_as::<ImageDiffView>(cx).unwrap()
    });
    let outline = view.read_with(cx, |view, _| view.outline());
    assert_eq!(outline, ["Commit aaaaaaa: 1 × 1, 19B"]);

    open("data.bin", cx);
    let (message, _) = cx.pending_prompt().expect("the user should be told");
    assert_eq!(message, "Cannot open the file");
}

#[gpui::test]
async fn test_image_diff(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    let files = [("image.pnm", "P3 1 1 255 255 0 0\n".to_string())];
    test.fs
        .set_head_for_repo(Path::new(GIT_DIR), &files, "a".repeat(40));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let path = RepoPath::new("image.pnm").unwrap();
        let versions = vec![
            ImageVersion::Head,
            ImageVersion::Index,
            ImageVersion::WorkingCopy,
        ];
        ImageDiffView::open(path, versions, &test.git, window, cx);
    });
    cx.run_until_parked();
    let view = test.workspace.read_with(cx, |workspace, cx| {
        workspace.active_item_as::<ImageDiffView>(cx).unwrap()
    });
    let outline = |cx: &VisualTestContext| view.read_with(cx, |view, _| view.outline());
    assert_eq!(
        outline(cx),
        [
            "Last Commit: 1 × 1, 19B",
            "Staged: missing",
            "Working Copy: missing",
        ]
    );

    test.fs
        .insert_file("/project/image.pnm", b"P3 2 1 255 0 0 0 9 9 9\n".to_vec())
        .await;
    cx.run_until_parked();
    assert_eq!(outline(cx)[2], "Working Copy: 2 × 1, 23B");

    test.fs
        .insert_file(
            "/project/image.pnm",
            b"version https://git-lfs.github.com/spec/v1\n".to_vec(),
        )
        .await;
    test.fs
        .set_index_for_repo(Path::new(GIT_DIR), &[("image.pnm", "x".to_string())]);
    cx.run_until_parked();
    assert_eq!(
        outline(cx)[2],
        "Working Copy: the image is stored with Git LFS"
    );
}

#[gpui::test]
async fn test_flow_menu(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    test.fs
        .insert_branches(Path::new(GIT_DIR), &["develop", "feature-login"]);
    cx.run_until_parked();
    let open = |workflow: Workflow, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            ContextMenu::build(window, cx, |menu, _, cx| {
                git_workflow::add_flow_entries(menu, workflow, &test.git, cx)
            })
        })
    };
    let enter = |text: &str, cx: &mut VisualTestContext| {
        cx.simulate_input(text);
        cx.dispatch_action(Confirm);
        cx.run_until_parked();
    };

    TestRepository::choose_in(open(Workflow::default(), cx), 0, cx);
    enter("", cx);
    let config = FlowConfig {
        feature_prefix: "feature-".into(),
        ..FlowConfig::new("main", "develop")
    };
    let workflow = Workflow {
        flow: Some(config),
        ..Default::default()
    };
    TestRepository::choose_in(open(workflow.clone(), cx), 1, cx);
    enter("1.0", cx);
    TestRepository::choose_in(open(workflow, cx), 3, cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Finish");
    cx.run_until_parked();
    assert_eq!(
        test.operations(),
        [
            GitOperation::Flow(FlowOperation::Initialize {
                main: "main".to_string(),
                develop: "develop".to_string(),
            }),
            GitOperation::Flow(FlowOperation::Start {
                kind: FlowKind::Release,
                name: "1.0".to_string(),
            }),
            GitOperation::Flow(FlowOperation::Finish {
                kind: FlowKind::Feature,
                name: "login".to_string(),
            }),
        ]
    );
}

#[gpui::test]
async fn test_lfs_menu(cx: &mut TestAppContext) {
    let (test, cx) = TestRepository::open(cx).await;
    let choose = |index: usize, cx: &mut VisualTestContext| {
        let workflow = Workflow {
            lfs_patterns: vec!["*.psd".into()],
            ..Default::default()
        };
        let menu = cx.update(|window, cx| {
            ContextMenu::build(window, cx, |menu, _, _| {
                git_workflow::add_lfs_entries(menu, workflow, &test.git)
            })
        });
        TestRepository::choose_in(menu, index, cx);
    };
    choose(0, cx);
    cx.simulate_input(" my files/*.bin ");
    cx.dispatch_action(Confirm);
    cx.run_until_parked();
    choose(4, cx);
    assert_eq!(
        test.operations(),
        [
            GitOperation::Lfs(LfsOperation::Track {
                pattern: "my files/*.bin".to_string()
            }),
            GitOperation::Lfs(LfsOperation::Untrack {
                pattern: "*.psd".to_string()
            }),
        ]
    );
}
