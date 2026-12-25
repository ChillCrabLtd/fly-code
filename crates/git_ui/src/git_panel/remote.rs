//! Fetches, pulls and pushes, creates and clones repositories.

use super::GitPanel;
use crate::{
    git_operations::GitContext,
    git_panel_settings::GitPanelSettings,
    picker_prompt,
    remote_output::{self, RemoteAction, SuccessMessage},
};
use anyhow::Context as _;
use askpass::AskPassDelegate;
use git::{
    GitHostingProviderRegistry,
    operation::{GitOperation, MergeMode},
    repository::{
        FetchOptions, PushOptions, Remote, RemoteCommandOutput, Upstream, UpstreamTracking,
    },
};
use git_ui_core::{askpass_modal::AskPassModal, notifications::open_output};
use gpui::{Context, Entity, PromptLevel, Task, TaskExt, Window};
use itertools::Itertools as _;
use notifications::status_toast::StatusToast;
use project::git_store::{GitStore, Repository};
use settings::Settings as _;
use std::{path::Path, sync::Arc};
use ui::prelude::*;
use url::Url;
use util::ResultExt as _;

/// We only allow a single remote operation at a time to avoid concurrent
/// credential prompts and competing ref/working-tree updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteOperationKind {
    Fetch,
    Pull,
    Push,
}

impl GitPanel {
    fn get_fetch_options(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<FetchOptions>> {
        let repo = self.active_repository.clone();
        let workspace = self.workspace.clone();

        cx.spawn_in(window, async move |_, cx| {
            let repo = repo?;
            let remotes = repo
                .update(cx, |repo, _| repo.get_remotes(None, false))
                .await
                .ok()?
                .log_err()?;

            let mut remotes: Vec<_> = remotes.into_iter().map(FetchOptions::Remote).collect();
            if remotes.len() > 1 {
                remotes.push(FetchOptions::All);
            }
            let selection = cx
                .update(|window, cx| {
                    picker_prompt::prompt(
                        "Pick which remote to fetch",
                        remotes.iter().map(|r| r.name()).collect(),
                        workspace,
                        window,
                        cx,
                    )
                })
                .ok()?
                .await?;
            remotes.get(selection).cloned()
        })
    }

    pub(crate) fn fetch(
        &mut self,
        is_fetch_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Fetch, cx) {
            return;
        }

        let askpass = self.askpass_delegate("git fetch", window, cx);
        let this = cx.weak_entity();

        let fetch_options = if is_fetch_all {
            Task::ready(Some(FetchOptions::All))
        } else {
            self.get_fetch_options(window, cx)
        };

        window
            .spawn(cx, async move |cx| {
                let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                    this.clear_remote_operation(cx);
                });

                let Some(fetch_options) = fetch_options.await else {
                    return Ok(());
                };
                let fetch = repo.update(cx, |repo, cx| {
                    repo.fetch(fetch_options.clone(), Some(askpass), cx)
                });

                let remote_message = fetch.await?;
                this.update(cx, |this, cx| {
                    let action = match fetch_options {
                        FetchOptions::All | FetchOptions::Unshallow => RemoteAction::Fetch(None),
                        FetchOptions::Remote(remote) => RemoteAction::Fetch(Some(remote)),
                    };
                    match remote_message {
                        Ok(remote_message) => this.show_remote_output(action, remote_message, cx),
                        Err(e) => {
                            log::error!("Error while fetching {:?}", e);
                            this.show_error_toast(action.name(), e, cx)
                        }
                    }

                    anyhow::Ok(())
                })
                .ok();
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    pub(crate) fn git_clone(&mut self, repo: String, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();

        crate::clone::clone_and_open(
            repo.into(),
            workspace,
            window,
            cx,
            Arc::new(|_workspace: &mut workspace::Workspace, _window, _cx| {}),
        );
    }

    pub(crate) fn git_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let worktrees = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .filter(|worktree| !worktree.read(cx).is_single_file())
            .collect::<Vec<_>>();

        let worktree = if let [worktree] = worktrees.as_slice() {
            Task::ready(Some(worktree.clone()))
        } else if worktrees.is_empty() {
            let result = window.prompt(
                PromptLevel::Warning,
                "Unable to initialize a git repository",
                Some("Open a directory first"),
                &["OK"],
                cx,
            );
            cx.background_executor()
                .spawn(async move {
                    result.await.ok();
                })
                .detach();
            return;
        } else {
            let worktree_directories = worktrees
                .iter()
                .map(|worktree| worktree.read(cx).abs_path())
                .map(|worktree_abs_path| {
                    if let Ok(path) = worktree_abs_path.strip_prefix(util::paths::home_dir()) {
                        Path::new("~")
                            .join(path)
                            .to_string_lossy()
                            .to_string()
                            .into()
                    } else {
                        worktree_abs_path.to_string_lossy().into_owned().into()
                    }
                })
                .collect_vec();
            let prompt = picker_prompt::prompt(
                "Where would you like to initialize this git repository?",
                worktree_directories,
                self.workspace.clone(),
                window,
                cx,
            );

            cx.spawn(async move |_, _| prompt.await.map(|ix| worktrees[ix].clone()))
        };

        cx.spawn_in(window, async move |this, cx| {
            let worktree = match worktree.await {
                Some(worktree) => worktree,
                None => {
                    return;
                }
            };

            let Ok(result) = this.update(cx, |this, cx| {
                let fallback_branch_name = GitPanelSettings::get_global(cx)
                    .fallback_branch_name
                    .clone();
                this.project.read(cx).git_init(
                    worktree.read(cx).abs_path(),
                    fallback_branch_name,
                    cx,
                )
            }) else {
                return;
            };

            let result = result.await;

            this.update_in(cx, |this, _, cx| match result {
                Ok(()) => {}
                Err(e) => this.show_error_toast("init", e, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pull(&mut self, rebase: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        let Some(branch) = repo.read(cx).branch.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Pull, cx) {
            return;
        }

        let remote = self.get_remote(false, false, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });

            let remote = match remote.await {
                Ok(Some(remote)) => remote,
                Ok(None) => {
                    return Ok(());
                }
                Err(e) => {
                    log::error!("Failed to get current remote: {}", e);
                    this.update(cx, |this, cx| this.show_error_toast("pull", e, cx))
                        .ok();
                    return Ok(());
                }
            };

            let askpass = this.update_in(cx, |this, window, cx| {
                this.askpass_delegate(format!("git pull {}", remote.name), window, cx)
            })?;

            let branch_name = branch
                .upstream
                .is_none()
                .then(|| branch.name().to_owned().into());

            let pull = repo.update(cx, |repo, cx| {
                repo.pull(branch_name, remote.name.clone(), rebase, askpass, cx)
            });

            let remote_message = pull.await?;

            let action = RemoteAction::Pull(remote);
            this.update_in(cx, |this, window, cx| match remote_message {
                Ok(remote_message) => this.show_remote_output(action, remote_message, cx),
                Err(e) if e.to_string().contains("divergent branches") => {
                    this.ask_how_to_reconcile(repo, window, cx)
                }
                Err(e) => {
                    log::error!("Error while pulling {:?}", e);
                    this.show_error_toast(action.name(), e, cx)
                }
            })
            .ok();

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    /// Asks whether to merge or to rebase when both the current branch and the one that it follows
    /// have new commits. The latter ones are fetched already.
    fn ask_how_to_reconcile(
        &self,
        repository: Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((branch, upstream)) = repository.read(cx).branch.as_ref().and_then(|branch| {
            let upstream = &branch.upstream.as_ref()?.ref_name;
            let upstream = upstream.strip_prefix("refs/remotes/").unwrap_or(upstream);
            Some((branch.name().to_string(), upstream.to_string()))
        }) else {
            return;
        };
        let git = GitContext {
            repository: repository.downgrade(),
            workspace: self.workspace.clone(),
        };
        let response = window.prompt(
            PromptLevel::Info,
            &format!("Both “{branch}” and “{upstream}” have new commits"),
            Some(
                "Merge joins them with a new commit. Rebase puts your commits on top of the others, \
                 which gives them new hashes.",
            ),
            &["Merge", "Rebase", "Cancel"],
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                let operation = match response.await {
                    Ok(0) => GitOperation::Merge {
                        revision: upstream,
                        mode: MergeMode::FastForwardIfPossible,
                    },
                    Ok(1) => GitOperation::Rebase { onto: upstream },
                    _ => return,
                };
                let task = cx.update(|window, cx| git.run(operation, window, cx));
                if let Some(task) = task.log_err() {
                    task.await;
                }
            })
            .detach();
    }

    /// Asks, then replaces the remote branch with the current one.
    pub(crate) fn ask_to_force_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self
            .active_repository
            .as_ref()
            .and_then(|repository| repository.read(cx).branch.clone())
        else {
            return;
        };
        let behind = branch
            .upstream
            .as_ref()
            .and_then(|upstream| Some(upstream.tracking.status()?.behind))
            .unwrap_or_default();
        let target = branch.upstream.as_ref().map_or("the remote", |upstream| {
            let name = upstream.ref_name.as_ref();
            name.strip_prefix("refs/remotes/").unwrap_or(name)
        });
        let detail = match behind {
            0 => format!("Commits that only {target} has are lost for everyone who uses it."),
            1 => format!("1 commit that only {target} has is lost for everyone who uses it."),
            count => {
                format!("{count} commits that only {target} has are lost for everyone who uses it.")
            }
        };
        let response = window.prompt(
            PromptLevel::Warning,
            &format!("Force-push “{}”?", branch.name()),
            Some(&detail),
            &["Force Push", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if response.await == Ok(0) {
                this.update_in(cx, |this, window, cx| this.push(true, false, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub(crate) fn pending_remote_operation(&self) -> Option<RemoteOperationKind> {
        self.pending_remote_operation
    }

    pub(crate) fn push(
        &mut self,
        force_push: bool,
        select_remote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        let Some(branch) = repo.read(cx).branch.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Push, cx) {
            return;
        }

        let options = if force_push {
            Some(PushOptions::Force)
        } else {
            match branch.upstream {
                Some(Upstream {
                    tracking: UpstreamTracking::Gone,
                    ..
                })
                | None => Some(PushOptions::SetUpstream),
                _ => None,
            }
        };
        let remote = self.get_remote(select_remote, true, window, cx);

        cx.spawn_in(window, async move |this, cx| {
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });

            let remote = match remote.await {
                Ok(Some(remote)) => remote,
                Ok(None) => {
                    this.update(cx, |this, cx| {
                        this.show_error_toast(
                            "push",
                            anyhow::anyhow!("No remote available to push to. Add a remote to be able to publish changes."),
                            cx,
                        )
                    })
                    .ok();
                    return Ok(());
                }
                Err(e) => {
                    log::error!("Failed to get current remote: {}", e);
                    this.update(cx, |this, cx| this.show_error_toast("push", e, cx))
                        .ok();
                    return Ok(());
                }
            };

            let askpass_delegate = this.update_in(cx, |this, window, cx| {
                this.askpass_delegate(format!("git push {}", remote.name), window, cx)
            })?;

            let push = repo.update(cx, |repo, cx| {
                repo.push(
                    branch.name().to_owned().into(),
                    branch
                        .upstream
                        .as_ref()
                        .filter(|u| matches!(u.tracking, UpstreamTracking::Tracked(_)))
                        .and_then(|u| u.branch_name())
                        .unwrap_or_else(|| branch.name())
                        .to_owned()
                        .into(),
                    remote.name.clone(),
                    options,
                    askpass_delegate,
                    cx,
                )
            });

            let remote_output = push.await?;

            let branch_name = branch.name().to_owned();
            let upstream = branch.upstream.as_ref();
            let remote_branch = upstream.and_then(|upstream| upstream.branch_name());
            let remote_branch = format!(
                "{}/{}",
                remote.name,
                remote_branch.unwrap_or(branch_name.as_str())
            );
            let action = RemoteAction::Push(branch.name().to_owned().into(), remote);
            this.update(cx, |this, cx| match remote_output {
                Ok(remote_message) => this.show_remote_output(action, remote_message, cx),
                Err(e) => {
                    log::error!("Error while pushing {:?}", e);
                    match describe_rejection(&e.to_string(), &branch_name, &remote_branch) {
                        Some(message) => this.show_rejection(message, cx),
                        None => this.show_error_toast(action.name(), e, cx),
                    }
                }
            })?;

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    /// Updates git's configuration, adding the directory of the current
    /// worktree to the `safe.directory` config, ensuring that, even if the user
    /// that's running the application is not the owner of `.git/`, it can still
    /// read the repository's contents.
    fn show_rejection(&self, message: String, cx: &mut Context<Self>) {
        if let Some(git) = self.git_context() {
            git.show_toast(message, IconName::Warning, Color::Warning, cx);
        }
    }

    pub(super) fn add_safe_directory(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_repository) = &self.active_repository else {
            return;
        };

        let path = active_repository.update(cx, |repository, _cx| {
            repository.snapshot().work_directory_abs_path
        });

        let git_config = match path.to_str() {
            Some(path_str) => {
                let path_arg = String::from(path_str);
                let args = vec![
                    String::from("--global"),
                    String::from("--add"),
                    String::from("safe.directory"),
                    path_arg,
                ];
                self.project.read(cx).git_config(path, args, cx)
            }
            None => Task::ready(Err(anyhow::anyhow!("{path:?} is not a valid UTF-8 path"))),
        };
        cx.spawn(async move |git_panel, cx| match git_config.await {
            Ok(_) => cx.update(GitStore::rescan_after_global_config_write),
            Err(error) => {
                log::error!("Error while adding a safe directory: {error:?}");
                git_panel
                    .update(cx, |git_panel, cx| {
                        git_panel.show_error_toast("config", error, cx)
                    })
                    .ok();
            }
        })
        .detach();
    }

    fn pull_request_url(&self, cx: &App) -> anyhow::Result<Url> {
        let repository = self
            .active_repository
            .as_ref()
            .context("No active repository")?;
        pull_request_url(repository.read(cx), cx)
    }

    pub fn create_pull_request(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pull_request_url(cx) {
            Ok(url) => cx.open_url(url.as_str()),
            Err(err) => {
                log::error!("Error while creating pull request {:?}", err);
                cx.defer_in(window, |panel, _window, cx| {
                    panel.show_error_toast("create pull request", err, cx);
                });
            }
        }
    }

    fn askpass_delegate(
        &self,
        operation: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AskPassDelegate {
        let workspace = self.workspace.clone();
        let operation = operation.into();
        let window = window.window_handle();
        AskPassDelegate::new_with_cancellation(
            &mut cx.to_async(),
            move |prompt, tx, cancellation, cx| {
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.toggle_modal(window, cx, |window, cx| {
                                AskPassModal::new(
                                    operation.clone(),
                                    prompt.into(),
                                    tx,
                                    cancellation,
                                    window,
                                    cx,
                                )
                            });
                        })
                    })
                    .ok();
            },
        )
    }

    pub(super) fn start_remote_operation(
        &mut self,
        kind: RemoteOperationKind,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_remote_operation.is_some() {
            return false;
        }

        self.pending_remote_operation = Some(kind);
        cx.notify();
        true
    }

    pub(super) fn clear_remote_operation(&mut self, cx: &mut Context<Self>) {
        self.pending_remote_operation.take();
        cx.notify();
    }

    fn get_remote(
        &mut self,
        always_select: bool,
        is_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = anyhow::Result<Option<Remote>>> + use<> {
        let repo = self.active_repository.clone();
        let workspace = self.workspace.clone();
        let mut cx = window.to_async(cx);

        async move {
            let repo = repo.context("No active repository")?;
            let current_remotes: Vec<Remote> = repo
                .update(&mut cx, |repo, _| {
                    let current_branch = if always_select {
                        None
                    } else {
                        let current_branch = repo.branch.as_ref().context("No active branch")?;
                        Some(current_branch.name().to_string())
                    };
                    anyhow::Ok(repo.get_remotes(current_branch, is_push))
                })?
                .await??;

            let current_remotes: Vec<_> = current_remotes
                .into_iter()
                .map(|remotes| remotes.name)
                .collect();
            let selection = cx
                .update(|window, cx| {
                    picker_prompt::prompt(
                        "Pick which remote to push to",
                        current_remotes.clone(),
                        workspace,
                        window,
                        cx,
                    )
                })?
                .await;

            Ok(selection.map(|selection| Remote {
                name: current_remotes[selection].clone(),
            }))
        }
    }

    fn show_remote_output(
        &mut self,
        action: RemoteAction,
        info: RemoteCommandOutput,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        let is_push = matches!(action, RemoteAction::Push(_, _));
        let git_panel = cx.weak_entity();
        let has_pull_requests = self.active_repository.as_ref().is_some_and(|repository| {
            let repository = repository.read(cx);
            let urls = [
                &repository.remote_origin_url,
                &repository.remote_upstream_url,
            ];
            urls.into_iter().flatten().any(|url| {
                let registry = GitHostingProviderRegistry::global(cx);
                git::parse_git_remote_url(registry, url).is_some()
            })
        });

        workspace.update(cx, |workspace, cx| {
            let SuccessMessage { message, style } = remote_output::format_output(&action, info);
            let workspace_weak = cx.weak_entity();
            let operation = action.name();

            let status_toast = StatusToast::new(message, cx, move |this, _cx| {
                use remote_output::SuccessStyle::*;
                let this = this.icon(
                    Icon::new(IconName::GitBranch)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                );
                match (style, is_push) {
                    (
                        CreatePullRequest {
                            label,
                            fallback_url,
                        },
                        _,
                    ) => this.action(label, move |_window, cx| {
                        let url = git_panel
                            .read_with(cx, |panel, cx| panel.pull_request_url(cx))
                            .ok()
                            .and_then(|url| url.log_err());
                        cx.open_url(url.as_ref().map_or(fallback_url.as_str(), Url::as_str));
                    }),
                    (OpenPullRequest { label, url }, _) => {
                        this.action(label, move |_window, cx| cx.open_url(&url))
                    }
                    (Toast | ToastWithLog { .. }, true) if has_pull_requests => {
                        this.action("Create Pull Request", move |window, cx| {
                            window.dispatch_action(
                                Box::new(flycode_actions::git::CreatePullRequest),
                                cx,
                            );
                        })
                    }
                    (Toast, _) => this,
                    (ToastWithLog { output }, _) => this.action("View Log", move |window, cx| {
                        let output = output.clone();
                        let output =
                            format!("stdout:\n{}\nstderr:\n{}", output.stdout, output.stderr);
                        workspace_weak
                            .update(cx, move |workspace, cx| {
                                open_output(operation, workspace, &output, window, cx)
                            })
                            .ok();
                    }),
                }
                .dismiss_button(true)
            });
            workspace.toggle_status_toast(status_toast, cx)
        });
    }
}

/// Builds the address where a pull request for the current branch is created. Fails if the branch
/// has not been pushed or its remote is of an unknown host.
pub(crate) fn pull_request_url(repository: &Repository, cx: &App) -> anyhow::Result<Url> {
    let branch = repository
        .branch
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("No active branch"))?;
    let source_branch = branch
        .upstream
        .as_ref()
        .filter(|upstream| matches!(upstream.tracking, UpstreamTracking::Tracked(_)))
        .and_then(|upstream| upstream.branch_name())
        .ok_or_else(|| anyhow::anyhow!("No remote configured for repository"))?;

    let remote_url = branch
        .upstream
        .as_ref()
        .and_then(|upstream| match upstream.remote_name() {
            Some("upstream") => repository.remote_upstream_url.as_deref(),
            Some(_) => repository.remote_origin_url.as_deref(),
            None => None,
        })
        .or(repository.remote_origin_url.as_deref())
        .or(repository.remote_upstream_url.as_deref())
        .ok_or_else(|| anyhow::anyhow!("No remote configured for repository"))?;

    let provider_registry = GitHostingProviderRegistry::global(cx);
    let Some((provider, parsed_remote)) = git::parse_git_remote_url(provider_registry, remote_url)
    else {
        return Err(anyhow::anyhow!("Unsupported remote URL: {remote_url}"));
    };

    let url = provider
        .build_create_pull_request_url(&parsed_remote, source_branch)
        .ok_or_else(|| anyhow::anyhow!("Unable to construct pull request URL"))?;

    Ok(url)
}

/// Says why a remote has not taken a branch, if that is because of what is there already.
fn describe_rejection(error: &str, branch: &str, remote_branch: &str) -> Option<String> {
    if error.contains("stale info") || error.contains("fetch first") {
        Some(format!(
            "Not pushed, since “{remote_branch}” has commits that you have not seen. Fetch first."
        ))
    } else if error.contains("non-fast-forward") {
        Some(format!(
            "Not pushed, since “{remote_branch}” has commits that “{branch}” lacks. Pull first."
        ))
    } else {
        None
    }
}
