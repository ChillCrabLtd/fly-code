use super::*;
use fs::{FakeFs, Fs as _};
use git::status::StatusCode;
use gpui::{Modifiers, TestAppContext, VisualTestContext, px};
use notifications::status_toast::StatusToast;
use project::git_store::GitStore;
use serde_json::json;
use settings::SettingsStore;
use std::{cell::Cell, path::Path, rc::Rc, sync::Arc};
use theme::LoadThemes;
use util::path;
use workspace::MultiWorkspace;

fn init_test(cx: &mut gpui::TestAppContext) {
    zlog::init_test();

    cx.update(|cx| {
        let settings_store = SettingsStore::test(cx);
        cx.set_global(settings_store);
        theme_settings::init(LoadThemes::JustBase, cx);
        editor::init(cx);
        crate::init(cx);
    });
}

async fn setup_git_panel_with_changes(
    cx: &mut TestAppContext,
    tree: serde_json::Value,
    status_entries: &[(&str, git::status::StatusCode)],
) -> (
    Arc<FakeFs>,
    Entity<Project>,
    Entity<Workspace>,
    Entity<GitPanel>,
    VisualTestContext,
) {
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(path!("/project"), tree).await;

    if !status_entries.is_empty() {
        fs.set_status_for_repo(
            path!("/project/.git").as_ref(),
            &status_entries
                .iter()
                .map(|(path, status)| (*path, status.worktree()))
                .collect::<Vec<_>>(),
        );
    }

    let project = Project::test(fs.clone(), [Path::new(path!("/project"))], cx).await;
    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let mut cx = VisualTestContext::from_window(window_handle.into(), cx);

    cx.read(|cx| {
        project
            .read(cx)
            .worktrees(cx)
            .next()
            .unwrap()
            .read(cx)
            .as_local()
            .unwrap()
            .scan_complete()
    })
    .await;

    cx.executor().run_until_parked();

    let panel = workspace.update_in(&mut cx, GitPanel::new_test);

    (fs, project, workspace, panel, cx)
}

#[gpui::test]
async fn test_repository_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (_, _project, workspace, panel, mut cx) = setup_git_panel_with_changes(
        cx,
        json!({ ".git": {}, "tracked": "tracked\n" }),
        &[("tracked", StatusCode::Modified)],
    )
    .await;
    let cx = &mut cx;
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_panel(panel.clone(), window, cx);
    });
    let shown_page = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let view = workspace.read_with(cx, |workspace, cx| {
            workspace.active_item_as::<crate::git_graph::GitGraph>(cx)
        })?;
        let repository = panel.read_with(cx, |panel, cx| {
            panel.active_repository.as_ref().unwrap().read(cx).id
        });
        view.read_with(cx, |view, _| view.shown_page(repository))
    };
    let highlighted_page =
        |cx: &VisualTestContext| panel.read_with(cx, |panel, _| panel.highlighted_page());
    assert_eq!(shown_page(cx), None);

    cx.dispatch_action(super::ToggleFocus);
    assert_eq!(shown_page(cx), Some(Page::AllCommits));
    assert_eq!(highlighted_page(cx), Some(Page::AllCommits));
    panel.update_in(cx, |panel, window, _| {
        assert!(panel.focus_handle.is_focused(window))
    });

    for (selector, page) in [
        ("git-page-LocalChanges", Page::LocalChanges),
        ("git-page-AllCommits", Page::AllCommits),
    ] {
        let button = cx.debug_bounds(selector).expect("should be in the panel");
        let position = button.bottom_left() + gpui::point(px(100.), px(-2.));
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(shown_page(cx), Some(page));
        assert_eq!(highlighted_page(cx), Some(page));
    }

    for (selector, page) in [
        ("git-page-LocalChanges", Page::LocalChanges),
        ("git-page-AllCommits", Page::AllCommits),
    ] {
        workspace.update_in(cx, |workspace, window, cx| {
            let pane = workspace.active_pane().clone();
            pane.update(cx, |pane, cx| {
                pane.close_active_item(&Default::default(), window, cx)
            })
            .detach();
        });
        assert_eq!(shown_page(cx), None);
        assert_eq!(highlighted_page(cx), None);
        let button = cx.debug_bounds(selector).expect("should be in the panel");
        cx.simulate_click(button.center(), Modifiers::default());
        assert_eq!(shown_page(cx), Some(page));
        assert_eq!(highlighted_page(cx), Some(page));
    }

    cx.dispatch_action(FocusEditor);
    assert_eq!(shown_page(cx), Some(Page::LocalChanges));
    cx.simulate_input("Subject");
    let draft = workspace.read_with(cx, |workspace, cx| {
        let view = workspace.active_item_as::<crate::git_graph::GitGraph>(cx);
        view.expect("should be shown").read(cx).draft(cx)
    });
    assert_eq!(draft, "Subject");
}

fn register_git_commit_language(project: &Entity<Project>, cx: &mut VisualTestContext) {
    project.read_with(cx, |project, _| {
        project.languages().add(Arc::new(language::Language::new(
            language::LanguageConfig {
                name: "Git Commit".into(),
                ..Default::default()
            },
            None,
        )));
    });
}

#[gpui::test]
async fn test_git_init_ignores_single_file_worktrees(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(path!("/demo"), json!({ "plain.txt": "hello" }))
        .await;

    let project = Project::test(fs.clone(), [Path::new(path!("/demo/plain.txt"))], cx).await;
    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);
    cx.run_until_parked();

    let panel = workspace.update_in(cx, GitPanel::new_test);
    panel.update_in(cx, |panel, window, cx| panel.git_init(window, cx));
    cx.run_until_parked();

    assert!(
        cx.has_pending_prompt(),
        "git init should ask for a directory instead of running in a single-file worktree"
    );
    assert!(
        !fs.is_dir(Path::new(path!("/demo/plain.txt/.git"))).await,
        "git init should not run inside a single-file worktree"
    );
}

#[gpui::test]
async fn test_amend_commit_message_handling(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        "/root",
        json!({
            "project": {
                ".git": {},
                "src": {
                    "main.rs": "fn main() {}"
                }
            }
        }),
    )
    .await;

    fs.set_status_for_repo(
        Path::new(path!("/root/project/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );

    let project = Project::test(fs.clone(), [Path::new(path!("/root/project"))], cx).await;
    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);

    let panel = workspace.update_in(cx, GitPanel::new_test);

    panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "Initial commit message")], None, cx);
        });

        panel.set_amend_pending(true, cx);
        assert!(panel.original_commit_message.is_some());

        panel.set_amend_pending(false, cx);
        let current_message = panel.commit_message.read(cx).text();
        assert_eq!(current_message, "Initial commit message");
        assert!(panel.original_commit_message.is_none());
    });

    panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "")], None, cx);
        });

        panel.set_amend_pending(true, cx);
        assert!(panel.original_commit_message.is_none());

        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "Previous commit message")], None, cx);
        });

        panel.set_amend_pending(false, cx);
        let current_message = panel.commit_message.read(cx).text();
        assert_eq!(current_message, "");
    });
}

#[gpui::test]
async fn test_commit_message_restored_after_reconnect(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        "/root",
        json!({
            "project-a": {
                ".git": {},
                "src": {
                    "main.rs": "fn main() {}"
                }
            },
            "project-b": {
                ".git": {},
                "src": {
                    "main.rs": "fn main() {}"
                }
            }
        }),
    )
    .await;

    fs.set_status_for_repo(
        Path::new(path!("/root/project-a/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );
    fs.set_status_for_repo(
        Path::new(path!("/root/project-b/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );

    let project = Project::test(
        fs.clone(),
        [
            Path::new(path!("/root/project-a")),
            Path::new(path!("/root/project-b")),
        ],
        cx,
    )
    .await;
    let (repository_a, repository_b) = project.read_with(cx, |project, cx| {
        let git_store = project.git_store().clone();
        let mut repository_a = None;
        let mut repository_b = None;
        for repository in git_store.read(cx).repositories().values() {
            let work_directory_abs_path = &repository.read(cx).work_directory_abs_path;
            if work_directory_abs_path.as_ref() == Path::new(path!("/root/project-a")) {
                repository_a = Some(repository.clone());
            } else if work_directory_abs_path.as_ref() == Path::new(path!("/root/project-b")) {
                repository_b = Some(repository.clone());
            }
        }
        (
            repository_a.expect("should have repository for project-a"),
            repository_b.expect("should have repository for project-b"),
        )
    });
    repository_a.update(cx, |repository, cx| repository.set_as_active_repository(cx));

    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);

    register_git_commit_language(&project, cx);
    let panel = workspace.update_in(cx, GitPanel::new_test);
    cx.run_until_parked();

    let message_a = "Restore repository A message";
    panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, message_a)], None, cx);
        });
    });

    repository_b.update(cx, |repository, cx| repository.set_as_active_repository(cx));
    cx.run_until_parked();

    let message_b = "Restore repository B message";
    let serialized_panel = panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, message_b)], None, cx);
        });

        SerializedGitPanel {
            signoff_enabled: false,
            commit_messages: panel.serialized_commit_messages(cx),
        }
    });

    for repository in [&repository_a, &repository_b] {
        let buffer = repository.read_with(cx, |repository, _| {
            repository
                .commit_message_buffer()
                .expect("repository commit message buffer should be open")
                .clone()
        });
        buffer.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "")], None, cx);
        });
    }

    let restored_panel = workspace.update_in(cx, |workspace, window, cx| {
        GitPanel::new(workspace, Some(serialized_panel), window, cx)
    });
    cx.run_until_parked();

    restored_panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.commit_message.read(cx).text(), message_b);
    });

    repository_a.update(cx, |repository, cx| repository.set_as_active_repository(cx));
    cx.run_until_parked();

    restored_panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.commit_message.read(cx).text(), message_a);
    });

    restored_panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "")], None, cx);
        });
    });

    let mismatched_serialized_panel = SerializedGitPanel {
        signoff_enabled: false,
        commit_messages: BTreeMap::from_iter([(
            path!("/root/other-project").to_string(),
            SerializedCommitMessage {
                message: Some(message_a.to_string()),
                original_message: None,
                ..Default::default()
            },
        )]),
    };
    let mismatched_panel = workspace.update_in(cx, |workspace, window, cx| {
        GitPanel::new(workspace, Some(mismatched_serialized_panel), window, cx)
    });
    cx.run_until_parked();

    mismatched_panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.commit_message.read(cx).text(), "");
    });
}

#[gpui::test]
async fn test_commit_template_applied_fresh_after_template_file_change(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        "/root",
        json!({
            "project": {
                ".git": {},
                "src": { "main.rs": "fn main() {}" }
            }
        }),
    )
    .await;
    fs.set_status_for_repo(
        Path::new(path!("/root/project/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );
    fs.with_git_state(Path::new(path!("/root/project/.git")), false, |state| {
        state.commit_template = Some(GitCommitTemplate {
            template: "Template1\n".to_string(),
        })
    })
    .unwrap();

    let project = Project::test(fs.clone(), [Path::new(path!("/root/project"))], cx).await;
    let repository = project.read_with(cx, |project, cx| {
        project
            .git_store()
            .read(cx)
            .repositories()
            .values()
            .next()
            .unwrap()
            .clone()
    });
    repository.update(cx, |repository, cx| repository.set_as_active_repository(cx));

    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);
    register_git_commit_language(&project, cx);

    let panel = workspace.update_in(cx, GitPanel::new_test);
    cx.run_until_parked();

    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.commit_message.read(cx).text(),
            "Template1\n",
            "template should be applied initially"
        );
    });

    fs.with_git_state(Path::new(path!("/root/project/.git")), false, |state| {
        state.commit_template = Some(GitCommitTemplate {
            template: "Template2\n".to_string(),
        })
    })
    .unwrap();
    let serialized_panel = panel.update(cx, |panel, cx| SerializedGitPanel {
        signoff_enabled: false,
        commit_messages: panel.serialized_commit_messages(cx),
    });
    let buffer = repository.read_with(cx, |repository, _| {
        repository.commit_message_buffer().unwrap().clone()
    });
    buffer.update(cx, |buffer, cx| {
        let start = buffer.anchor_before(0);
        let end = buffer.anchor_after(buffer.len());
        buffer.edit([(start..end, "")], None, cx);
    });

    let restored_panel = workspace.update_in(cx, |workspace, window, cx| {
        GitPanel::new(workspace, Some(serialized_panel), window, cx)
    });
    cx.run_until_parked();

    restored_panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.commit_message.read(cx).text(),
            "Template2\n",
            "updated commit template should be re-applied across restarts"
        );
    });
}

#[gpui::test]
async fn test_user_draft_preserved_when_template_changes(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        "/root",
        json!({
            "project": {
                ".git": {},
                "src": { "main.rs": "fn main() {}" }
            }
        }),
    )
    .await;
    fs.set_status_for_repo(
        Path::new(path!("/root/project/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );
    fs.with_git_state(Path::new(path!("/root/project/.git")), false, |state| {
        state.commit_template = Some(GitCommitTemplate {
            template: "Template1\n".to_string(),
        })
    })
    .unwrap();

    let project = Project::test(fs.clone(), [Path::new(path!("/root/project"))], cx).await;
    let repository = project.read_with(cx, |project, cx| {
        project
            .git_store()
            .read(cx)
            .repositories()
            .values()
            .next()
            .unwrap()
            .clone()
    });
    repository.update(cx, |repository, cx| repository.set_as_active_repository(cx));

    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);
    register_git_commit_language(&project, cx);

    let panel = workspace.update_in(cx, GitPanel::new_test);
    cx.run_until_parked();

    let user_message = "fix: my actual commit\n";
    panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, user_message)], None, cx);
        });
    });

    fs.with_git_state(Path::new(path!("/root/project/.git")), false, |state| {
        state.commit_template = Some(GitCommitTemplate {
            template: "Template2\n".to_string(),
        })
    })
    .unwrap();
    let serialized_panel = panel.update(cx, |panel, cx| SerializedGitPanel {
        signoff_enabled: false,
        commit_messages: panel.serialized_commit_messages(cx),
    });

    let buffer = repository.read_with(cx, |repository, _| {
        repository.commit_message_buffer().unwrap().clone()
    });
    buffer.update(cx, |buffer, cx| {
        let start = buffer.anchor_before(0);
        let end = buffer.anchor_after(buffer.len());
        buffer.edit([(start..end, "")], None, cx);
    });

    let restored_panel = workspace.update_in(cx, |workspace, window, cx| {
        GitPanel::new(workspace, Some(serialized_panel), window, cx)
    });
    cx.run_until_parked();

    restored_panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.commit_message.read(cx).text(),
            user_message,
            "user-typed draft must be restored verbatim, never overwritten by a later template"
        );
    });
}

#[gpui::test]
async fn test_pending_commit_state_is_per_repository(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        "/root",
        json!({
            "project-a": {
                ".git": {},
                "src": {
                    "main.rs": "fn main() {}"
                }
            },
            "project-b": {
                ".git": {},
                "src": {
                    "main.rs": "fn main() {}"
                }
            }
        }),
    )
    .await;

    fs.set_status_for_repo(
        Path::new(path!("/root/project-a/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );
    fs.set_status_for_repo(
        Path::new(path!("/root/project-b/.git")),
        &[("src/main.rs", StatusCode::Modified.worktree())],
    );

    let project = Project::test(
        fs.clone(),
        [
            Path::new(path!("/root/project-a")),
            Path::new(path!("/root/project-b")),
        ],
        cx,
    )
    .await;
    let (repository_a, repository_b) = project.read_with(cx, |project, cx| {
        let git_store = project.git_store().clone();
        let mut repository_a = None;
        let mut repository_b = None;
        for repository in git_store.read(cx).repositories().values() {
            let work_directory_abs_path = &repository.read(cx).work_directory_abs_path;
            if work_directory_abs_path.as_ref() == Path::new(path!("/root/project-a")) {
                repository_a = Some(repository.clone());
            } else if work_directory_abs_path.as_ref() == Path::new(path!("/root/project-b")) {
                repository_b = Some(repository.clone());
            }
        }
        (
            repository_a.expect("should have repository for project-a"),
            repository_b.expect("should have repository for project-b"),
        )
    });
    repository_a.update(cx, |repository, cx| repository.set_as_active_repository(cx));

    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);

    register_git_commit_language(&project, cx);
    let panel = workspace.update_in(cx, GitPanel::new_test);
    cx.run_until_parked();

    panel.update(cx, |panel, cx| {
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "Draft for A")], None, cx);
        });
        panel.set_amend_pending(true, cx);
        panel.commit_message.update(cx, |buffer, cx| {
            let start = buffer.anchor_before(0);
            let end = buffer.anchor_after(buffer.len());
            buffer.edit([(start..end, "Amended message")], None, cx);
        });
        assert!(panel.amend_pending());
        panel.set_skip_hooks_enabled(true, cx);
        assert!(panel.skip_hooks_enabled());
    });

    repository_b.update(cx, |repository, cx| repository.set_as_active_repository(cx));
    cx.run_until_parked();

    panel.update(cx, |panel, cx| {
        assert!(!panel.amend_pending());
        assert!(!panel.skip_hooks_enabled());
        let serialized = panel.serialized_commit_messages(cx);
        assert!(serialized.values().all(|message| !message.amend_pending));
    });

    let buffer_a = repository_a.read_with(cx, |repository, _| {
        repository
            .commit_message_buffer()
            .expect("repository commit message buffer should be open")
            .clone()
    });
    buffer_a.read_with(cx, |buffer, _| {
        assert_eq!(buffer.text(), "Draft for A");
    });
}

#[gpui::test]
async fn test_remote_operation_serialization(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(
        path!("/project"),
        json!({
            ".git": {},
        }),
    )
    .await;

    let project = Project::test(fs.clone(), [Path::new(path!("/project"))], cx).await;
    let window_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    let cx = &mut VisualTestContext::from_window(window_handle.into(), cx);
    let panel = workspace.update_in(cx, GitPanel::new_test);

    panel.update(cx, |panel, cx| {
        assert!(panel.start_remote_operation(RemoteOperationKind::Fetch, cx));
        assert!(matches!(
            panel.pending_remote_operation,
            Some(RemoteOperationKind::Fetch)
        ));

        assert!(!panel.start_remote_operation(RemoteOperationKind::Push, cx));

        panel.clear_remote_operation(cx);
        assert!(panel.pending_remote_operation.is_none());
        assert!(panel.start_remote_operation(RemoteOperationKind::Pull, cx));
    });
}

#[test]
fn test_git_output_handler_strips_ansi_codes() {
    let cases = [
        ("no escape codes here\n", "no escape codes here\n"),
        ("\x1b[31mhello\x1b[0m", "hello"),
        ("\x1b[1;32mfoo\x1b[0m bar", "foo bar"),
        ("progress 10%\rprogress 100%\n", "progress 100%\n"),
    ];

    for (input, expected) in cases {
        assert_eq!(terminal::strip_ansi_text(input.as_bytes()), expected);
    }
}

#[test]
fn test_commit_title_exceeds_limit() {
    let within_ascii = "abcde";
    let exceeds_ascii = "abcdef";
    assert!(!commit_title_exceeds_limit(within_ascii, 5));
    assert!(commit_title_exceeds_limit(exceeds_ascii, 5));

    let within_japanese = "あいうえお";
    let exceeds_japanese = "あいうえおか";
    assert!(!commit_title_exceeds_limit(within_japanese, 5));
    assert!(commit_title_exceeds_limit(exceeds_japanese, 5));

    let within_mixed = "abcあ";
    let exceeds_mixed = "abcああ";
    assert!(!commit_title_exceeds_limit(within_mixed, 4));
    assert!(commit_title_exceeds_limit(exceeds_mixed, 4));

    let within_emoji = "🚀";
    let exceeds_emoji = "🚀🚀";
    assert!(!commit_title_exceeds_limit(within_emoji, 1));
    assert!(commit_title_exceeds_limit(exceeds_emoji, 1));

    assert!(!commit_title_exceeds_limit(
        "anything goes when disabled",
        0
    ));
    assert!(!commit_title_exceeds_limit("", 0));

    assert!(!commit_title_exceeds_limit("", 72));
}

#[gpui::test]
async fn test_closing_window_releases_project(cx: &mut TestAppContext) {
    init_test(cx);
    let (_, project, workspace, panel, mut cx) = setup_git_panel_with_changes(
        cx,
        json!({".git": {}, "first": "modified\n"}),
        &[("first", StatusCode::Modified)],
    )
    .await;
    let cx = &mut cx;
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_panel(panel.clone(), window, cx);
        workspace.focus_panel::<GitPanel>(window, cx);
    });
    cx.run_until_parked();
    let weak_project = project.downgrade();
    drop((project, workspace, panel));
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(weak_project.upgrade().is_none());
}

#[gpui::test]
async fn test_toggle_without_repository(cx: &mut TestAppContext) {
    init_test(cx);

    let (_, _project, workspace, panel, mut cx) =
        setup_git_panel_with_changes(cx, json!({ "file": "" }), &[]).await;
    workspace.update_in(&mut cx, |workspace, window, cx| {
        workspace.add_panel(panel.clone(), window, cx);
    });

    cx.dispatch_action(super::Toggle);
    cx.run_until_parked();
    panel.update_in(&mut cx, |panel, window, _| {
        assert!(panel.active_repository.is_none());
        assert!(panel.focus_handle.is_focused(window));
    });
    let left_dock = workspace.read_with(&cx, |workspace, _| workspace.left_dock().clone());
    assert!(left_dock.read_with(&cx, |dock, _| dock.is_open()));

    cx.dispatch_action(super::Toggle);
    cx.run_until_parked();
    assert!(!left_dock.read_with(&cx, |dock, _| dock.is_open()));
}

#[gpui::test]
async fn test_repository_open_error_is_not_reported_as_unsafe_repository(cx: &mut TestAppContext) {
    init_test(cx);
    let (_, _, _, panel, cx) = setup_git_panel_with_changes(
        cx,
        json!({
            ".git": "gitdir: ./missing\n",
            "file.txt": "content",
        }),
        &[],
    )
    .await;
    cx.run_until_parked();

    panel.read_with(&cx, |panel, _| {
        assert_eq!(
            panel.git_access,
            Some(Err(SharedString::from(format!(
                "opening repository at {:?}: pointed-to git dir {:?} not found",
                Path::new(path!("/project/.git")),
                Path::new(path!("/project/missing")),
            )))),
        );
    });
}

#[gpui::test]
async fn test_dubious_ownership_and_failed_trust_directory(cx: &mut TestAppContext) {
    init_test(cx);
    let (fs, _, _, panel, mut cx) = setup_git_panel_with_changes(
        cx,
        json!({
            ".git": {},
            "file.txt": "content",
        }),
        &[],
    )
    .await;
    cx.run_until_parked();
    panel.read_with(&cx, |panel, _| {
        assert_eq!(panel.git_access, Some(Ok(GitAccess::Yes)));
    });

    fs.with_git_state(Path::new(path!("/project/.git")), false, |state| {
        state.access = GitAccess::No;
    })
    .unwrap();
    cx.update(|_, cx| GitStore::rescan_after_global_config_write(cx));
    cx.run_until_parked();
    panel.read_with(&cx, |panel, _| {
        assert_eq!(panel.git_access, Some(Ok(GitAccess::No)));
    });

    let created_toasts = Rc::new(Cell::new(0));
    let _toast_subscription = cx.update(|_, cx| {
        let created_toasts = created_toasts.clone();
        cx.observe_new::<StatusToast>(move |_, _, _| {
            created_toasts.set(created_toasts.get() + 1);
        })
    });
    panel.update_in(&mut cx, |panel, window, cx| {
        panel.add_safe_directory(window, cx)
    });
    cx.run_until_parked();
    assert_eq!(created_toasts.get(), 1);
}
