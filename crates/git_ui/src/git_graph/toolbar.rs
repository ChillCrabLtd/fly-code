//! The buttons above the commits, for what is done most often with a repository.

use super::*;

const TOOLBAR_HEIGHT: Pixels = px(52.);
const BUTTON_HEIGHT: Pixels = px(44.);

/// Creates a button with its label below the icon, and an optional number next to the icon.
fn toolbar_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    count: Option<u32>,
) -> ButtonLike {
    ButtonLike::new(id).height(BUTTON_HEIGHT.into()).child(
        v_flex()
            .min_w(px(40.))
            .items_center()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(Icon::new(icon).size(IconSize::Medium))
                    .children(count.filter(|count| *count > 0).map(|count| {
                        Label::new(count.to_string())
                            .size(LabelSize::XSmall)
                            .color(Color::Accent)
                    })),
            )
            .child(
                Label::new(label)
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            ),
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
        let action_button = |id: &'static str,
                             label: &'static str,
                             icon: IconName,
                             count: Option<u32>,
                             tooltip: &'static str,
                             action: Box<dyn Action>| {
            toolbar_button(id, icon, label, count)
                .tooltip(Tooltip::for_action_title(tooltip, action.as_ref()))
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
                .child(
                    IconButton::new(
                        "toggle-refs-sidebar",
                        if self.is_sidebar_open(cx) {
                            IconName::ThreadsSidebarLeftOpen
                        } else {
                            IconName::ThreadsSidebarLeftClosed
                        },
                    )
                    .icon_size(IconSize::Medium)
                    .tooltip(Tooltip::for_action_title(
                        "Toggle Sidebar",
                        &ToggleRefsSidebar,
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_refs_sidebar(&ToggleRefsSidebar, window, cx);
                    })),
                )
                .child(action_button(
                    "toolbar-fetch",
                    "Fetch",
                    IconName::ArrowCircle,
                    None,
                    "Fetch from All Remotes",
                    git::Fetch.boxed_clone(),
                ))
                .child(action_button(
                    "toolbar-pull",
                    "Pull",
                    IconName::ArrowDown,
                    tracking.map(|tracking| tracking.behind),
                    "Pull the Current Branch",
                    git::Pull.boxed_clone(),
                ))
                .child(action_button(
                    "toolbar-push",
                    "Push",
                    IconName::ArrowUp,
                    tracking.map(|tracking| tracking.ahead),
                    "Push the Current Branch",
                    git::Push.boxed_clone(),
                ))
                .child(action_button(
                    "toolbar-stash",
                    "Stash",
                    IconName::Archive,
                    None,
                    "Stash All Changes",
                    git::StashAll.boxed_clone(),
                ))
                .child(
                    IconButton::new("toolbar-stash-menu", IconName::ChevronDown)
                        .icon_size(IconSize::XSmall)
                        .icon_color(Color::Muted)
                        .tooltip(Tooltip::text("Stash Options"))
                        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                            this.deploy_stash_menu(event.position(), window, cx);
                        })),
                )
                .child(self.render_repository_box(&repository, cx))
                .child(self.menu_button(
                    "toolbar-branch",
                    IconName::GitBranch,
                    "Branch",
                    Self::deploy_branch_menu,
                    cx,
                ))
                .child(self.menu_button(
                    "toolbar-open-in",
                    IconName::ArrowUpRight,
                    "Open in",
                    Self::deploy_open_in_menu,
                    cx,
                ))
                .child(self.menu_button(
                    "toolbar-view",
                    IconName::Eye,
                    "View",
                    Self::deploy_view_menu,
                    cx,
                )),
        )
    }

    fn menu_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        deploy: fn(&mut Self, Point<Pixels>, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        toolbar_button(id, icon, label, None).on_click(cx.listener(
            move |this, event: &ClickEvent, window, cx| {
                deploy(this, event.position(), window, cx);
            },
        ))
    }

    /// Renders the name of the repository and its branch. A click offers other branches.
    fn render_repository_box(
        &self,
        repository: &Entity<Repository>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let snapshot = repository.read(cx);
        let name = snapshot
            .work_directory_abs_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let branch = match (&snapshot.branch, &snapshot.head_commit) {
            (Some(branch), _) => branch.name().to_string(),
            (None, Some(commit)) => {
                format!("detached at {}", &commit.sha[..commit.sha.len().min(7)])
            }
            (None, None) => "no commits yet".to_string(),
        };
        let colors = cx.theme().colors();
        h_flex()
            .flex_1()
            .min_w(px(140.))
            .px_2()
            .justify_center()
            .child(
                v_flex()
                    .id("toolbar-repository")
                    .w_full()
                    .max_w(px(420.))
                    .h(px(40.))
                    .px_2()
                    .justify_center()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(colors.element_background)
                    .hover(|style| style.bg(colors.element_hover))
                    .tooltip(Tooltip::for_action_title(
                        "Switch to or Create a Branch",
                        &flycode_actions::git::Branch,
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dispatch_to_repository(&flycode_actions::git::Branch, window, cx);
                    }))
                    .child(
                        Label::new(name)
                            .size(LabelSize::Small)
                            .weight(FontWeight::BOLD)
                            .truncate(),
                    )
                    .child(
                        h_flex()
                            .max_w_full()
                            .gap_1()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .child(
                                Label::new(branch)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted)
                                    .truncate(),
                            )
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    ),
            )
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

    fn deploy_stash_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deploy_toolbar_menu(position, window, cx, |menu, this, _| {
            menu.item(this.menu_entry("Stash All Changes", git::StashAll))
                .item(this.menu_entry("Stash Staged Changes", git::StashStaged))
                .item(this.menu_entry("Stash Tracked Files", git::StashTracked))
                .separator()
                .item(this.menu_entry("Pop Latest Stash", git::StashPop))
                .item(this.menu_entry("Apply Latest Stash", git::StashApply))
                .item(this.menu_entry("View Stashes…", flycode_actions::git::ViewStash))
        });
    }

    fn deploy_branch_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git_context(cx);
        self.deploy_toolbar_menu(position, window, cx, |menu, this, graph| {
            let workflow_entry =
                |label: &'static str, build_menu: BuildWorkflowMenu, graph: WeakEntity<Self>| {
                    ContextMenuEntry::new(label).handler(move |window, cx| {
                        graph
                            .update(cx, |this, cx| {
                                this.deploy_workflow_menu(position, build_menu, window, cx);
                            })
                            .log_err();
                    })
                };
            menu.entry("New Branch…", None, move |window, cx| {
                if let Some(git) = &git {
                    git.create_branch("HEAD".into(), "HEAD", window, cx);
                }
            })
            .item(this.menu_entry("New Tag…", git::CreateTagAtHead))
            .item(this.menu_entry("Switch Branch…", flycode_actions::git::Branch))
            .separator()
            .item(this.menu_entry("Merge…", crate::git_operations::MergeBranch))
            .item(this.menu_entry("Rebase…", crate::git_operations::RebaseOntoBranch))
            .item(this.menu_entry("Apply Patch…", crate::git_operations::ApplyPatch))
            .separator()
            .item(workflow_entry(
                "Git Flow…",
                git_workflow::flow_menu,
                graph.clone(),
            ))
            .item(workflow_entry("Git LFS…", git_workflow::lfs_menu, graph))
        });
    }

    fn deploy_open_in_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.get_repository(cx) else {
            return;
        };
        let path = repository.read(cx).work_directory_abs_path.to_path_buf();
        self.deploy_toolbar_menu(position, window, cx, |menu, this, _| {
            let reveal_label = ui::utils::reveal_in_file_manager_label(false);
            menu.entry(reveal_label, None, {
                let path = path.clone();
                move |_, cx| cx.reveal_path(&path)
            })
            .item(this.menu_entry(
                "Open in Terminal",
                workspace::OpenTerminal {
                    working_directory: path,
                    local: false,
                },
            ))
        });
    }

    pub(super) fn deploy_view_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_sidebar_open = self.is_sidebar_open(cx);
        let visible_count = (0..COLUMN_COUNT)
            .filter(|column| self.is_column_visible(*column))
            .count();
        self.deploy_toolbar_menu(position, window, cx, |mut menu, this, graph| {
            menu = menu.header("Columns");
            for (index, label) in COLUMN_LABELS.iter().enumerate() {
                let is_visible = this.is_column_visible(index);
                let is_disabled = is_visible && visible_count == 1;
                let graph = graph.clone();
                menu = menu.toggleable_entry_disabled_when(
                    label.to_string(),
                    is_visible,
                    is_disabled,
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
            let toggle =
                |menu: ContextMenu, label: &'static str, is_on, action: Box<dyn Action>| {
                    menu.toggleable_entry(
                        label,
                        is_on,
                        IconPosition::Start,
                        Some(action.boxed_clone()),
                        move |window, cx| window.dispatch_action(action.boxed_clone(), cx),
                    )
                };
            menu = menu.separator();
            menu = toggle(
                menu,
                "Commit Details",
                this.is_details_open,
                ToggleCommitDetails.boxed_clone(),
            );
            if this.is_path_history() {
                return menu;
            }
            menu = toggle(
                menu,
                "Sidebar",
                is_sidebar_open,
                ToggleRefsSidebar.boxed_clone(),
            );
            toggle(
                menu,
                "Lost Commits",
                this.log_source == LogSource::AllWithLostCommits,
                ToggleLostCommits.boxed_clone(),
            )
            .separator()
            .item(this.menu_entry("Statistics…", crate::statistics::ShowStatistics))
        });
    }

    /// Creates an entry that runs an action for the repository shown here.
    fn menu_entry(&self, label: &'static str, action: impl Action) -> ContextMenuEntry {
        let repository = self.git_store.downgrade();
        let repository_id = self.repo_id;
        let action = action.boxed_clone();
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

    fn deploy_toolbar_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(ContextMenu, &Self, WeakEntity<Self>) -> ContextMenu,
    ) {
        let focus_handle = self.focus_handle.clone();
        let graph = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, |menu, _, _| {
            build(menu.context(focus_handle), self, graph)
        });
        self.set_context_menu(menu, position, None, window, cx);
    }

    /// Loads how the repository uses git-flow and Git LFS, and opens a menu for it.
    fn deploy_workflow_menu(
        &mut self,
        position: Point<Pixels>,
        build_menu: BuildWorkflowMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.get_repository(cx) else {
            return;
        };
        let git = GitContext {
            repository: repository.downgrade(),
            workspace: self.workspace.clone(),
        };
        let workflow = repository.update(cx, |repository, _| repository.workflow());
        cx.spawn_in(window, async move |this, cx| {
            let workflow = workflow.await?;
            this.update_in(cx, |this, window, cx| match workflow {
                Ok(workflow) => {
                    let menu = build_menu(workflow, &git, window, cx);
                    this.set_context_menu(menu, position, None, window, cx);
                }
                Err(error) => git.show_error("git config", error, cx),
            })
        })
        .detach_and_log_err(cx);
    }
}
