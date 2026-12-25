//! The buttons above the commits, for what is done most often with a repository.

use super::*;

const TOOLBAR_HEIGHT: Pixels = px(52.);
const BUTTON_HEIGHT: Pixels = px(44.);

/// Adds the entries of a menu in the toolbar.
type AddEntries = fn(&GitGraph, ContextMenu, WeakEntity<GitGraph>, &App) -> ContextMenu;

/// Creates a button with its label below the icon, and an optional number next to the icon.
fn toolbar_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    count: Option<u32>,
    is_disabled: bool,
    is_pending: bool,
    is_compact: bool,
) -> ButtonLike {
    let color = |color| if is_disabled { Color::Disabled } else { color };
    ButtonLike::new(id).height(BUTTON_HEIGHT.into()).child(
        v_flex()
            .min_w(if is_compact { px(24.) } else { px(40.) })
            .items_center()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_0p5()
                    .child({
                        let icon = Icon::new(icon)
                            .size(IconSize::Medium)
                            .color(color(Color::Default));
                        if is_pending {
                            icon.with_rotate_animation(1).into_any_element()
                        } else {
                            icon.into_any_element()
                        }
                    })
                    .children(count.filter(|count| *count > 0).map(|count| {
                        Label::new(count.to_string())
                            .size(LabelSize::XSmall)
                            .color(Color::Accent)
                    })),
            )
            .when(!is_compact, |this| {
                this.child(
                    Label::new(label)
                        .size(LabelSize::XSmall)
                        .color(color(Color::Muted)),
                )
            }),
    )
}

impl GitGraph {
    pub(super) fn render_toolbar(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.is_path_history() {
            return None;
        }
        let repository = self.get_repository(cx)?;
        let tracking = repository
            .read(cx)
            .branch
            .as_ref()
            .and_then(|branch| branch.upstream.as_ref()?.tracking.status());
        let snapshot = repository.read(cx);
        let has_changes = snapshot.status_summary().count > 0;
        let no_remote = self
            .remote_icons
            .is_empty()
            .then_some("The repository has no remote");
        let no_branch = snapshot
            .branch
            .is_none()
            .then_some("No branch is checked out");
        let no_upstream = match &snapshot.branch {
            None => no_branch,
            Some(branch) if branch.upstream.is_none() => {
                Some("The current branch does not follow a remote one yet")
            }
            Some(_) => None,
        };
        let is_compact = self.is_compact;
        let pending = self.workspace.upgrade().and_then(|workspace| {
            let panel = workspace.read(cx).panel::<GitPanel>(cx)?;
            let panel = panel.read(cx);
            let is_same = panel.active_repository.as_ref() == Some(&repository);
            panel.pending_remote_operation().filter(|_| is_same)
        });
        let in_progress = pending.map(|pending| match pending {
            RemoteOperationKind::Fetch => "A fetch is in progress",
            RemoteOperationKind::Pull => "A pull is in progress",
            RemoteOperationKind::Push => "A push is in progress",
        });
        let remote_options = self.options_button(
            "toolbar-remote-menu",
            "Fetch, Pull and Push Options",
            Self::add_remote_entries,
            cx,
        );
        let action_button = |id: &'static str,
                             label: &'static str,
                             icon: IconName,
                             count: Option<u32>,
                             tooltip: &'static str,
                             disabled_reason: Option<&'static str>,
                             kind: Option<RemoteOperationKind>,
                             action: Box<dyn Action>| {
            let is_pending = kind.is_some() && pending == kind;
            let disabled_reason = disabled_reason.or(in_progress.filter(|_| kind.is_some()));
            let is_disabled = disabled_reason.is_some() && !is_pending;
            toolbar_button(
                id,
                if is_pending {
                    IconName::LoadCircle
                } else {
                    icon
                },
                label,
                count,
                is_disabled,
                is_pending,
                is_compact,
            )
            .map(|button| match disabled_reason {
                Some(reason) => button
                    .disabled(true)
                    .tooltip(move |_, cx| Tooltip::with_meta(tooltip, None, reason, cx)),
                None => button.tooltip(Tooltip::for_action_title(tooltip, action.as_ref())),
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.dispatch_to_repository(action.as_ref(), window, cx);
            }))
        };

        Some(
            h_flex()
                .id("git-graph-toolbar")
                .w_full()
                .h(TOOLBAR_HEIGHT)
                .flex_none()
                .px_2()
                .gap_0p5()
                .overflow_x_scroll()
                .bg(cx.theme().colors().title_bar_background)
                .border_b_1()
                .border_color(cx.theme().colors().border_variant)
                .child(action_button(
                    "toolbar-fetch",
                    "Fetch",
                    IconName::ArrowCircle,
                    None,
                    "Fetch from All Remotes",
                    no_remote,
                    Some(RemoteOperationKind::Fetch),
                    git::Fetch.boxed_clone(),
                ))
                .child(action_button(
                    "toolbar-pull",
                    "Pull",
                    IconName::ArrowDown,
                    tracking.map(|tracking| tracking.behind),
                    "Pull the Current Branch",
                    no_remote.or(no_upstream),
                    Some(RemoteOperationKind::Pull),
                    git::Pull.boxed_clone(),
                ))
                .child(action_button(
                    "toolbar-push",
                    "Push",
                    IconName::ArrowUp,
                    tracking.map(|tracking| tracking.ahead),
                    "Push the Current Branch",
                    no_remote.or(no_branch),
                    Some(RemoteOperationKind::Push),
                    git::Push.boxed_clone(),
                ))
                .child(remote_options)
                .child(action_button(
                    "toolbar-stash",
                    "Stash",
                    IconName::Archive,
                    None,
                    "Stash All Changes…",
                    (!has_changes).then_some("There are no changes to stash"),
                    None,
                    git::StashAll.boxed_clone(),
                ))
                .child(self.options_button(
                    "toolbar-stash-menu",
                    "Stash Options",
                    Self::add_stash_entries,
                    cx,
                ))
                .child(div().flex_1())
                .child(
                    toolbar_button(
                        "toolbar-search",
                        IconName::MagnifyingGlass,
                        "Search",
                        None,
                        false,
                        false,
                        is_compact,
                    )
                    .toggle_state(self.is_search_open)
                    .tooltip(Tooltip::for_action_title("Search Commits", &FocusSearch))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.is_search_open {
                            this.close_search(window, cx);
                        } else {
                            this.open_search(&FocusSearch, window, cx);
                        }
                    })),
                )
                .child(self.menu_button(
                    "toolbar-branch",
                    IconName::GitBranch,
                    "Branch",
                    Self::add_branch_entries,
                    cx,
                ))
                .child(self.menu_button(
                    "toolbar-open-in",
                    IconName::ArrowUpRight,
                    "Open In",
                    Self::add_open_in_entries,
                    cx,
                ))
                .child(self.menu_button(
                    "toolbar-view",
                    IconName::Eye,
                    "View",
                    Self::add_view_entries,
                    cx,
                )),
        )
    }

    fn menu_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        add_entries: AddEntries,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let trigger = toolbar_button(id, icon, label, None, false, false, self.is_compact);
        self.popover_button(id, label, trigger, add_entries, cx)
    }

    /// Creates a small button that offers more next to another one.
    fn options_button(
        &self,
        id: &'static str,
        tooltip: &'static str,
        add_entries: AddEntries,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let trigger = ButtonLike::new(id)
            .height(BUTTON_HEIGHT.into())
            .size(ButtonSize::None)
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            );
        self.popover_button(id, tooltip, trigger, add_entries, cx)
    }

    /// Creates a button that opens a menu below itself.
    fn popover_button<T: PopoverTrigger + ButtonCommon>(
        &self,
        id: &'static str,
        tooltip: &'static str,
        trigger: T,
        add_entries: AddEntries,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<T> {
        let graph = cx.weak_entity();
        PopoverMenu::new(SharedString::from(format!("{id}-popover")))
            .trigger_with_tooltip(trigger, Tooltip::text(tooltip))
            .anchor(Anchor::TopLeft)
            .attach(Anchor::BottomLeft)
            .offset(point(px(0.), px(2.)))
            .menu(move |window, cx| {
                graph
                    .update(cx, |this, cx| {
                        let focus_handle = this.focus_handle.clone();
                        let graph = cx.weak_entity();
                        this.load_workflow(cx);
                        ContextMenu::build(window, cx, |menu, _, cx| {
                            add_entries(this, menu.context(focus_handle), graph, cx)
                        })
                    })
                    .log_err()
            })
    }

    /// Runs an action that is about the active repository for the one shown here.
    fn dispatch_to_repository(
        &self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(repository) = self.get_repository(cx) {
            repository.update(cx, |repository, cx| {
                repository.set_as_active_repository(cx);
            });
        }
        window.dispatch_action(action.boxed_clone(), cx);
    }

    fn add_remote_entries(&self, menu: ContextMenu, _: WeakEntity<Self>, cx: &App) -> ContextMenu {
        let has_remote = !self.remote_icons.is_empty();
        let has_branch = self
            .get_repository(cx)
            .is_some_and(|repository| repository.read(cx).branch.is_some());
        let entry = |label, action: Box<dyn Action>, needs_branch: bool| {
            let is_enabled = has_remote && (has_branch || !needs_branch);
            self.boxed_menu_entry(label, action).disabled(!is_enabled)
        };
        menu.item(entry(
            "Fetch from Remote…",
            git::FetchFrom.boxed_clone(),
            false,
        ))
        .item(entry(
            "Pull with Rebase",
            git::PullRebase.boxed_clone(),
            true,
        ))
        .item(entry("Push to Remote…", git::PushTo.boxed_clone(), true))
        .separator()
        .item(entry("Force Push…", git::ForcePush.boxed_clone(), true))
    }

    fn add_stash_entries(&self, menu: ContextMenu, _: WeakEntity<Self>, cx: &App) -> ContextMenu {
        let (has_changes, has_stashes) = match self.get_repository(cx) {
            Some(repository) => {
                let repository = repository.read(cx);
                (
                    repository.status_summary().count > 0,
                    !repository.stash_entries.entries.is_empty(),
                )
            }
            None => (false, false),
        };
        let entry = |label, action: Box<dyn Action>, is_enabled: bool| {
            self.boxed_menu_entry(label, action).disabled(!is_enabled)
        };
        menu.item(entry(
            "Stash All Changes…",
            git::StashAll.boxed_clone(),
            has_changes,
        ))
        .item(entry(
            "Stash Staged Changes…",
            git::StashStaged.boxed_clone(),
            has_changes,
        ))
        .item(entry(
            "Stash Tracked Files…",
            git::StashTracked.boxed_clone(),
            has_changes,
        ))
        .separator()
        .item(entry(
            "Pop Latest Stash",
            git::StashPop.boxed_clone(),
            has_stashes,
        ))
        .item(entry(
            "Apply Latest Stash",
            git::StashApply.boxed_clone(),
            has_stashes,
        ))
        .item(entry(
            "View Stashes…",
            flycode_actions::git::ViewStash.boxed_clone(),
            has_stashes,
        ))
    }

    fn add_branch_entries(
        &self,
        menu: ContextMenu,
        graph: WeakEntity<Self>,
        cx: &App,
    ) -> ContextMenu {
        let Some(git) = self.git_context(cx) else {
            return menu;
        };
        let can_create_pull_request = self.get_repository(cx).is_some_and(|repository| {
            crate::git_panel::pull_request_url(repository.read(cx), cx).is_ok()
        });
        let workflow = move |cx: &App| {
            let workflow = graph.read_with(cx, |graph, _| graph.workflow.clone());
            workflow.unwrap_or_default()
        };
        menu.entry("New Branch…", None, {
            let git = git.clone();
            move |window, cx| git.create_branch("HEAD".into(), "HEAD", window, cx)
        })
        .item(self.menu_entry("New Tag…", git::CreateTagAtHead))
        .separator()
        .item(self.menu_entry("Merge…", crate::git_operations::MergeBranch))
        .item(self.menu_entry("Rebase…", crate::git_operations::RebaseOntoBranch))
        .item(self.menu_entry("Apply Patch…", crate::git_operations::ApplyPatch))
        .separator()
        .item(self.menu_entry(
            "Compare with Branch…",
            crate::branch_diff::CompareWithBranch,
        ))
        .item(
            self.menu_entry(
                "Create Pull Request",
                flycode_actions::git::CreatePullRequest,
            )
            .disabled(!can_create_pull_request),
        )
        .separator()
        .submenu("Git Flow", {
            let (git, workflow) = (git.clone(), workflow.clone());
            move |menu, _, cx| git_workflow::add_flow_entries(menu, workflow(cx), &git, cx)
        })
        .submenu("Git LFS", move |menu, _, cx| {
            git_workflow::add_lfs_entries(menu, workflow(cx), &git)
        })
    }

    fn add_open_in_entries(&self, menu: ContextMenu, _: WeakEntity<Self>, cx: &App) -> ContextMenu {
        let Some(repository) = self.get_repository(cx) else {
            return menu;
        };
        let path = repository.read(cx).work_directory_abs_path.to_path_buf();
        menu.entry(ui::utils::reveal_in_file_manager_label(false), None, {
            let path = path.clone();
            move |_, cx| cx.reveal_path(&path)
        })
        .item(self.menu_entry(
            "Open in Terminal",
            workspace::OpenTerminal {
                working_directory: path,
                local: false,
            },
        ))
    }

    fn add_view_entries(
        &self,
        mut menu: ContextMenu,
        graph: WeakEntity<Self>,
        _: &App,
    ) -> ContextMenu {
        menu = menu.header("Columns");
        for (index, label) in COLUMN_LABELS.iter().enumerate().skip(1) {
            let graph = graph.clone();
            menu = menu.toggleable_entry(
                label.to_string(),
                self.is_column_visible(index),
                IconPosition::Start,
                None,
                move |_, cx| {
                    graph
                        .update(cx, |this, cx| {
                            this.toggle_column_visibility(index, cx);
                            cx.notify();
                        })
                        .log_err();
                },
            );
        }
        let toggle = |menu: ContextMenu, label: &'static str, is_on, action: Box<dyn Action>| {
            menu.toggleable_entry(
                label,
                is_on,
                IconPosition::Start,
                Some(action.boxed_clone()),
                move |window, cx| window.dispatch_action(action.boxed_clone(), cx),
            )
        };
        menu = menu.separator().header("Show");
        menu = toggle(
            menu,
            "Commit Details",
            self.is_details_open,
            ToggleCommitDetails.boxed_clone(),
        );
        menu = toggle(
            menu,
            "Lost Commits",
            self.log_source == LogSource::AllWithLostCommits,
            ToggleLostCommits.boxed_clone(),
        );
        let has_merges = self.history.foldable_merges().next().is_some();
        let has_folded_merges = !self.folded_merges.is_empty();
        menu.separator()
            .item(
                self.menu_entry("Fold All Merges", FoldAllMerges)
                    .disabled(!has_merges),
            )
            .item(
                self.menu_entry("Unfold All Merges", UnfoldAllMerges)
                    .disabled(!has_folded_merges),
            )
            .separator()
            .item(self.menu_entry("Statistics…", crate::statistics::ShowStatistics))
    }

    /// Creates an entry that runs an action for the repository shown here.
    fn menu_entry(&self, label: &'static str, action: impl Action) -> ContextMenuEntry {
        self.boxed_menu_entry(label, action.boxed_clone())
    }

    fn boxed_menu_entry(&self, label: &'static str, action: Box<dyn Action>) -> ContextMenuEntry {
        let repository = self.git_store.downgrade();
        let repository_id = self.repo_id;
        ContextMenuEntry::new(label)
            .action(action.boxed_clone())
            .handler(move |window, cx| {
                let repository = repository
                    .upgrade()
                    .and_then(|store| store.read(cx).repositories().get(&repository_id).cloned());
                if let Some(repository) = repository {
                    repository.update(cx, |repository, cx| {
                        repository.set_as_active_repository(cx);
                    });
                }
                window.dispatch_action(action.boxed_clone(), cx);
            })
    }

    /// Loads how the repository uses git-flow and Git LFS, for the menus about them.
    fn load_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.get_repository(cx) else {
            return;
        };
        let workflow = repository.update(cx, |repository, _| repository.workflow());
        self.workflow_task = cx.spawn(async move |this, cx| {
            if let Some(workflow) = workflow.await.ok().and_then(|workflow| workflow.log_err()) {
                this.update(cx, |this, _| this.workflow = workflow).ok();
            }
        });
    }
}
