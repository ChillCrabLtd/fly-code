//! The line below the header of the panel in a window with a worktree that was made for a branch.
//! It leads back: to the changes, to merging them, and to removing the worktree.

use crate::AgentPanel;
use git_ui::finish_worktree::BranchWorktree;
use gpui::{Anchor, AnyElement, App, Context, Entity, Subscription, Task, WeakEntity, Window};
use project::{
    Project,
    git_store::{GitStoreEvent, RepositoryEvent},
};
use ui::{ContextMenu, ContextMenuEntry, PopoverMenu, Tooltip, prelude::*};
use workspace::Workspace;

pub(crate) struct WorktreeBar {
    panel: WeakEntity<AgentPanel>,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    worktree: Option<BranchWorktree>,
    /// How many commits only the branch has.
    commits: Option<usize>,
    count_task: Task<()>,
    _subscription: Subscription,
}

impl WorktreeBar {
    pub(crate) fn new(
        panel: WeakEntity<AgentPanel>,
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        cx: &mut Context<Self>,
    ) -> Self {
        let git_store = project.read(cx).git_store().clone();
        let subscription = cx.subscribe(&git_store, |this, _, event, cx| match event {
            GitStoreEvent::ActiveRepositoryChanged(_)
            | GitStoreEvent::RepositoryAdded
            | GitStoreEvent::RepositoryUpdated(
                _,
                RepositoryEvent::HeadChanged | RepositoryEvent::BranchListChanged,
                _,
            ) => this.update_worktree(cx),
            GitStoreEvent::RepositoryUpdated(_, RepositoryEvent::StatusesChanged, _) => cx.notify(),
            _ => {}
        });
        let mut this = Self {
            panel,
            workspace,
            project,
            worktree: None,
            commits: None,
            count_task: Task::ready(()),
            _subscription: subscription,
        };
        this.update_worktree(cx);
        this
    }

    fn update_worktree(&mut self, cx: &mut Context<Self>) {
        self.worktree = self
            .project
            .read(cx)
            .active_repository(cx)
            .and_then(|repository| BranchWorktree::of(&repository, cx));
        cx.notify();
        let Some((worktree, branch)) = self
            .worktree
            .as_ref()
            .and_then(|worktree| Some((worktree, worktree.branch(cx)?)))
        else {
            self.commits = None;
            return;
        };
        let commits = worktree.repository.update(cx, |repository, _| {
            repository.commits_only_on(branch.to_string())
        });
        self.count_task = cx.spawn(async move |this, cx| {
            let commits = match commits.await {
                Ok(Ok(commits)) => commits.map(|commits| commits.len()),
                _ => None,
            };
            this.update(cx, |this, cx| {
                this.commits = commits;
                cx.notify();
            })
            .ok();
        });
    }

    /// Says how much work is in the worktree, such as “2 commits, 1 uncommitted file”.
    fn summary(&self, uncommitted: usize) -> Option<String> {
        let commits = match self.commits {
            None | Some(0) => None,
            Some(1) => Some("1 commit".to_string()),
            Some(count) => Some(format!("{count} commits")),
        };
        let files = match uncommitted {
            0 => None,
            1 => Some("1 uncommitted file".to_string()),
            count => Some(format!("{count} uncommitted files")),
        };
        match (commits, files) {
            (Some(commits), Some(files)) => Some(format!("{commits}, {files}")),
            (commits, files) => commits.or(files),
        }
    }

    fn remove(
        panel: &WeakEntity<AgentPanel>,
        worktree: &BranchWorktree,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let working = panel
            .upgrade()
            .map(|panel| {
                let id = panel.entity_id();
                let registry = panel.read(cx).registry.clone();
                let sessions = registry.read(cx).sessions_of(id);
                sessions
                    .iter()
                    .filter(|session| session.is_working())
                    .map(|session| session.handle.thread.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let count = working.len();
        let panel = panel.clone();
        let stop = move |cx: &mut App| {
            panel.update(cx, |panel, cx| panel.stop_all(cx)).ok();
        };
        worktree.remove(count, stop, workspace, window, cx);
    }

    fn render_menu(
        &self,
        worktree: &BranchWorktree,
        uncommitted: usize,
    ) -> impl IntoElement + use<> {
        let summary = self.summary(uncommitted);
        let (worktree, workspace, panel) =
            (worktree.clone(), self.workspace.clone(), self.panel.clone());
        PopoverMenu::new("finish-worktree")
            .anchor(Anchor::TopRight)
            .trigger_with_tooltip(
                Button::new("finish-worktree-trigger", "Finish")
                    .label_size(LabelSize::Small)
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                Tooltip::text("Compare, Merge or Remove the Worktree"),
            )
            .menu(move |window, cx| {
                let on = |action: fn(
                    &BranchWorktree,
                    &mut Workspace,
                    &mut Window,
                    &mut Context<Workspace>,
                )| {
                    let (worktree, workspace) = (worktree.clone(), workspace.clone());
                    move |window: &mut Window, cx: &mut App| {
                        workspace
                            .update(cx, |workspace, cx| action(&worktree, workspace, window, cx))
                            .ok();
                    }
                };
                let base = match &worktree.origin.branch {
                    Some(branch) => branch.clone(),
                    None => worktree.origin.commit.chars().take(7).collect(),
                };
                let has_branch = worktree.origin.branch.is_some();
                let summary = summary.clone();
                let remove = {
                    let (worktree, workspace) = (worktree.clone(), workspace.clone());
                    let panel = panel.clone();
                    move |window: &mut Window, cx: &mut App| {
                        workspace
                            .update(cx, |workspace, cx| {
                                Self::remove(&panel, &worktree, workspace, window, cx)
                            })
                            .ok();
                    }
                };
                Some(ContextMenu::build(window, cx, |menu, _, _| {
                    menu.when_some(summary, |menu, summary| menu.header(summary))
                        .entry(
                            format!("Show Changes Since {base}"),
                            None,
                            on(BranchWorktree::show_changes),
                        )
                        .when(uncommitted > 0, |menu| {
                            menu.entry(
                                "Commit Changes…",
                                None,
                                on(|_, workspace, window, cx| {
                                    BranchWorktree::show_uncommitted_changes(workspace, window, cx)
                                }),
                            )
                        })
                        .separator()
                        .item(
                            ContextMenuEntry::new(format!("Merge into {base}…"))
                                .disabled(!has_branch)
                                .handler(on(BranchWorktree::merge)),
                        )
                        .entry(
                            "Show Original Window",
                            None,
                            on(BranchWorktree::show_origin),
                        )
                        .separator()
                        .entry("Remove Worktree and Branch…", None, remove)
                }))
            })
    }
}

impl Render for WorktreeBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(worktree) = &self.worktree else {
            return div().into_any_element();
        };
        let branch = worktree.branch(cx).unwrap_or_else(|| "No branch".into());
        let base = worktree.origin.branch.clone();
        let uncommitted = worktree.uncommitted_files(cx).len();
        let summary = self.summary(uncommitted);
        let folder = worktree
            .repository
            .read(cx)
            .work_directory_abs_path
            .display()
            .to_string();
        let details = [
            base.as_ref()
                .map(|base| format!("Made from {base} for {branch}")),
            summary.clone(),
            Some(folder),
        ];
        let details = details.into_iter().flatten().collect::<Vec<_>>().join("\n");
        h_flex()
            .w_full()
            .flex_none()
            .h(rems_from_px(30_f32))
            .pl_3()
            .pr_1p5()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                h_flex()
                    .id("worktree-details")
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::GitWorktree)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        div()
                            .min_w(rems_from_px(60_f32))
                            .child(Label::new(branch).size(LabelSize::Small).truncate()),
                    )
                    .children(summary.map(|summary| -> AnyElement {
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Label::new(summary)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            )
                            .into_any_element()
                    }))
                    .tooltip(Tooltip::text(details)),
            )
            .child(self.render_menu(worktree, uncommitted))
            .into_any_element()
    }
}

impl AgentPanel {
    /// Stops all sessions that are working in this window.
    fn stop_all(&mut self, cx: &mut Context<Self>) {
        for thread in &self.threads {
            thread.update(cx, |thread, cx| {
                thread.queue.clear();
                if thread.is_running(cx) {
                    thread.cancel_turn(cx);
                }
            });
        }
    }
}
