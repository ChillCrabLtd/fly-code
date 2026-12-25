//! Menus for git-flow and Git LFS.

use crate::git_operations::GitContext;
use git::operation::{FlowKind, FlowOperation, GitOperation, LfsOperation, Workflow};
use gpui::{App, SharedString, Window};
use ui::{ContextMenu, ContextMenuEntry};

pub(crate) fn add_flow_entries(
    mut menu: ContextMenu,
    workflow: Workflow,
    git: &GitContext,
    cx: &App,
) -> ContextMenu {
    let git = git.clone();
    let Some(config) = workflow.flow else {
        return menu.entry("Initialize Git Flow…", None, move |window, cx| {
            initialize_flow(&git, window, cx)
        });
    };
    for kind in FlowKind::ALL {
        let git = git.clone();
        let title = format!("Start {}", kind.label());
        menu = menu.entry(format!("{title}…"), None, move |window, cx| {
            git.ask_for_name(
                title.clone(),
                "",
                window,
                cx,
                move |name, git, window, cx| {
                    let operation = GitOperation::Flow(FlowOperation::Start { kind, name });
                    git.run(operation, window, cx).detach();
                },
            );
        });
    }

    menu = menu.separator();
    let current_branch = git.current_branch(cx);
    let mut branches = git.local_branches(cx);
    branches.sort_by_key(|branch| Some(branch) != current_branch.as_ref());
    let mut has_branches = false;
    for branch in branches {
        let Some((kind, name)) = config.parse_branch(&branch) else {
            continue;
        };
        has_branches = true;
        let (name, git) = (name.to_string(), git.clone());
        let targets = match kind {
            FlowKind::Feature => format!("“{}”", config.develop),
            FlowKind::Release | FlowKind::Hotfix => {
                format!("“{}” and “{}”", config.main, config.develop)
            }
        };
        menu = menu.entry(
            format!("Finish “{branch}”…"),
            None,
            move |window, cx| {
                git.run_if_confirmed(
                    &format!("Finish “{branch}”?"),
                    &format!("The branch is merged into {targets}, and then deleted."),
                    "Finish",
                    GitOperation::Flow(FlowOperation::Finish {
                        kind,
                        name: name.clone(),
                    }),
                    window,
                    cx,
                )
                .detach();
            },
        );
    }
    if !has_branches {
        menu = menu.item(ContextMenuEntry::new("No Branches to Finish").disabled(true));
    }
    menu
}

fn initialize_flow(git: &GitContext, window: &mut Window, cx: &mut App) {
    let branches = git.local_branches(cx);
    let main = ["main", "master"]
        .into_iter()
        .map(SharedString::from)
        .find(|name| branches.contains(name))
        .or_else(|| git.current_branch(cx));
    let Some(main) = main else {
        let error = anyhow::anyhow!("the repository has no branch yet");
        git.show_error("Git flow", error, cx);
        return;
    };
    let title = format!("Git Flow: Development Branch next to “{main}”");
    git.ask_for_name(
        title,
        "develop",
        window,
        cx,
        move |develop, git, window, cx| {
            let operation = GitOperation::Flow(FlowOperation::Initialize {
                main: main.to_string(),
                develop,
            });
            git.run(operation, window, cx).detach();
        },
    );
}

pub(crate) fn add_lfs_entries(
    menu: ContextMenu,
    workflow: Workflow,
    git: &GitContext,
) -> ContextMenu {
    let git = git.clone();
    let run = |operation: LfsOperation| {
        let git = git.clone();
        move |window: &mut Window, cx: &mut App| {
            git.run(GitOperation::Lfs(operation.clone()), window, cx)
                .detach();
        }
    };
    let mut menu = menu
        .entry("Track Pattern…", None, {
            let git = git.clone();
            move |window, cx| track_pattern(&git, window, cx)
        })
        .entry("Pull Files", None, run(LfsOperation::Pull))
        .entry("Prune Old Files", None, run(LfsOperation::Prune))
        .entry(
            "Install in This Repository",
            None,
            run(LfsOperation::Install),
        );
    if !workflow.lfs_patterns.is_empty() {
        menu = menu.separator().header("Tracked Patterns");
    }
    for pattern in workflow.lfs_patterns {
        let operation = LfsOperation::Untrack {
            pattern: pattern.to_string(),
        };
        menu = menu.entry(format!("Stop Tracking “{pattern}”"), None, run(operation));
    }
    menu
}

fn track_pattern(git: &GitContext, window: &mut Window, cx: &mut App) {
    let title = "Track Files with Git LFS";
    git.ask_for_text(title, "*.psd", window, cx, |pattern, git, window, cx| {
        let operation = GitOperation::Lfs(LfsOperation::Track { pattern });
        git.run(operation, window, cx).detach();
    });
}
