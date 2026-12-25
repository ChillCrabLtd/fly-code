use editor::{Editor, actions::DiffClipboardWithSelectionData};

use workspace::{Toast, notifications::NotificationId};

mod agent_context;
mod blame_ui;
pub mod clone;

use git::{
    Oid,
    operation::GitOperation,
    repository::CommitDetails,
    status::{FileStatus, StatusCode, UnmergedStatus, UnmergedStatusCode},
};
use gpui::{
    App, ClipboardItem, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    SharedString, Subscription, Task, WeakEntity, Window,
};
use menu::{Cancel, Confirm};
use notifications::status_toast::StatusToast;
use project::git_store::{
    Repository,
    diff_buffer_list::{DiffBase, DiffBufferList},
};
use time::OffsetDateTime;
use ui::{ButtonLike, ElevationIndex, TintColor, prelude::*};
use util::ResultExt as _;
use workspace::{
    ModalView, Workspace,
    notifications::{DetachAndPromptErr, NotifyTaskExt},
};

use crate::{
    commit_view::CommitView,
    git_operations::{GitContext, modal_field, modal_footer},
    git_panel::{GitPanel, GitStatusEntry},
    solo_diff_view::SoloDiffView,
    text_diff_view::TextDiffView,
};

pub mod branch_diff;
pub mod branch_picker;
mod commit_context_menu;
mod commit_details_pane;
mod commit_files;
pub mod commit_tooltip;
pub mod commit_view;
mod conflict_view;
mod diff_multibuffer;
mod file_diff_pane;
mod file_tree;
mod filter_field;
pub mod finish_worktree;
pub mod git_graph;
mod git_operations;
pub mod git_panel;
mod git_panel_settings;
pub mod git_picker;
mod git_runtime_diagnostics;
mod git_timestamp;
mod git_workflow;
mod hunk_renderers;
mod image_diff_view;
mod interactive_rebase;
mod local_changes;
pub mod multi_diff_view;
pub mod picker_prompt;
mod refs_sidebar;
pub(crate) mod remote_output;
mod renames;
pub mod repository_selector;
pub mod solo_diff_view;
pub mod stash_picker;
mod statistics;
pub mod text_diff_view;
mod tree;
mod working_copy;

pub use blame_ui::GitBlameStatus;

pub fn init(cx: &mut App) {
    editor::set_blame_renderer(blame_ui::GitBlameRenderer, cx);
    commit_view::init(cx);
    git_graph::init(cx);

    git_ui_core::set_branch_picker_builder(
        |workspace, repository, window, cx| {
            let picker = git_picker::popover(
                workspace,
                repository,
                git_picker::GitPickerTab::Branches,
                gpui::rems(34.),
                window,
                cx,
            );
            cx.new(|cx| git_ui_core::GitPickerPopover::new(picker, cx))
        },
        cx,
    );

    git_ui_core::set_file_history_opener(
        |workspace, project_path, window, cx| {
            let Some((repo_id, log_source)) =
                git_graph::resolve_file_history_target_from_project_path(
                    workspace,
                    project_path,
                    cx,
                )
            else {
                return;
            };
            let git_store = workspace.project().read(cx).git_store().clone();
            git_graph::open_or_reuse_graph(
                workspace, repo_id, git_store, log_source, None, window, cx,
            );
        },
        cx,
    );

    cx.observe_new(|editor: &mut Editor, _, cx| {
        conflict_view::register_editor(editor, editor.buffer().clone(), cx);
    })
    .detach();

    cx.observe_new(|workspace: &mut Workspace, _, cx| {
        branch_diff::BranchDiff::register(workspace, cx);
        git_panel::register(workspace);
        repository_selector::register(workspace);
        git_picker::register(workspace);
        git_operations::register(workspace);

        workspace.register_action(
            |workspace, action: &flycode_actions::CreateWorktree, window, cx| {
                git_ui_core::worktree_service::handle_create_worktree(
                    workspace, action, window, None, cx,
                );
            },
        );
        workspace.register_action(
            |workspace, action: &flycode_actions::SwitchWorktree, window, cx| {
                git_ui_core::worktree_service::handle_switch_worktree(
                    workspace, action, window, None, cx,
                );
            },
        );

        workspace.register_action(
            |workspace, _: &flycode_actions::git::Worktree, window, cx| {
                let focused_dock = workspace.focused_dock_position(window, cx);
                let project = workspace.project().clone();
                let workspace_handle = workspace.weak_handle();
                workspace.toggle_modal(window, cx, |window, cx| {
                    git_ui_core::worktree_picker::WorktreePicker::new_modal(
                        project,
                        workspace_handle,
                        focused_dock,
                        window,
                        cx,
                    )
                });
            },
        );

        workspace.register_action(
            |workspace, action: &flycode_actions::OpenWorktreeInNewWindow, window, cx| {
                git_ui_core::worktree_picker::open_worktree_paths_in_new_window(
                    workspace,
                    vec![action.path.clone()],
                    window,
                    cx,
                );
            },
        );

        let project = workspace.project().read(cx);
        if project.is_read_only(cx) {
            return;
        }
        workspace.register_action(
            |workspace, _: &flycode_actions::git::CreatePullRequest, window, cx| {
                if let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) {
                    panel.update(cx, |panel, cx| {
                        panel.create_pull_request(window, cx);
                    });
                }
            },
        );
        workspace.register_action(|workspace, _: &git::Fetch, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.fetch(true, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::FetchFrom, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.fetch(false, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::Push, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.push(false, false, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::PushTo, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.push(false, true, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::ForcePush, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| panel.ask_to_force_push(window, cx));
        });
        workspace.register_action(|workspace, _: &git::Pull, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.pull(false, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::PullRebase, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.pull(true, window, cx);
            });
        });
        workspace.register_action(|workspace, action: &git::StashAll, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stash_all(action, window, cx);
            });
        });
        workspace.register_action(|workspace, action: &git::StashStaged, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stash_staged(action, window, cx);
            });
        });
        workspace.register_action(|workspace, action: &git::StashTracked, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stash_tracked(action, window, cx);
            });
        });
        workspace.register_action(|workspace, _: &git::StashPop, _, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stash_pop(cx);
            });
        });
        workspace.register_action(|workspace, _: &git::StashApply, _, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stash_apply(cx);
            });
        });
        workspace.register_action(|workspace, _: &git::StageAll, _, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.stage_all(cx);
            });
        });
        workspace.register_action(|workspace, _: &git::UnstageAll, _, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.unstage_all(cx);
            });
        });
        workspace.register_action(|workspace, _: &git::Uncommit, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.uncommit(window, cx);
            })
        });
        workspace.register_action(|workspace, _action: &git::Clone, window, cx| {
            let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
                return;
            };

            workspace.toggle_modal(window, cx, |window, cx| {
                GitCloneModal::show(panel, window, cx)
            });
        });
        workspace.register_action(|workspace, _: &git::OpenModifiedFiles, window, cx| {
            open_modified_files(workspace, window, cx);
        });
        workspace.register_action_renderer(|div, workspace, _window, cx| {
            div.when_some(
                file_diff_entry(workspace, cx),
                |div, (entry, repository, diff_base)| {
                    let workspace = workspace.weak_handle();
                    div.on_action(move |_: &git::OpenFileDiff, window, cx| {
                        open_file_diff(
                            entry.clone(),
                            repository.clone(),
                            diff_base.clone(),
                            workspace.clone(),
                            window,
                            cx,
                        );
                    })
                },
            )
        });
        workspace.register_action(|workspace, _: &git::RenameBranch, window, cx| {
            rename_current_branch(workspace, window, cx);
        });
        workspace.register_action(|workspace, _: &git::CreateTagAtHead, window, cx| {
            create_tag_at_head(workspace, window, cx);
        });
        workspace.register_action(|workspace, _: &git::CopyBranchName, _, cx| {
            copy_branch_name(workspace, cx);
        });
        workspace.register_action(statistics::show);
        workspace.register_action(show_ref_picker);
        workspace.register_action(
            |workspace, action: &DiffClipboardWithSelectionData, window, cx| {
                if let Some(task) = TextDiffView::open(action, workspace, window, cx) {
                    task.detach();
                };
            },
        );
    })
    .detach();
}

fn open_file_diff(
    entry: GitStatusEntry,
    repository: Entity<Repository>,
    diff_base: DiffBase,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        SoloDiffView::open_or_focus(entry, repository, diff_base, workspace.clone(), window, cx)
            .detach_and_notify_err(workspace, window, cx);
    });
}

fn file_diff_entry(
    workspace: &Workspace,
    cx: &App,
) -> Option<(GitStatusEntry, Entity<Repository>, DiffBase)> {
    let project_path = workspace.active_item(cx)?.project_path(cx)?;

    workspace
        .project()
        .read(cx)
        .repositories(cx)
        .values()
        .find_map(|repository| {
            let repo_path = repository
                .read(cx)
                .project_path_to_repo_path(&project_path, cx)?;
            let status_entry = repository.read(cx).status_for_path(&repo_path)?;
            let diff_base = workspace
                .active_item_as::<SoloDiffView>(cx)
                .and_then(|solo_diff| {
                    solo_diff
                        .read(cx)
                        .diff_base_for_repo_path(repository, &repo_path, cx)
                })
                .or_else(|| {
                    let diff_list = workspace.active_item_as::<DiffBufferList>(cx)?;
                    let diff_list = diff_list.read(cx);
                    match diff_list.diff_base() {
                        diff_base @ (DiffBase::Head | DiffBase::Index | DiffBase::Staged) => {
                            Some(diff_base.clone())
                        }
                        DiffBase::Merge { .. } => None,
                    }
                })
                .unwrap_or(DiffBase::Head);
            Some((
                GitStatusEntry {
                    repo_path,
                    status: status_entry.status,
                    staging: status_entry.status.staging(),
                    diff_stat: status_entry.diff_stat,
                },
                repository.clone(),
                diff_base,
            ))
        })
}

fn open_modified_files(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(panel) = workspace.panel::<git_panel::GitPanel>(cx) else {
        return;
    };
    let modified_paths: Vec<_> = panel.update(cx, |panel, cx| {
        let Some(repo) = panel.active_repository.as_ref() else {
            return Vec::new();
        };
        let repo = repo.read(cx);
        repo.cached_status()
            .filter_map(|entry| {
                if entry.status.is_modified() {
                    repo.repo_path_to_project_path(&entry.repo_path, cx)
                } else {
                    None
                }
            })
            .collect()
    });
    for path in modified_paths {
        workspace.open_path(path, None, true, window, cx).detach();
    }
}

pub fn git_status_icon(status: FileStatus) -> impl IntoElement {
    GitStatusIcon::new(status)
}

struct CreateTagModal {
    commit: Oid,
    at_head: bool,
    editor: Entity<Editor>,
    /// The tag is an annotated one if there is a message.
    message: Entity<Editor>,
    repo: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
}

impl CreateTagModal {
    fn new(
        commit: Oid,
        at_head: bool,
        repo: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Tag name", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });
        let message = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Optional, creates an annotated tag", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });
        Self {
            commit,
            at_head,
            editor,
            message,
            repo,
            workspace,
        }
    }

    fn tag_target_commit_label(&self) -> String {
        let short_sha = self.commit.display_short();

        if self.at_head {
            return format!("{short_sha} (HEAD)");
        }

        short_sha
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn switch_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.focus_handle(cx);
        let next = if message.is_focused(window) {
            self.editor.focus_handle(cx)
        } else {
            message
        };
        window.focus(&next, cx);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let tag_name = self.editor.read(cx).text(cx).trim().to_string();
        if tag_name.is_empty() {
            window.focus(&self.editor.focus_handle(cx), cx);
            return;
        }

        let message = self.message.read(cx).text(cx).trim().to_string();
        if !message.is_empty() {
            let git = GitContext {
                repository: self.repo.downgrade(),
                workspace: self.workspace.clone(),
            };
            let operation = GitOperation::CreateAnnotatedTag {
                name: tag_name,
                commit: self.commit.to_string(),
                message,
            };
            git.run(operation, window, cx).detach();
            cx.emit(DismissEvent);
            return;
        }

        let repo = self.repo.clone();
        let commit = self.commit.to_string();
        let workspace = self.workspace.clone();
        let success_message = format!(
            "Created tag \"{tag_name}\" at {}",
            self.tag_target_commit_label()
        );
        cx.spawn(async move |_, cx| {
            repo.update(cx, |repo, _| repo.create_tag(tag_name, commit))
                .await??;

            workspace
                .update(cx, |workspace, cx| {
                    let toast = StatusToast::new(success_message, cx, |this, _| this);
                    workspace.toggle_status_toast(toast, cx);
                })
                .log_err();
            Ok(())
        })
        .detach_and_prompt_err("Failed to create tag", window, cx, |error, _, _| {
            let error = error.to_string();
            Some(git_operations::describe_obstacle(&error).unwrap_or(error))
        });
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for CreateTagModal {}
impl ModalView for CreateTagModal {}
impl Focusable for CreateTagModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for CreateTagModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = format!("Create Tag at {}", self.tag_target_commit_label());
        v_flex()
            .key_context("CreateTagModal")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|this, _: &editor::actions::Tab, window, cx| {
                this.switch_field(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &editor::actions::Backtab, window, cx| {
                    this.switch_field(window, cx)
                }),
            )
            .elevation_2(cx)
            .w(rems(34.))
            .gap_1p5()
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::Tag).size(IconSize::XSmall))
                    .child(Headline::new(title).size(HeadlineSize::XSmall)),
            )
            .child(modal_field("Name", &self.editor))
            .child(modal_field("Message", &self.message))
            .child(modal_footer("Create Tag", self.editor.focus_handle(cx), cx))
    }
}

fn rename_current_branch(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(repository) = workspace.project().read(cx).active_repository(cx) else {
        return;
    };
    let Some(branch) = repository
        .read(cx)
        .branch
        .as_ref()
        .map(|branch| SharedString::from(branch.name().to_string()))
    else {
        return;
    };
    let git = GitContext {
        repository: repository.downgrade(),
        workspace: cx.weak_entity(),
    };
    window.defer(cx, move |window, cx| git.rename_branch(branch, window, cx));
}

fn create_tag_at_head(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(repo) = workspace.project().read(cx).active_repository(cx) else {
        return;
    };
    let Some(commit) = repo
        .read(cx)
        .head_commit
        .as_ref()
        .and_then(|commit| Oid::try_from(commit.sha.as_ref()).ok())
    else {
        return;
    };
    create_tag_at_commit(commit, true, repo, workspace, window, cx);
}

pub(crate) fn create_tag_at_commit(
    commit: Oid,
    at_head: bool,
    repo: Entity<Repository>,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let workspace_handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |window, cx| {
        CreateTagModal::new(commit, at_head, repo, workspace_handle, window, cx)
    });
}

fn copy_branch_name(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(panel) = workspace.panel::<GitPanel>(cx) else {
        return;
    };
    let branch_name = panel.update(cx, |panel, cx| {
        let repo = panel.active_repository.as_ref()?;
        let repo = repo.read(cx);
        repo.branch.as_ref().map(|branch| branch.name().to_string())
    });
    if let Some(name) = branch_name {
        cx.write_to_clipboard(ClipboardItem::new_string(name));
    }
}

struct RefPickerModal {
    editor: Entity<Editor>,
    repo: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    commit_details: Option<CommitDetails>,
    lookup_task: Option<Task<()>>,
    _editor_subscription: Subscription,
}

impl RefPickerModal {
    fn new(
        repo: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Enter a git ref…", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });

        let _editor_subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _editor, event: &editor::EditorEvent, window, cx| {
                if let editor::EditorEvent::BufferEdited = event {
                    this.lookup_commit_details(window, cx);
                }
            },
        );

        Self {
            editor,
            repo,
            workspace,
            commit_details: None,
            lookup_task: None,
            _editor_subscription,
        }
    }

    fn lookup_commit_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git_ref = self.editor.read(cx).text(cx);
        let git_ref = git_ref.trim().to_string();

        if git_ref.is_empty() {
            self.commit_details = None;
            cx.notify();
            return;
        }

        let repo = self.repo.clone();
        self.lookup_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;

            let show_result = repo
                .update(cx, |repo, _| repo.show(git_ref.clone()))
                .await
                .ok();

            if let Some(show_future) = show_result {
                if let Ok(details) = show_future {
                    this.update(cx, |this, cx| {
                        this.commit_details = Some(details);
                        cx.notify();
                    })
                    .ok();
                } else {
                    this.update(cx, |this, cx| {
                        this.commit_details = None;
                        cx.notify();
                    })
                    .ok();
                }
            }
        }));
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let git_ref = self.editor.read(cx).text(cx);
        let git_ref = git_ref.trim();

        if git_ref.is_empty() {
            cx.emit(DismissEvent);
            return;
        }

        let git_ref_string = git_ref.to_string();

        let repo = self.repo.clone();
        let workspace = self.workspace.clone();

        window
            .spawn(cx, async move |cx| -> anyhow::Result<()> {
                let show_future = repo.update(cx, |repo, _| repo.show(git_ref_string.clone()));
                let show_result = show_future.await;

                match show_result {
                    Ok(Ok(details)) => {
                        workspace.update_in(cx, |workspace, window, cx| {
                            CommitView::open(
                                details.sha.to_string(),
                                repo.downgrade(),
                                workspace.weak_handle(),
                                Default::default(),
                                window,
                                cx,
                            );
                        })?;
                    }
                    Ok(Err(_)) | Err(_) => {
                        workspace.update(cx, |workspace, cx| {
                            let error = anyhow::anyhow!("View commit failed");
                            Self::show_git_error_toast(&git_ref_string, error, workspace, cx);
                        })?;
                    }
                }

                Ok(())
            })
            .detach();
        cx.emit(DismissEvent);
    }

    fn show_git_error_toast(
        _git_ref: &str,
        error: anyhow::Error,
        workspace: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let toast = Toast::new(NotificationId::unique::<()>(), error.to_string());
        workspace.show_toast(toast, cx);
    }
}

impl EventEmitter<DismissEvent> for RefPickerModal {}
impl ModalView for RefPickerModal {}
impl Focusable for RefPickerModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for RefPickerModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_commit_details = self.commit_details.is_some();
        let commit_preview = self.commit_details.as_ref().map(|details| {
            let commit_time = OffsetDateTime::from_unix_timestamp(details.commit_timestamp)
                .unwrap_or_else(|_| OffsetDateTime::now_utc());
            let local_offset =
                time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
            let formatted_time = time_format::format_localized_timestamp(
                commit_time,
                OffsetDateTime::now_utc(),
                local_offset,
                time_format::TimestampFormat::Relative,
            );

            let subject = details.message.lines().next().unwrap_or("").to_string();
            let author_and_subject = format!("{} • {}", details.author_name, subject);

            h_flex()
                .w_full()
                .gap_6()
                .justify_between()
                .overflow_x_hidden()
                .child(
                    div().max_w_96().child(
                        Label::new(author_and_subject)
                            .size(LabelSize::Small)
                            .truncate()
                            .color(Color::Muted),
                    ),
                )
                .child(
                    Label::new(formatted_time)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
        });

        v_flex()
            .key_context("RefPickerModal")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_2(cx)
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::Hash).size(IconSize::XSmall))
                    .child(Headline::new("View Commit").size(HeadlineSize::XSmall)),
            )
            .child(div().px_3().w_full().child(self.editor.clone()))
            .when_some(commit_preview, |el, preview| {
                el.child(div().px_3().pb_3().w_full().child(preview))
            })
            .when(!has_commit_details, |el| el.child(div().pb_3()))
            .child(modal_footer(
                "View Commit",
                self.editor.focus_handle(cx),
                cx,
            ))
    }
}

fn show_ref_picker(
    workspace: &mut Workspace,
    _: &git::ViewCommit,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(repo) = workspace.project().read(cx).active_repository(cx) else {
        return;
    };

    let workspace_handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |window, cx| {
        RefPickerModal::new(repo, workspace_handle, window, cx)
    });
}

pub(crate) fn render_split_button_chevron_trigger(
    id: impl Into<ElementId>,
    menu_open: bool,
) -> ButtonLike {
    let chevron_button_size = rems_from_px(20_f32);
    let chevron_icon = if menu_open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };

    ButtonLike::new_rounded_right(id)
        .layer(ElevationIndex::ModalSurface)
        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
        .width(chevron_button_size)
        .height(chevron_button_size.into())
        .child(Icon::new(chevron_icon).size(IconSize::XSmall))
}

/// A visual representation of a file's Git status.
#[derive(IntoElement, RegisterComponent)]
pub struct GitStatusIcon {
    status: FileStatus,
}

impl GitStatusIcon {
    pub fn new(status: FileStatus) -> Self {
        Self { status }
    }
}

impl RenderOnce for GitStatusIcon {
    fn render(self, _window: &mut ui::Window, cx: &mut App) -> impl IntoElement {
        let status = self.status;

        let (icon_name, color) = if status.is_conflicted() {
            (IconName::Warning, cx.theme().status().conflict)
        } else if status.is_deleted() {
            (
                IconName::SquareMinus,
                cx.theme().colors().version_control_deleted,
            )
        } else if status.is_renamed() {
            (
                IconName::SquareArrow,
                cx.theme().colors().version_control_renamed,
            )
        } else if status.is_modified() {
            (
                IconName::SquareDot,
                cx.theme().colors().version_control_modified,
            )
        } else {
            (
                IconName::SquarePlus,
                cx.theme().colors().version_control_added,
            )
        };

        Icon::new(icon_name).color(Color::Custom(color))
    }
}

impl Component for GitStatusIcon {
    fn scope() -> ComponentScope {
        ComponentScope::VersionControl
    }

    fn description() -> &'static str {
        "An icon that visually represents the git status of a file, \
        using a distinct glyph and color for modified, added, deleted, and conflicted states."
    }

    fn preview(_window: &mut Window, _cx: &mut App) -> AnyElement {
        fn tracked_file_status(code: StatusCode) -> FileStatus {
            FileStatus::Tracked(git::status::TrackedStatus {
                index_status: code,
                worktree_status: code,
            })
        }

        let modified = tracked_file_status(StatusCode::Modified);
        let added = tracked_file_status(StatusCode::Added);
        let deleted = tracked_file_status(StatusCode::Deleted);
        let renamed = tracked_file_status(StatusCode::Renamed);
        let conflict = UnmergedStatus {
            first_head: UnmergedStatusCode::Updated,
            second_head: UnmergedStatusCode::Updated,
        }
        .into();

        v_flex()
            .gap_6()
            .children(vec![example_group(vec![
                single_example("Modified", GitStatusIcon::new(modified).into_any_element()),
                single_example("Added", GitStatusIcon::new(added).into_any_element()),
                single_example("Deleted", GitStatusIcon::new(deleted).into_any_element()),
                single_example("Renamed", GitStatusIcon::new(renamed).into_any_element()),
                single_example(
                    "Conflicted",
                    GitStatusIcon::new(conflict).into_any_element(),
                ),
            ])])
            .into_any_element()
    }
}

struct GitCloneModal {
    panel: Entity<GitPanel>,
    repo_input: Entity<Editor>,
    focus_handle: FocusHandle,
}

impl GitCloneModal {
    pub fn show(panel: Entity<GitPanel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let repo_input = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Enter repository URL…", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });
        let focus_handle = repo_input.focus_handle(cx);

        window.focus(&focus_handle, cx);

        Self {
            panel,
            repo_input,
            focus_handle,
        }
    }
}

impl Focusable for GitCloneModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GitCloneModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .elevation_3(cx)
            .w(rems(34.))
            .flex_1()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .p_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(self.repo_input.clone()),
            )
            .child(
                h_flex()
                    .w_full()
                    .p_2()
                    .gap_0p5()
                    .rounded_b_sm()
                    .bg(cx.theme().colors().editor_background)
                    .child(
                        Label::new("Clone a repository from GitHub or other sources.")
                            .color(Color::Muted)
                            .size(LabelSize::Small),
                    )
                    .child(
                        Button::new("learn-more", "Learn More")
                            .label_size(LabelSize::Small)
                            .end_icon(Icon::new(IconName::ArrowUpRight).size(IconSize::XSmall))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/git-guides/git-clone");
                            }),
                    ),
            )
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| {
                cx.emit(DismissEvent);
            }))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                let repo = this.repo_input.read(cx).text(cx);
                this.panel.update(cx, |panel, cx| {
                    panel.git_clone(repo, window, cx);
                });
                cx.emit(DismissEvent);
            }))
    }
}

impl EventEmitter<DismissEvent> for GitCloneModal {}

impl ModalView for GitCloneModal {}

#[cfg(test)]
mod view_commit_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, WindowHandle};
    use language::language_settings::AllLanguageSettings;
    use project::project_settings::ProjectSettings;
    use project::{FakeFs, Project, WorktreeSettings};
    use serde_json::json;
    use settings::{Settings as _, SettingsStore};
    use std::path::Path;
    use std::sync::Arc;
    use theme::LoadThemes;
    use util::path;
    use workspace::WorkspaceSettings;

    fn init_test(cx: &mut TestAppContext) {
        zlog::init_test();
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(LoadThemes::JustBase, cx);
            AllLanguageSettings::register(cx);
            editor::init(cx);
            ProjectSettings::register(cx);
            WorktreeSettings::register(cx);
            WorkspaceSettings::register(cx);
        });
    }

    async fn setup_git_repo(cx: &mut TestAppContext) -> Arc<FakeFs> {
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
        fs
    }

    async fn create_test_workspace(
        fs: Arc<FakeFs>,
        cx: &mut TestAppContext,
    ) -> (Entity<Project>, WindowHandle<Workspace>) {
        let project = Project::test(fs.clone(), [Path::new(path!("/root/project"))], cx).await;
        let workspace =
            cx.add_window(|window, cx| Workspace::test_new(project.clone(), window, cx));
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
        (project, workspace)
    }

    #[gpui::test]
    async fn test_show_ref_picker_with_repository(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = setup_git_repo(cx).await;

        fs.set_status_for_repo(
            Path::new("/root/project/.git"),
            &[("src/main.rs", git::status::StatusCode::Modified.worktree())],
        );

        let (_project, workspace) = create_test_workspace(fs, cx).await;
        let cx = &mut VisualTestContext::from_window(*workspace, cx);

        let initial_modal_state = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_modal::<RefPickerModal>(cx).is_some()
            })
            .unwrap_or(false);

        let _ = workspace.update(cx, |workspace, window, cx| {
            show_ref_picker(workspace, &git::ViewCommit, window, cx);
        });

        let final_modal_state = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_modal::<RefPickerModal>(cx).is_some()
            })
            .unwrap_or(false);

        assert!(!initial_modal_state);
        assert!(final_modal_state);
    }

    #[gpui::test]
    async fn test_closing_window_with_ref_picker_releases_project(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = setup_git_repo(cx).await;
        fs.set_status_for_repo(
            Path::new("/root/project/.git"),
            &[("src/main.rs", git::status::StatusCode::Modified.worktree())],
        );
        let (project, workspace) = create_test_workspace(fs, cx).await;
        let cx = &mut VisualTestContext::from_window(*workspace, cx);
        let weak_project = project.downgrade();
        drop(project);

        workspace
            .update(cx, |workspace, window, cx| {
                show_ref_picker(workspace, &git::ViewCommit, window, cx);
                assert!(workspace.active_modal::<RefPickerModal>(cx).is_some());
                window.remove_window();
            })
            .unwrap();
        cx.run_until_parked();

        assert!(weak_project.upgrade().is_none());
    }

    #[gpui::test]
    async fn test_create_tag_at_head(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = setup_git_repo(cx).await;
        let commit = Oid::try_from("abcdef1234567890abcdef1234567890abcdef12")
            .expect("commit SHA should be valid");
        fs.set_head_for_repo(Path::new("/root/project/.git"), &[], commit.to_string());
        let (_project, workspace) = create_test_workspace(fs.clone(), cx).await;
        let cx = &mut VisualTestContext::from_window(*workspace, cx);
        cx.executor().run_until_parked();

        workspace
            .update(cx, |workspace, window, cx| {
                create_tag_at_head(workspace, window, cx);
            })
            .expect("workspace should exist");

        let modal = workspace
            .update(cx, |workspace, _, cx| {
                workspace.active_modal::<CreateTagModal>(cx)
            })
            .expect("workspace should exist")
            .expect("create tag modal should be open");
        assert_eq!(modal.read_with(cx, |modal, _| modal.commit), commit);
        assert!(modal.read_with(cx, |modal, _| modal.at_head));

        modal.update_in(cx, |modal, window, cx| {
            modal.editor.update(cx, |editor, cx| {
                editor.set_text("v1.0.0", window, cx);
            });
            modal.confirm(&Confirm, window, cx);
        });
        cx.run_until_parked();

        let tagged_commit = fs
            .with_git_state(Path::new("/root/project/.git"), false, |state| {
                state.refs.get("refs/tags/v1.0.0").cloned()
            })
            .expect("fake git state should exist");
        assert_eq!(tagged_commit, Some(commit.to_string()));

        let modal = workspace
            .update(cx, |workspace, window, cx| {
                create_tag_at_head(workspace, window, cx);
                workspace.active_modal::<CreateTagModal>(cx)
            })
            .expect("workspace should exist")
            .expect("create tag modal should be open");
        modal.update_in(cx, |modal, window, cx| {
            modal.editor.update(cx, |editor, cx| {
                editor.set_text("v2.0.0", window, cx);
            });
            modal.switch_field(window, cx);
            assert!(modal.message.focus_handle(cx).is_focused(window));
            modal.message.update(cx, |editor, cx| {
                editor.set_text("The second version", window, cx);
            });
            modal.confirm(&Confirm, window, cx);
        });
        cx.run_until_parked();
        let operations = fs
            .with_git_state(Path::new("/root/project/.git"), false, |state| {
                state.operations.clone()
            })
            .expect("fake git state should exist");
        assert_eq!(
            operations,
            [GitOperation::CreateAnnotatedTag {
                name: "v2.0.0".to_string(),
                commit: commit.to_string(),
                message: "The second version".to_string(),
            }]
        );
    }

    #[gpui::test]
    async fn test_create_tag_from_commit_context_menu(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = setup_git_repo(cx).await;
        let head = Oid::try_from("abcdef1234567890abcdef1234567890abcdef12")
            .expect("HEAD SHA should be valid");
        let selected_commit = Oid::try_from("1234567890abcdef1234567890abcdef12345678")
            .expect("selected commit SHA should be valid");
        fs.set_head_for_repo(Path::new("/root/project/.git"), &[], head.to_string());
        let (_project, workspace) = create_test_workspace(fs.clone(), cx).await;
        let cx = &mut VisualTestContext::from_window(*workspace, cx);
        cx.executor().run_until_parked();

        let (repository, focus_handle, workspace_handle) = workspace
            .update(cx, |workspace, _, cx| {
                let repository = workspace
                    .project()
                    .read(cx)
                    .active_repository(cx)
                    .expect("active repository should exist");
                (repository, workspace.focus_handle(cx), cx.weak_entity())
            })
            .expect("workspace should exist");
        let context_menu = cx.update(|window, cx| {
            commit_context_menu::commit_context_menu(
                commit_context_menu::CommitContextMenuData {
                    sha: selected_commit,
                    tag_names: Vec::new(),
                },
                None,
                focus_handle,
                None,
                Some(repository.downgrade()),
                workspace_handle,
                window,
                cx,
            )
        });

        context_menu.update_in(cx, |menu, window, cx| {
            menu.select_first(&menu::SelectFirst, window, cx);
            for _ in 0..6 {
                menu.select_next(&menu::SelectNext, window, cx);
            }
            menu.confirm(&Confirm, window, cx);
        });

        let modal = workspace
            .update(cx, |workspace, _, cx| {
                workspace.active_modal::<CreateTagModal>(cx)
            })
            .expect("workspace should exist")
            .expect("create tag modal should be open");
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.commit),
            selected_commit
        );
        assert!(!modal.read_with(cx, |modal, _| modal.at_head));

        modal.update_in(cx, |modal, window, cx| {
            modal.editor.update(cx, |editor, cx| {
                editor.set_text("v1.0.0", window, cx);
            });
            modal.confirm(&Confirm, window, cx);
        });
        cx.run_until_parked();

        let tagged_commit = fs
            .with_git_state(Path::new("/root/project/.git"), false, |state| {
                state.refs.get("refs/tags/v1.0.0").cloned()
            })
            .expect("fake git state should exist");
        assert_eq!(tagged_commit, Some(selected_commit.to_string()));
    }
}
