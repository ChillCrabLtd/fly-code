use super::{
    commit_form::{join_message, split_message},
    *,
};
use crate::git_panel::GitPanel;
use fs::FakeFs;
use git::status::{UnmergedStatus, UnmergedStatusCode};
use gpui::{TestAppContext, VisualTestContext, point, size};
use language::{Buffer, Language, LanguageConfig};
use project::Project;
use serde_json::json;
use settings::SettingsStore;
use std::{path::Path, sync::Arc};
use workspace::MultiWorkspace;

const GIT_DIR: &str = "/project/.git";

struct TestView {
    fs: Arc<FakeFs>,
    git: GitContext,
    view: Entity<LocalChangesView>,
}

impl TestView {
    /// Opens a repository in which `both.txt` is staged and has changed again since, `dir/x.txt`
    /// and `dir/y.txt` are not staged, `new.txt` is untracked and `staged.txt` is staged.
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
        fs.insert_tree(
            "/project",
            json!({
                ".git": {},
                "both.txt": "3",
                "dir": {"x.txt": "2", "y.txt": "2"},
                "new.txt": "1",
                "staged.txt": "2",
            }),
        )
        .await;
        let contents = |both: &str, staged: &str| {
            [
                ("both.txt", both.to_string()),
                ("dir/x.txt", "1".to_string()),
                ("dir/y.txt", "1".to_string()),
                ("staged.txt", staged.to_string()),
            ]
        };
        fs.set_head_for_repo(Path::new(GIT_DIR), &contents("1", "1"), "a".repeat(40));
        fs.set_index_for_repo(Path::new(GIT_DIR), &contents("2", "2"));
        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        project.read_with(cx, |project, _| {
            project.languages().add(Arc::new(Language::new(
                LanguageConfig {
                    name: "Git Commit".into(),
                    ..Default::default()
                },
                None,
            )));
        });
        cx.run_until_parked();

        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let (git, view) = workspace.update_in(cx, |workspace, window, cx| {
            let project = workspace.project().read(cx);
            let repository = project.active_repository(cx).expect("should be active");
            let git = GitContext {
                repository: repository.downgrade(),
                workspace: cx.weak_entity(),
            };
            let view = cx.new(|cx| LocalChangesView::new(git.clone(), window, cx));
            (git, view)
        });
        cx.run_until_parked();
        let this = Self { fs, git, view };
        this.draw(cx);
        (this, cx)
    }

    fn draw(&self, cx: &mut VisualTestContext) {
        let view = self.view.clone();
        cx.draw(
            point(px(0.), px(0.)),
            size(px(1000.), px(800.)),
            move |_, _| view.into_any_element(),
        );
    }

    /// Puts the view into the window, which it needs to get events.
    fn show_in_window(&self, cx: &mut VisualTestContext) {
        let workspace = self.git.workspace.upgrade().expect("should be open");
        workspace.update_in(cx, |workspace, window, cx| {
            let view = self.view.clone();
            workspace.toggle_modal(window, cx, |_, _| TestModal(view));
        });
        cx.run_until_parked();
        cx.update(|window, cx| self.view.focus_handle(cx).focus(window, cx));
        cx.run_until_parked();
    }

    /// Lists the files of a list in the order they are shown. Selected ones have a star.
    fn files(&self, side: Side, cx: &VisualTestContext) -> Vec<String> {
        self.view.read_with(cx, |view, _| {
            let list = view.list(side);
            let rows = list.rows.iter().filter_map(|row| match row {
                FileTreeRow::File { index, .. } => {
                    let path = &list.files[*index].repo_path;
                    let mark = if list.is_selected(path) { "*" } else { "" };
                    Some(format!("{mark}{}", path.as_unix_str()))
                }
                FileTreeRow::Directory { .. } => None,
            });
            rows.collect()
        })
    }

    fn click(&self, side: Side, path: &str, modifiers: Modifiers, cx: &mut VisualTestContext) {
        self.click_times(side, path, modifiers, 1, cx);
    }

    fn click_times(
        &self,
        side: Side,
        path: &str,
        modifiers: Modifiers,
        count: usize,
        cx: &mut VisualTestContext,
    ) {
        let path = RepoPath::new(path).expect("should be valid");
        self.view.update_in(cx, |view, window, cx| {
            view.click_file(side, path, modifiers, count, window, cx)
        });
        cx.run_until_parked();
    }

    fn move_selection(&self, cx: &mut VisualTestContext) {
        self.view
            .update_in(cx, |view, window, cx| view.move_selection(window, cx));
        cx.run_until_parked();
    }

    fn discard_selection(&self, answer: &str, cx: &mut VisualTestContext) {
        self.view.update_in(cx, |view, window, cx| {
            let side = view.active_side;
            let files = view.list(side).selected_files();
            view.discard(side, files, window, cx);
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
    }

    fn form(&self, cx: &VisualTestContext) -> Entity<CommitForm> {
        self.view.read_with(cx, |view, _| view.commit_form.clone())
    }

    /// The buffer that the Git panel edits.
    fn message(&self, cx: &VisualTestContext) -> Entity<Buffer> {
        let repository = self.git.repository.upgrade().expect("should be open");
        repository.read_with(cx, |repository, _| {
            let buffer = repository.commit_message_buffer();
            buffer.expect("the message should be loaded").clone()
        })
    }

    fn set_message(&self, message: &str, cx: &mut VisualTestContext) {
        self.message(cx).update(cx, |buffer, cx| {
            buffer.set_text(message, cx);
        });
        cx.run_until_parked();
    }

    fn message_text(&self, cx: &VisualTestContext) -> String {
        self.message(cx).read_with(cx, |buffer, _| buffer.text())
    }

    fn subject_and_description(&self, cx: &VisualTestContext) -> (String, String) {
        self.form(cx).read_with(cx, |form, cx| {
            let text = |editor: &Entity<Editor>| editor.read(cx).text(cx);
            (text(&form.subject), text(&form.description))
        })
    }

    fn commit(&self, cx: &mut VisualTestContext) {
        self.form(cx)
            .update_in(cx, |form, window, cx| form.commit(false, window, cx));
        cx.run_until_parked();
    }

    fn set_amending(&self, is_amending: bool, cx: &mut VisualTestContext) {
        self.form(cx).update_in(cx, |form, window, cx| {
            form.set_amending(is_amending, window, cx)
        });
        cx.run_until_parked();
    }

    fn commit_count(&self) -> usize {
        self.fs
            .with_git_state(Path::new(GIT_DIR), false, |state| {
                state.commit_history.len()
            })
            .expect("the repository should exist")
    }

    fn obstacle(&self, cx: &VisualTestContext) -> Option<&'static str> {
        self.form(cx).read_with(cx, |form, cx| form.obstacle(cx))
    }
}

#[gpui::test]
async fn test_staging_moves_files_and_selection(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/x.txt", "dir/y.txt", "both.txt", "new.txt"]
    );
    assert_eq!(test.files(Side::Staged, cx), ["both.txt", "staged.txt"]);

    test.view
        .update_in(cx, |view, window, cx| view.move_selection(window, cx));
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/y.txt", "both.txt", "new.txt"]
    );
    cx.run_until_parked();
    assert_eq!(
        test.files(Side::Staged, cx),
        ["dir/x.txt", "both.txt", "staged.txt"]
    );

    test.click(Side::Unstaged, "both.txt", Modifiers::none(), cx);
    test.move_selection(cx);
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/y.txt", "*new.txt"]);
    assert_eq!(
        test.files(Side::Staged, cx),
        ["dir/x.txt", "both.txt", "staged.txt"]
    );

    test.move_selection(cx);
    assert_eq!(test.files(Side::Unstaged, cx), ["*dir/y.txt"]);

    test.click(Side::Staged, "staged.txt", Modifiers::none(), cx);
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/y.txt"]);
    test.click_times(Side::Staged, "staged.txt", Modifiers::none(), 2, cx);
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/y.txt", "staged.txt"]);
    assert_eq!(
        test.files(Side::Staged, cx),
        ["dir/x.txt", "both.txt", "*new.txt"]
    );
    test.draw(cx);
}

#[gpui::test]
async fn test_selection_and_filter(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.click(Side::Unstaged, "both.txt", Modifiers::shift(), cx);
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/x.txt", "*dir/y.txt", "*both.txt", "new.txt"]
    );
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    test.click(Side::Unstaged, "dir/y.txt", secondary, cx);
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/x.txt", "dir/y.txt", "*both.txt", "new.txt"]
    );

    test.view.update_in(cx, |view, window, cx| {
        view.click_directory(Side::Unstaged, &"dir".into(), 1, window, cx);
    });
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/x.txt", "*dir/y.txt", "both.txt", "new.txt"]
    );
    test.view.update_in(cx, |view, window, cx| {
        view.move_cursor(true, false, window, cx);
        view.toggle_tree(cx);
    });
    test.draw(cx);

    let filter = test.view.read_with(cx, |view, _| view.filter.clone());
    filter.update_in(cx, |filter, window, cx| filter.set_text("NEW", window, cx));
    cx.run_until_parked();
    assert_eq!(test.files(Side::Unstaged, cx), ["*new.txt"]);
    assert!(test.files(Side::Staged, cx).is_empty());

    test.view.update_in(cx, |view, window, cx| {
        view.move_all(Side::Unstaged, window, cx)
    });
    cx.run_until_parked();
    filter.update_in(cx, |filter, window, cx| filter.set_text("", window, cx));
    cx.run_until_parked();
    assert_eq!(
        test.files(Side::Staged, cx),
        ["both.txt", "new.txt", "staged.txt"]
    );
}

#[gpui::test]
async fn test_keys(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.show_in_window(cx);
    cx.dispatch_action(menu::SelectNext);
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["dir/x.txt", "*dir/y.txt", "both.txt", "new.txt"]
    );
    cx.simulate_keystrokes("shift-down");
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["dir/x.txt", "*dir/y.txt", "*both.txt", "new.txt"]
    );
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/x.txt", "*new.txt"]);
    cx.dispatch_action(menu::Confirm);
    cx.run_until_parked();
    assert_eq!(test.files(Side::Unstaged, cx), ["*dir/x.txt"]);
}

#[gpui::test]
async fn test_default_keymap(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    cx.update(|_, cx| {
        let bindings = settings::KeymapFile::load_asset_allow_partial_failure(
            settings::DEFAULT_KEYMAP_PATH,
            cx,
        );
        cx.bind_keys(bindings.expect("the keymap should load"));
    });
    test.show_in_window(cx);

    cx.simulate_keystrokes("down space");
    cx.run_until_parked();
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["dir/x.txt", "*both.txt", "new.txt"]
    );
    let subject = test.form(cx).read_with(cx, |form, _| form.subject.clone());
    cx.update(|window, cx| subject.focus_handle(cx).focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("a enter b enter c");
    assert_eq!(test.message_text(cx), "a\n\nb\nc");

    cx.simulate_keystrokes("tab");
    assert!(cx.update(|window, cx| test.view.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/x.txt", "*new.txt"]);

    cx.update(|window, cx| subject.focus_handle(cx).focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(test.commit_count(), 1);
    assert_eq!(test.message_text(cx), "");
}

#[gpui::test]
async fn test_context_menu(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.show_in_window(cx);
    test.click(Side::Unstaged, "new.txt", Modifiers::none(), cx);
    test.view.update_in(cx, |view, window, cx| {
        view.deploy_context_menu(point(px(10.), px(10.)), window, cx)
    });
    cx.run_until_parked();
    let menu = test.view.read_with(cx, |view, _| {
        let (menu, ..) = view.context_menu.as_ref().expect("should be open");
        menu.clone()
    });
    menu.update_in(cx, |menu, window, cx| {
        menu.select_last(window, cx);
        menu.confirm(&menu::Confirm, window, cx);
    });
    cx.run_until_parked();
    let ignored = test.fs.read_file_sync("/project/.gitignore");
    let ignored = String::from_utf8(ignored.expect("should exist")).expect("should be text");
    assert!(ignored.contains("new.txt"), "{ignored}");
}

struct TestModal(Entity<LocalChangesView>);

impl gpui::EventEmitter<DismissEvent> for TestModal {}
impl workspace::ModalView for TestModal {}

impl Focusable for TestModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.focus_handle(cx)
    }
}

impl Render for TestModal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(800.)).h(px(600.)).child(self.0.clone())
    }
}

#[gpui::test]
async fn test_dividers(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.show_in_window(cx);
    let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
        let bounds = cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("{selector} should be shown"))
    };
    let footer = bounds("commit-footer", cx);
    let description = bounds("commit-description", cx);
    let columns = bounds("divider-Columns", cx);
    assert_eq!(footer.bottom(), columns.bottom());
    assert_eq!(description.bottom(), footer.top());
    assert!(description.size.height > px(40.), "{description:?}");

    for (selector, offset) in [
        ("divider-Columns", point(px(80.), px(0.))),
        ("divider-Lists", point(px(0.), px(60.))),
        ("divider-Commit", point(px(0.), px(-60.))),
    ] {
        let before = bounds(selector, cx);
        let start = before.center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        for part in [0.5, 1.] {
            let position = start + offset * part;
            cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
        }
        cx.simulate_mouse_up(start + offset, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let moved = bounds(selector, cx).center() - start;
        let is_close = |a: Pixels, b: Pixels| (a - b).abs() < px(3.);
        assert!(
            is_close(moved.x, offset.x) && is_close(moved.y, offset.y),
            "{selector} moved by {moved:?}"
        );
    }
}

#[gpui::test]
async fn test_conflicts(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let status = UnmergedStatus {
        first_head: UnmergedStatusCode::Updated,
        second_head: UnmergedStatusCode::Updated,
    };
    let path = RepoPath::new("both.txt").expect("should be valid");
    test.fs
        .set_unmerged_paths_for_repo(Path::new(GIT_DIR), &[(path, status)]);
    cx.run_until_parked();
    test.draw(cx);
    assert_eq!(test.files(Side::Staged, cx), ["staged.txt"]);
    test.set_message("Merge", cx);
    assert_eq!(
        test.obstacle(cx),
        Some("Resolve the conflicts and stage them first")
    );

    test.view.update_in(cx, |view, window, cx| {
        view.move_all(Side::Unstaged, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(test.files(Side::Unstaged, cx), ["*both.txt"]);
}

#[gpui::test]
async fn test_discard(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.click(Side::Unstaged, "both.txt", Modifiers::none(), cx);
    test.discard_selection("Cancel", cx);
    assert_eq!(test.files(Side::Unstaged, cx).len(), 4);

    test.discard_selection("Discard", cx);
    let read = |path: &str| {
        let content = test.fs.read_file_sync(path).ok()?;
        String::from_utf8(content).ok()
    };
    assert_eq!(read("/project/both.txt").as_deref(), Some("2"));
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["dir/x.txt", "dir/y.txt", "*new.txt"]
    );
    assert_eq!(test.files(Side::Staged, cx), ["both.txt", "staged.txt"]);

    test.discard_selection("Discard", cx);
    assert_eq!(read("/project/new.txt"), None);
    assert_eq!(test.files(Side::Unstaged, cx), ["dir/x.txt", "*dir/y.txt"]);

    test.click(Side::Staged, "both.txt", Modifiers::none(), cx);
    test.discard_selection("Discard", cx);
    assert_eq!(read("/project/both.txt").as_deref(), Some("1"));
    assert_eq!(test.files(Side::Staged, cx), ["*staged.txt"]);
}

#[test]
fn test_split_and_join_message() {
    for (message, subject, description) in [
        ("", "", ""),
        ("subject", "subject", ""),
        ("subject\n", "subject", ""),
        ("subject\n\nbody\n\nmore\n", "subject", "body\n\nmore\n"),
        ("subject\nbody", "subject", "body"),
        ("\n\nbody", "", "body"),
    ] {
        assert_eq!(split_message(message), (subject, description));
        let joined = join_message(subject, description);
        assert_eq!(split_message(&joined), (subject, description));
    }
}

#[gpui::test]
async fn test_message_is_shared(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Subject\nBody", cx);
    assert_eq!(
        test.subject_and_description(cx),
        ("Subject".into(), "Body".into())
    );
    assert_eq!(test.message_text(cx), "Subject\nBody");

    let form = test.form(cx);
    form.update_in(cx, |form, window, cx| {
        form.subject
            .update(cx, |editor, cx| editor.set_text("Other", window, cx));
    });
    cx.run_until_parked();
    assert_eq!(test.message_text(cx), "Other\n\nBody");
    form.update_in(cx, |form, window, cx| {
        form.description
            .update(cx, |editor, cx| editor.set_text("", window, cx));
    });
    cx.run_until_parked();
    assert_eq!(test.message_text(cx), "Other");
}

#[gpui::test]
async fn test_commit(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    assert_eq!(test.obstacle(cx), Some("Write a subject first"));
    test.commit(cx);
    assert_eq!(test.commit_count(), 0);

    test.set_message("Subject\nBody\n", cx);
    let message = test
        .form(cx)
        .read_with(cx, |form, cx| form.commit_message(cx));
    assert_eq!(message, "Subject\n\nBody");
    test.commit(cx);
    assert_eq!(test.commit_count(), 1);
    assert_eq!(test.message_text(cx), "");
    assert_eq!(
        test.subject_and_description(cx),
        (String::new(), String::new())
    );
    assert!(test.files(Side::Staged, cx).is_empty());

    test.set_message("Subject", cx);
    assert_eq!(test.obstacle(cx), Some("Nothing is staged"));
}

#[gpui::test]
async fn test_amend(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Draft\n\nBody", cx);
    test.set_amending(true, cx);
    assert_eq!(test.message_text(cx), "initial commit");
    test.set_amending(false, cx);
    assert_eq!(test.message_text(cx), "Draft\n\nBody");

    test.set_amending(true, cx);
    test.commit(cx);
    assert_eq!(test.commit_count(), 1);
    assert_eq!(test.message_text(cx), "Draft\n\nBody");
    assert!(!test.form(cx).read_with(cx, |form, cx| form.is_amending(cx)));
}

#[gpui::test]
async fn test_git_panel_agrees(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let workspace = test.git.workspace.upgrade().expect("should be open");
    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = GitPanel::new_test(workspace, window, cx);
        workspace.add_panel(panel.clone(), window, cx);
        panel
    });
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();

    test.set_message("Draft", cx);
    test.set_amending(true, cx);
    assert!(panel.read_with(cx, |panel, _| panel.amend_pending()));
    assert_eq!(test.message_text(cx), "initial commit");
    assert_eq!(test.obstacle(cx), None);
    test.commit(cx);
    assert_eq!(test.commit_count(), 1);
    assert!(!panel.read_with(cx, |panel, _| panel.amend_pending()));
    assert_eq!(test.message_text(cx), "Draft");
    assert_eq!(
        test.subject_and_description(cx),
        ("Draft".into(), String::new())
    );
}

#[gpui::test]
async fn test_no_changes(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let clean = [
        ("both.txt", "3".to_string()),
        ("dir/x.txt", "2".to_string()),
        ("dir/y.txt", "2".to_string()),
        ("new.txt", "1".to_string()),
        ("staged.txt", "2".to_string()),
    ];
    test.fs
        .set_head_and_index_for_repo(Path::new(GIT_DIR), &clean);
    cx.run_until_parked();
    assert!(!test.view.read_with(cx, |view, _| view.has_changes));
    test.draw(cx);
    test.set_amending(true, cx);
    assert_eq!(test.obstacle(cx), None);
}

#[gpui::test]
async fn test_discard_of_file_that_is_no_longer_tracked(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let index = ["dir/x.txt", "dir/y.txt"].map(|path| (path, "1".to_string()));
    test.fs.set_index_for_repo(Path::new(GIT_DIR), &index);
    cx.run_until_parked();
    let read = |path: &str| {
        let content = test.fs.read_file_sync(path).ok()?;
        String::from_utf8(content).ok()
    };

    test.click(Side::Staged, "staged.txt", Modifiers::none(), cx);
    test.discard_selection("Discard", cx);
    assert_eq!(read("/project/staged.txt").as_deref(), Some("1"));

    test.click(Side::Unstaged, "both.txt", Modifiers::none(), cx);
    test.discard_selection("Discard", cx);
    assert_eq!(read("/project/both.txt"), None);
    assert!(!cx.has_pending_prompt());
}

#[gpui::test]
async fn test_discard_of_conflicts(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let status = UnmergedStatus {
        first_head: UnmergedStatusCode::Deleted,
        second_head: UnmergedStatusCode::Updated,
    };
    let path = RepoPath::new("new.txt").expect("should be valid");
    test.fs
        .set_unmerged_paths_for_repo(Path::new(GIT_DIR), &[(path, status)]);
    cx.run_until_parked();
    test.click(Side::Unstaged, "new.txt", Modifiers::none(), cx);
    test.view.update_in(cx, |view, window, cx| {
        let files = view.unstaged.selected_files();
        view.discard(Side::Unstaged, files, window, cx);
    });
    let (_, detail) = cx.pending_prompt().expect("should ask");
    assert!(detail.contains("conflict"), "{detail}");
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert!(test.fs.read_file_sync("/project/new.txt").is_err());
}

#[gpui::test]
async fn test_collapsing_does_not_hide_a_part_of_the_selection(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    test.click(Side::Unstaged, "both.txt", secondary, cx);
    let selected = |cx: &mut VisualTestContext| {
        test.view.update(cx, |view, _| {
            view.unstaged.toggle_directory(&"dir".into());
            let files = view.unstaged.selected_files();
            files
                .iter()
                .map(|file| file.repo_path.as_unix_str().to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(selected(cx), ["both.txt"]);
    selected(cx);
    test.view.update_in(cx, |view, window, cx| {
        view.click_directory(Side::Unstaged, &"dir".into(), 1, window, cx);
    });
    assert_eq!(selected(cx), ["dir/x.txt", "dir/y.txt"]);
}

#[gpui::test]
async fn test_triple_click_stages_one_file(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    for (count, path) in [(1, "dir/x.txt"), (2, "dir/x.txt"), (3, "dir/y.txt")] {
        test.click_times(Side::Unstaged, path, Modifiers::none(), count, cx);
    }
    assert_eq!(
        test.files(Side::Unstaged, cx),
        ["*dir/y.txt", "both.txt", "new.txt"]
    );
}

#[gpui::test]
async fn test_writing_during_commit(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let form = test.form(cx);
    for is_amending in [false, true] {
        test.set_message("Draft", cx);
        test.set_amending(is_amending, cx);
        form.update_in(cx, |form, window, cx| {
            form.commit(false, window, cx);
            form.commit(false, window, cx);
            form.subject
                .update(cx, |editor, cx| editor.set_text("Next", window, cx));
        });
        cx.run_until_parked();
        assert_eq!(test.commit_count(), 1 + is_amending as usize);
        let expected = if is_amending { "Next\n\nDraft" } else { "Next" };
        assert_eq!(test.message_text(cx), expected);
        assert!(!form.read_with(cx, |form, cx| form.is_amending(cx)));
    }
}

#[gpui::test]
async fn test_failed_commit_keeps_message(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Subject\n\nBody", cx);
    test.fs
        .with_git_state(Path::new(GIT_DIR), false, |state| {
            state.index_contents = state.head_contents.clone();
        })
        .expect("the repository should exist");
    test.commit(cx);
    assert_eq!(test.commit_count(), 0);
    assert_eq!(test.message_text(cx), "Subject\n\nBody");
}

#[gpui::test]
async fn test_closing_during_commit(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Subject", cx);
    let message = test.message(cx);
    let form = test.form(cx);
    form.update_in(cx, |form, window, cx| form.commit(false, window, cx));
    drop(form);
    let TestView {
        view,
        fs,
        git: _git,
    } = test;
    let weak_view = view.downgrade();
    drop(view);
    cx.run_until_parked();
    weak_view.assert_released();
    let commit_count = fs
        .with_git_state(Path::new(GIT_DIR), false, |state| {
            state.commit_history.len()
        })
        .expect("the repository should exist");
    assert_eq!(commit_count, 1);
    assert_eq!(message.read_with(cx, |buffer, _| buffer.text()), "");
}

#[gpui::test]
async fn test_commit_waits_for_staging(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Subject", cx);
    let workspace = test.git.workspace.upgrade().expect("should be open");
    let project = workspace.read_with(cx, |workspace, _| workspace.project().clone());
    let buffer = project.update(cx, |project, cx| {
        project.open_local_buffer("/project/dir/x.txt", cx)
    });
    let buffer = buffer.await.expect("should open");
    buffer.update(cx, |buffer, cx| buffer.set_text("unsaved", cx));
    cx.run_until_parked();

    test.view.update_in(cx, |view, window, cx| {
        view.move_selection(window, cx);
        view.commit_form
            .update(cx, |form, cx| form.commit(false, window, cx));
    });
    cx.run_until_parked();
    let path = RepoPath::new("dir/x.txt").expect("should be valid");
    let committed = test
        .fs
        .with_git_state(Path::new(GIT_DIR), false, |state| {
            state.head_contents.get(&path).cloned()
        })
        .expect("the repository should exist");
    assert_eq!(committed.as_deref(), Some(b"unsaved".as_slice()));
}

#[gpui::test]
async fn test_amend_after_head_changed(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_amending(true, cx);
    assert_eq!(test.obstacle(cx), None);
    test.fs
        .with_git_state(Path::new(GIT_DIR), true, |state| {
            state.refs.insert("HEAD".into(), "b".repeat(40));
        })
        .expect("the repository should exist");
    cx.run_until_parked();
    test.commit(cx);
    assert_eq!(test.commit_count(), 0);
    assert!(test.obstacle(cx).is_some());

    test.set_amending(false, cx);
    test.set_amending(true, cx);
    assert_eq!(test.obstacle(cx), None);
}

#[gpui::test]
async fn test_git_panel_switches_repository_while_amending(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Draft", cx);
    test.set_amending(true, cx);
    let workspace = test.git.workspace.upgrade().expect("should be open");
    workspace.update_in(cx, |workspace, window, cx| {
        let panel = GitPanel::new_test(workspace, window, cx);
        workspace.add_panel(panel, window, cx);
    });
    cx.run_until_parked();
    assert!(test.form(cx).read_with(cx, |form, cx| form.is_amending(cx)));
    test.set_amending(false, cx);
    assert_eq!(test.message_text(cx), "Draft");
}

#[gpui::test]
async fn test_subject_that_git_drops(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("#12 Fix\n\nBody", cx);
    assert!(test.obstacle(cx).is_some());
    test.set_message("Fix #12", cx);
    assert_eq!(test.obstacle(cx), None);
}

#[gpui::test]
async fn test_pasting_lines_into_subject(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    test.set_message("Old\n\nBody", cx);
    let subject = test.form(cx).read_with(cx, |form, _| form.subject.clone());
    subject.update_in(cx, |editor, window, cx| {
        editor.select_all(&editor::actions::SelectAll, window, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("One\n\nTwo\nThree".into()));
        editor.paste(&editor::actions::Paste, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        test.subject_and_description(cx),
        ("One".into(), "Two\nThree\n\nBody".into())
    );
    assert_eq!(test.message_text(cx), "One\n\nTwo\nThree\n\nBody");
}

#[gpui::test]
async fn test_discard_of_unsaved_edits(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let workspace = test.git.workspace.upgrade().expect("should be open");
    let project = workspace.read_with(cx, |workspace, _| workspace.project().clone());
    let buffer = project.update(cx, |project, cx| {
        project.open_local_buffer("/project/both.txt", cx)
    });
    let buffer = buffer.await.expect("should open");
    for (side, expected) in [(Side::Unstaged, "2"), (Side::Staged, "1")] {
        buffer.update(cx, |buffer, cx| buffer.set_text("unsaved", cx));
        cx.run_until_parked();
        test.click(side, "both.txt", Modifiers::none(), cx);
        test.discard_selection("Discard", cx);
        buffer.read_with(cx, |buffer, _| {
            assert_eq!(buffer.text(), expected);
            assert!(!buffer.is_dirty());
        });
    }
}

#[gpui::test]
async fn test_amend_without_commits(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let workspace = test.git.workspace.upgrade().expect("should be open");
    workspace.update_in(cx, |workspace, window, cx| {
        let panel = GitPanel::new_test(workspace, window, cx);
        workspace.add_panel(panel, window, cx);
    });
    cx.run_until_parked();
    test.fs
        .with_git_state(Path::new(GIT_DIR), true, |state| {
            state.refs.remove("HEAD");
        })
        .expect("the repository should exist");
    cx.run_until_parked();
    let form = test.form(cx);
    assert!(form.read_with(cx, |form, cx| form.last_message(cx).is_none()));
    test.set_message("Draft", cx);
    test.set_amending(true, cx);
    assert!(!test.form(cx).read_with(cx, |form, cx| form.is_amending(cx)));
    assert_eq!(test.message_text(cx), "Draft");
}

#[gpui::test]
async fn test_amending_right_away_uses_last_message(cx: &mut TestAppContext) {
    let (test, cx) = TestView::open(cx).await;
    let workspace = test.git.workspace.upgrade().expect("should be open");
    workspace.update_in(cx, |workspace, window, cx| {
        let panel = GitPanel::new_test(workspace, window, cx);
        workspace.add_panel(panel, window, cx);
    });
    cx.run_until_parked();
    test.set_message("Draft", cx);
    let message = test.form(cx).update_in(cx, |form, window, cx| {
        form.set_amending(true, window, cx);
        form.commit_message(cx)
    });
    assert_eq!(message, "initial commit");
    cx.run_until_parked();
    test.set_amending(false, cx);
    assert_eq!(test.message_text(cx), "Draft");
}
