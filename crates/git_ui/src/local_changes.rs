//! Shows what has changed since the last commit, to stage and commit it.

mod change_list;
mod commit_form;
#[cfg(test)]
mod tests;

use crate::{
    file_diff_pane::{FileDiffPane, FileDiffSource},
    file_tree::FileTreeRow,
    git_graph::open_or_reuse_graph,
    git_operations::GitContext,
    git_panel::{FocusChanges, GitPanel, GitStatusEntry},
    git_status_icon,
};
use anyhow::Result;
use change_list::{ChangeList, Side};
use commit_form::CommitForm;
use editor::{Editor, EditorEvent};
use file_icons::FileIcons;
use futures::FutureExt as _;
use git::{
    repository::{LogSource, RepoPath},
    status::{FileStatus, StatusCode, UnmergedStatusCode},
};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Deferred, DismissEvent, DragMoveEvent,
    Empty, Entity, FocusHandle, Focusable, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    Pixels, Point, PromptLevel, SharedString, Subscription, Task, Window, anchored, deferred,
    relative, uniform_list,
};
use project::{ProjectPath, git_store::RepositoryEvent};
use std::ops::Range;
use ui::{ContextMenu, ContextMenuEntry, Disclosure, Tooltip, WithScrollbar as _, prelude::*};
use util::ResultExt as _;
use workspace::notifications::DetachAndPromptErr as _;

/// All rows have the same height, as `uniform_list` needs.
const ROW_HEIGHT: Pixels = px(22.);
const INDENT: f32 = 14.;
const DIVIDER_HIT_AREA: Pixels = px(8.);

/// The lines between the parts of the view, which can be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Divider {
    /// Between the lists and the diff.
    Columns,
    /// Between the two lists.
    Lists,
    /// Between the diff and the commit form.
    Commit,
}

/// How much of the space goes to the part before a divider.
struct Splits {
    columns: f32,
    lists: f32,
    commit: f32,
}

impl Splits {
    fn drag(&mut self, divider: Divider, event: &DragMoveEvent<Divider>) {
        let bounds = event.bounds;
        let position = event.event.position;
        let horizontal = (position.x - bounds.left()) / bounds.size.width;
        let vertical = (position.y - bounds.top()) / bounds.size.height;
        match divider {
            Divider::Columns => self.columns = horizontal.clamp(0.1, 0.8),
            Divider::Lists => self.lists = vertical.clamp(0.1, 0.9),
            Divider::Commit => self.commit = vertical.clamp(0.1, 0.85),
        }
    }
}

pub(crate) struct LocalChangesView {
    git: GitContext,
    diff: Entity<FileDiffPane>,
    commit_form: Entity<CommitForm>,
    unstaged: ChangeList,
    staged: ChangeList,
    /// The list that has the selection.
    active_side: Side,
    has_shown_files: bool,
    has_changes: bool,
    is_tree: bool,
    filter: Entity<Editor>,
    splits: Splits,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl LocalChangesView {
    pub(crate) fn new(git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| FileDiffPane::new(git.clone(), window, cx));
        let commit_form = cx.new(|cx| CommitForm::new(git.clone(), window, cx));
        let filter = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Filter files…", window, cx);
            editor
        });
        let mut subscriptions =
            vec![
                cx.subscribe_in(&filter, window, |this, _, event, window, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        this.update_lists(window, cx);
                    }
                }),
            ];
        if let Some(repository) = git.repository.upgrade() {
            subscriptions.push(cx.subscribe_in(
                &repository,
                window,
                |this, _, event, window, cx| match event {
                    RepositoryEvent::StatusesChanged
                    | RepositoryEvent::HeadChanged
                    | RepositoryEvent::PendingOpsChanged { .. } => this.update_lists(window, cx),
                    RepositoryEvent::BranchListChanged
                    | RepositoryEvent::TagsChanged
                    | RepositoryEvent::StashEntriesChanged
                    | RepositoryEvent::GitWorktreeListChanged
                    | RepositoryEvent::GraphEvent(..) => {}
                },
            ));
        }
        let mut this = Self {
            git,
            diff,
            commit_form,
            unstaged: ChangeList::new(),
            staged: ChangeList::new(),
            active_side: Side::Unstaged,
            has_shown_files: false,
            has_changes: false,
            is_tree: true,
            filter,
            splits: Splits {
                columns: 0.3,
                lists: 0.5,
                commit: 0.7,
            },
            context_menu: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.update_lists(window, cx);
        this
    }

    fn list(&self, side: Side) -> &ChangeList {
        match side {
            Side::Unstaged => &self.unstaged,
            Side::Staged => &self.staged,
        }
    }

    fn list_mut(&mut self, side: Side) -> &mut ChangeList {
        match side {
            Side::Unstaged => &mut self.unstaged,
            Side::Staged => &mut self.staged,
        }
    }

    fn update_lists(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let (mut unstaged, mut staged) = (Vec::new(), Vec::new());
        {
            let repository = repository.read(cx);
            for status in repository.cached_status() {
                let file = GitStatusEntry {
                    repo_path: status.repo_path,
                    status: status.status,
                    staging: status.status.staging(),
                    diff_stat: status.diff_stat,
                };
                let staging = GitPanel::stage_status_for_entry(&file, repository);
                if staging.has_staged() {
                    staged.push(file.clone());
                }
                if staging.has_unstaged() {
                    unstaged.push(file);
                }
            }
        }
        self.has_changes = !unstaged.is_empty() || !staged.is_empty();
        let has_conflicts = unstaged.iter().any(|file| file.status.is_conflicted());
        self.commit_form.update(cx, |form, cx| {
            form.set_changes(staged.len(), has_conflicts, cx)
        });

        let filter = self.filter.read(cx).text(cx).trim().to_lowercase();
        if !filter.is_empty() {
            let matches = |file: &GitStatusEntry| {
                let path = file.repo_path.as_unix_str();
                path.to_lowercase().contains(&filter)
            };
            unstaged.retain(matches);
            staged.retain(matches);
        }
        self.unstaged.set_files(unstaged, self.is_tree);
        self.staged.set_files(staged, self.is_tree);
        if !self.has_shown_files && self.has_changes {
            self.has_shown_files = true;
            if !self.unstaged.select_first() && self.staged.select_first() {
                self.active_side = Side::Staged;
            }
        }
        self.show_selection(window, cx);
    }

    /// Shows the diff of the selected file.
    fn show_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.list(self.active_side).cursor().cloned();
        let source = path.map(|path| match self.active_side {
            Side::Unstaged => FileDiffSource::Unstaged { path },
            Side::Staged => FileDiffSource::Staged { path },
        });
        self.diff.update(cx, |diff, cx| match source {
            Some(source) => diff.show(source, window, cx),
            None => diff.clear(cx),
        });
        cx.notify();
    }

    /// Makes a list the one with the selection.
    fn activate(&mut self, side: Side) -> &mut ChangeList {
        if self.active_side != side {
            self.list_mut(self.active_side).clear_selection();
            self.active_side = side;
        }
        self.list_mut(side)
    }

    fn click_file(
        &mut self,
        side: Side,
        path: RepoPath,
        modifiers: Modifiers,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let is_plain = !modifiers.shift && !modifiers.secondary(cx);
        let list = self.activate(side);
        if is_plain && click_count > 1 && click_count.is_multiple_of(2) {
            list.select(path);
            self.move_selection(window, cx);
            return;
        }
        if modifiers.shift {
            list.extend_to(path);
        } else if is_plain {
            list.select(path);
        } else {
            list.toggle(path);
        }
        self.show_selection(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn subject(&self, cx: &App) -> String {
        self.commit_form.read(cx).subject.read(cx).text(cx)
    }

    /// Puts the cursor into the subject of the next commit.
    pub(crate) fn focus_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        let subject = self.commit_form.read(cx).subject.focus_handle(cx);
        subject.focus(window, cx);
    }

    fn click_directory(
        &mut self,
        side: Side,
        path: &SharedString,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let list = self.activate(side);
        if click_count > 1 {
            list.toggle_directory(path);
        } else {
            list.select_directory(path);
        }
        self.show_selection(window, cx);
    }

    fn move_cursor(
        &mut self,
        down: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let side = self.active_side;
        if self.list(side).files.is_empty() {
            let other = match side {
                Side::Unstaged => Side::Staged,
                Side::Staged => Side::Unstaged,
            };
            self.activate(other).select_first();
        } else {
            self.list_mut(side).move_cursor(down, extend);
        }
        self.show_selection(window, cx);
    }

    /// Moves the selected files to the other list.
    fn move_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_side;
        let files = self.list(side).selected_files();
        self.move_files(side, files, window, cx);
    }

    fn move_all(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.list(side).files.iter();
        let files = files
            .filter(|file| !file.status.is_conflicted())
            .cloned()
            .collect();
        self.move_files(side, files, window, cx);
    }

    fn move_files(
        &mut self,
        side: Side,
        files: Vec<GitStatusEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        if files.is_empty() {
            return;
        }
        let paths = files.into_iter().map(|file| file.repo_path).collect();
        let task = repository.update(cx, |repository, cx| {
            if side.is_staged() {
                repository.unstage_entries(paths, cx)
            } else {
                repository.stage_entries(paths, cx)
            }
        });
        self.update_lists(window, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            let Err(error) = task.await else {
                return true;
            };
            this.update_in(cx, |this, window, cx| {
                let name = if side.is_staged() { "reset" } else { "add" };
                this.git.show_error(name, error, cx);
                this.update_lists(window, cx);
            })
            .log_err();
            false
        });
        let task = task.shared();
        self.commit_form
            .update(cx, |form, _| form.wait_for_index(task.clone()));
        cx.background_spawn(task).detach();
    }

    /// Asks, then throws away the changes that a list shows.
    fn discard(
        &mut self,
        side: Side,
        files: Vec<GitStatusEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = files.first() else {
            return;
        };
        let discard = Discard::new(side, &files);
        let question = if files.len() == 1 {
            let name = first.repo_path.file_name().unwrap_or_default();
            format!("Discard the changes of “{name}”?")
        } else {
            format!("Discard the changes of {} files?", files.len())
        };
        let response = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&discard.detail(side)),
            &["Discard", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if response.await != Ok(0) {
                return Ok(());
            }
            let task = this.update(cx, |this, cx| this.run_discard(discard, cx))?;
            task.await
        })
        .detach_and_prompt_err("Failed to discard changes", window, cx, |error, _, _| {
            Some(error.to_string())
        });
    }

    fn run_discard(&self, discard: Discard, cx: &mut Context<Self>) -> Task<Result<()>> {
        let (Some(repository), Some(workspace)) =
            (self.git.repository.upgrade(), self.git.workspace.upgrade())
        else {
            return Task::ready(Ok(()));
        };
        let project = workspace.read(cx).project().clone();
        cx.spawn(async move |_, cx| {
            let project_paths = |paths: &[RepoPath], cx: &mut gpui::AsyncApp| {
                repository.read_with(cx, |repository, cx| {
                    paths
                        .iter()
                        .filter_map(|path| repository.repo_path_to_project_path(path, cx))
                        .collect::<Vec<ProjectPath>>()
                })
            };
            let trashed = project_paths(&discard.trashed, cx);
            let mut restored = project_paths(&discard.from_index, cx);
            restored.extend(project_paths(&discard.from_head, cx));

            let tasks = repository.update(cx, |repository, cx| {
                let mut tasks = Vec::new();
                if !discard.unstaged.is_empty() {
                    tasks.push(repository.unstage_entries(discard.unstaged, cx));
                }
                for (commit, paths) in [
                    (Some("HEAD"), discard.from_head),
                    (None, discard.from_index),
                ] {
                    if !paths.is_empty() {
                        tasks.push(repository.checkout_files(commit, paths, cx));
                    }
                }
                tasks
            });
            let results = futures::future::join_all(tasks).await;
            results.into_iter().collect::<Result<()>>()?;

            let reloads = project.update(cx, |project, cx| {
                restored
                    .iter()
                    .filter_map(|path| project.get_open_buffer(path, cx))
                    .filter(|buffer| buffer.read(cx).is_dirty())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|buffer| buffer.update(cx, |buffer, cx| buffer.reload(cx)))
                    .collect::<Vec<_>>()
            });
            futures::future::join_all(reloads).await;

            for path in trashed {
                let task = project.update(cx, |project, cx| project.trash_file(path, cx));
                if let Some(task) = task {
                    task.await?;
                }
            }
            Ok(())
        })
    }

    fn deploy_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let side = self.active_side;
        let files = self.list(side).selected_files();
        if files.is_empty() {
            return;
        }
        let this = cx.weak_entity();
        let git = self.git.clone();
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            add_file_entries(menu, side, files, this, git)
        });
        menu.focus_handle(cx).focus(window, cx);
        let subscription =
            cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
                if menu.focus_handle(cx).contains_focused(window, cx) {
                    this.focus_handle.focus(window, cx);
                }
                this.context_menu = None;
                cx.notify();
            });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        self.is_tree = !self.is_tree;
        self.unstaged.update_rows(self.is_tree);
        self.staged.update_rows(self.is_tree);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        match keystroke.key.as_str() {
            "space" if !modifiers.modified() => self.move_selection(window, cx),
            "up" | "down" if modifiers.shift => {
                self.move_cursor(keystroke.key == "down", true, window, cx)
            }
            "a" if modifiers.secondary(cx) => {
                self.list_mut(self.active_side).select_all();
                self.show_selection(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_handle.is_focused(window) {
            self.move_selection(window, cx);
        } else {
            self.focus_handle.focus(window, cx);
        }
    }

    fn render_list(
        &self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let list = self.list(side);
        let rows = uniform_list(
            side.title(),
            list.rows.len(),
            cx.processor(move |this, range, window, cx| this.render_rows(side, range, window, cx)),
        );
        v_flex()
            .size_full()
            .child(self.render_header(side, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(rows.track_scroll(&list.scroll_handle).size_full())
                    .vertical_scrollbar_for(&list.scroll_handle, window, cx),
            )
    }

    fn render_header(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.list(side);
        let action = side.action();
        h_flex()
            .flex_none()
            .px_2()
            .py_1()
            .gap_1()
            .bg(cx.theme().colors().title_bar_background)
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(Label::new(side.title()).size(LabelSize::Small))
            .child(
                Label::new(list.files.len().to_string())
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(div().flex_1())
            .child(
                Button::new(action, action)
                    .label_size(LabelSize::Small)
                    .disabled(!list.has_selection())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let files = this.list(side).selected_files();
                        this.move_files(side, files, window, cx);
                    })),
            )
            .child(
                Button::new(format!("{action}-all"), format!("{action} All"))
                    .label_size(LabelSize::Small)
                    .disabled(list.files.iter().all(|file| file.status.is_conflicted()))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.move_all(side, window, cx)),
                    ),
            )
    }

    fn render_rows(
        &mut self,
        side: Side,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_focused = self.focus_handle.is_focused(window);
        range
            .filter_map(|index| {
                let row = self.list(side).rows.get(index)?.clone();
                Some(match row {
                    FileTreeRow::Directory {
                        path,
                        name,
                        depth,
                        is_expanded,
                    } => {
                        let is_selected =
                            !is_expanded && self.list(side).is_directory_selected(&path);
                        row_container(index, depth, is_selected, is_focused, cx)
                            .child(self.render_disclosure(side, path.clone(), is_expanded, cx))
                            .child(FileIcons::folder(is_expanded, cx).size(IconSize::Small))
                            .child(Label::new(name).size(LabelSize::Small).truncate())
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.click_directory(side, &path, event.click_count(), window, cx)
                            }))
                            .into_any_element()
                    }
                    FileTreeRow::File {
                        index: file_index,
                        name,
                        depth,
                    } => {
                        let file = self.list(side).files.get(file_index)?.clone();
                        let is_selected = self.list(side).is_selected(&file.repo_path);
                        self.render_file(
                            side,
                            file,
                            name,
                            row_container(index, depth, is_selected, is_focused, cx),
                            cx,
                        )
                    }
                })
            })
            .collect()
    }

    fn render_disclosure(
        &self,
        side: Side,
        path: SharedString,
        is_expanded: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Disclosure::new("toggle", is_expanded).on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.list_mut(side).toggle_directory(&path);
            this.show_selection(window, cx);
        }))
    }

    fn render_file(
        &self,
        side: Side,
        file: GitStatusEntry,
        name: SharedString,
        row: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = side.status(file.status);
        let is_conflicted = file.status.is_conflicted();
        let icon = FileIcons::get_icon(file.repo_path.as_std_path(), cx)
            .map(Icon::from)
            .unwrap_or_else(|| Icon::new(IconName::File));
        let directory = (!self.is_tree)
            .then(|| file.repo_path.as_unix_str().rsplit_once('/'))
            .flatten()
            .map(|(directory, _)| directory.to_string());
        let path = file.repo_path;
        let right_clicked_path = path.clone();
        row.child(git_status_icon(status))
            .child(icon.size(IconSize::Small).color(Color::Muted))
            .child(
                Label::new(name)
                    .size(LabelSize::Small)
                    .when(status.is_deleted(), Label::strikethrough)
                    .when(is_conflicted, |label| label.color(Color::Conflict))
                    .truncate(),
            )
            .children(directory.map(|directory| {
                Label::new(directory)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate()
            }))
            .when(is_conflicted, |row| {
                row.child(div().flex_1()).child(
                    Label::new("Conflict")
                        .size(LabelSize::XSmall)
                        .color(Color::Conflict),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click_file(
                    side,
                    path.clone(),
                    event.modifiers(),
                    event.click_count(),
                    window,
                    cx,
                )
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let list = this.activate(side);
                    if !list.is_selected(&right_clicked_path) {
                        list.select(right_clicked_path.clone());
                    }
                    this.show_selection(window, cx);
                    this.deploy_context_menu(event.position, window, cx);
                }),
            )
            .into_any_element()
    }

    /// The line between two parts, with an area around it that is easier to hit.
    fn render_divider(&self, divider: Divider, cx: &App) -> impl IntoElement {
        let is_vertical = divider == Divider::Columns;
        let handle = div()
            .id("handle")
            .debug_selector(|| format!("divider-{divider:?}"))
            .absolute()
            .block_mouse_except_scroll()
            .map(|handle| {
                if is_vertical {
                    handle
                        .left(-DIVIDER_HIT_AREA / 2.)
                        .w(DIVIDER_HIT_AREA)
                        .h_full()
                        .cursor_col_resize()
                } else {
                    handle
                        .top(-DIVIDER_HIT_AREA / 2.)
                        .h(DIVIDER_HIT_AREA)
                        .w_full()
                        .cursor_row_resize()
                }
            })
            .on_drag(divider, |_, _, _, cx| cx.new(|_| Empty));
        div()
            .id(SharedString::from(format!("{divider:?}")))
            .relative()
            .flex_none()
            .map(|line| {
                if is_vertical {
                    line.h_full().w(px(1.))
                } else {
                    line.w_full().h(px(1.))
                }
            })
            .bg(cx.theme().colors().border)
            .child(handle)
    }

    /// Lets a divider be dragged inside of an element.
    fn track_divider(&self, element: Div, divider: Divider, cx: &mut Context<Self>) -> Div {
        element
            .on_drag_move::<Divider>(cx.listener(
                move |this, event: &DragMoveEvent<Divider>, _, cx| {
                    if *event.drag(cx) == divider {
                        this.splits.drag(divider, event);
                        cx.notify();
                    }
                },
            ))
            .on_drop::<Divider>(|_, _, _| {})
    }

    fn render_filter(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tooltip = if self.is_tree {
            "Show as List"
        } else {
            "Show as Tree"
        };
        h_flex()
            .flex_none()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(div().flex_1().min_w_0().child(self.filter.clone()))
            .child(
                IconButton::new("toggle-tree", IconName::ListTree)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .toggle_state(self.is_tree)
                    .tooltip(Tooltip::text(tooltip))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_tree(cx))),
            )
    }

    fn render_lists(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lists = v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .flex_none()
                    .h(relative(self.splits.lists))
                    .w_full()
                    .child(self.render_list(Side::Unstaged, window, cx)),
            )
            .child(self.render_divider(Divider::Lists, cx))
            .child(div().flex_1().min_h_0().w_full().child(self.render_list(
                Side::Staged,
                window,
                cx,
            )));
        v_flex()
            .key_context("LocalChanges")
            .track_focus(&self.focus_handle)
            .flex_none()
            .w(relative(self.splits.columns))
            .h_full()
            .min_w(px(230.))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|this, _: &menu::SecondaryConfirm, window, cx| {
                this.commit_form
                    .update(cx, |form, cx| form.commit(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &menu::SelectNext, window, cx| {
                this.move_cursor(true, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, window, cx| {
                this.move_cursor(false, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SelectFirst, window, cx| {
                this.list_mut(this.active_side).select_first();
                this.show_selection(window, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::SelectLast, window, cx| {
                this.list_mut(this.active_side).select_last();
                this.show_selection(window, cx);
            }))
            .on_key_down(cx.listener(Self::key_down))
            .child(self.render_filter(cx))
            .child(self.track_divider(lists, Divider::Lists, cx))
    }

    fn render_empty(&self, cx: &App) -> impl IntoElement {
        let repository = self.git.repository.upgrade();
        let last_subject = repository.and_then(|repository| {
            let commit = repository.read(cx).head_commit.as_ref()?;
            let subject = commit.message.lines().next()?;
            Some(SharedString::from(subject.to_string()))
        });
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_1()
            .child(Label::new("No local changes").color(Color::Muted))
            .children(last_subject.map(|subject| {
                div().max_w_full().px_4().child(
                    Label::new(format!("Last commit: {subject}"))
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .truncate(),
                )
            }))
    }
}

/// How to undo the changes of some files.
struct Discard {
    trashed: Vec<RepoPath>,
    from_index: Vec<RepoPath>,
    from_head: Vec<RepoPath>,
    /// New files whose staged version goes away before they are moved to the trash.
    unstaged: Vec<RepoPath>,
    has_conflicts: bool,
}

impl Discard {
    fn new(side: Side, files: &[GitStatusEntry]) -> Self {
        let mut this = Self {
            trashed: Vec::new(),
            from_index: Vec::new(),
            from_head: Vec::new(),
            unstaged: Vec::new(),
            has_conflicts: false,
        };
        for file in files {
            let path = file.repo_path.clone();
            let has_staged = file.status.staging().has_staged();
            if let FileStatus::Unmerged(status) = file.status {
                this.has_conflicts = true;
                if matches!(
                    (status.first_head, status.second_head),
                    (UnmergedStatusCode::Deleted, _)
                        | (UnmergedStatusCode::Updated, UnmergedStatusCode::Added)
                ) {
                    this.unstaged.push(path.clone());
                    this.trashed.push(path);
                } else {
                    this.from_head.push(path);
                }
            } else if is_only_untracked(file.status) {
                if side.is_staged() {
                    this.from_head.push(path);
                } else {
                    this.trashed.push(path);
                }
            } else if file.status.is_created() && (side.is_staged() || !has_staged) {
                if !file.status.is_untracked() {
                    this.unstaged.push(path.clone());
                }
                this.trashed.push(path);
            } else if side.is_staged() {
                this.from_head.push(path);
            } else {
                this.from_index.push(path);
            }
        }
        this
    }

    fn detail(&self, side: Side) -> String {
        let mut details = Vec::new();
        if side.is_staged() && !self.from_head.is_empty() {
            details.push("Both the staged and the unstaged changes are lost.");
        }
        if !self.from_index.is_empty() {
            details.push("The unstaged changes are lost.");
        }
        if self.has_conflicts {
            details.push(
                "Files with conflicts go back to the last commit, without the changes of the \
                 other side.",
            );
        }
        if !self.trashed.is_empty() {
            details.push("New files are moved to the trash.");
        }
        details.join(" ")
    }
}

/// Whether a file was removed from the index but kept on disk, as `git rm --cached` does.
fn is_only_untracked(status: FileStatus) -> bool {
    matches!(
        status,
        FileStatus::Tracked(tracked)
            if tracked.index_status == StatusCode::Deleted
                && tracked.worktree_status == StatusCode::Added
    )
}

fn row_container(
    index: usize,
    depth: usize,
    is_selected: bool,
    is_focused: bool,
    cx: &App,
) -> gpui::Stateful<Div> {
    let colors = cx.theme().colors();
    let (selected, hovered) = (colors.element_selected, colors.ghost_element_hover);
    let unfocused = colors.ghost_element_selected;
    h_flex()
        .id(index)
        .h(ROW_HEIGHT)
        .w_full()
        .pl(px(8. + depth as f32 * INDENT))
        .pr_2()
        .gap_1()
        .overflow_hidden()
        .cursor_pointer()
        .map(|row| match (is_selected, is_focused) {
            (true, true) => row.bg(selected),
            (true, false) => row.bg(unfocused),
            (false, _) => row.hover(|style| style.bg(hovered)),
        })
}

fn add_file_entries(
    menu: ContextMenu,
    side: Side,
    files: Vec<GitStatusEntry>,
    this: gpui::WeakEntity<LocalChangesView>,
    git: GitContext,
) -> ContextMenu {
    let paths = files
        .iter()
        .map(|file| file.repo_path.clone())
        .collect::<Vec<_>>();
    let are_new = files.iter().all(|file| file.status.is_created());
    let are_deleted = files.iter().all(|file| file.status.is_deleted());
    let history_path = match files.as_slice() {
        [file] if !file.status.is_created() => Some(file.repo_path.clone()),
        _ => None,
    };
    menu.entry(side.action(), None, {
        let (this, files) = (this.clone(), files.clone());
        move |window, cx| {
            this.update(cx, |this, cx| {
                this.move_files(side, files.clone(), window, cx)
            })
            .log_err();
        }
    })
    .entry("Discard Changes…", None, move |window, cx| {
        this.update(cx, |this, cx| this.discard(side, files.clone(), window, cx))
            .log_err();
    })
    .separator()
    .item(
        ContextMenuEntry::new(if paths.len() == 1 {
            "Open File"
        } else {
            "Open Files"
        })
        .disabled(are_deleted)
        .handler({
            let (git, paths) = (git.clone(), paths.clone());
            move |window, cx| open_files(&git, &paths, window, cx)
        }),
    )
    .item(
        ContextMenuEntry::new("File History")
            .disabled(history_path.is_none())
            .handler({
                let git = git.clone();
                move |window, cx| {
                    if let Some(path) = history_path.clone() {
                        open_history(&git, path, window, cx);
                    }
                }
            }),
    )
    .separator()
    .entry("Copy Path", None, {
        let (git, paths) = (git.clone(), paths.clone());
        move |_, cx| {
            if let Some(repository) = git.repository.upgrade() {
                let repository = repository.read(cx);
                let paths = paths.iter().map(|path| {
                    let path = repository.repo_path_to_abs_path(path);
                    path.to_string_lossy().into_owned()
                });
                let text = paths.collect::<Vec<_>>().join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    })
    .entry("Copy Relative Path", None, {
        let paths = paths.clone();
        move |_, cx| {
            let paths = paths.iter().map(|path| path.as_unix_str());
            let text = paths.collect::<Vec<_>>().join("\n");
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    })
    .separator()
    .item(
        ContextMenuEntry::new("Add to .gitignore")
            .disabled(!are_new)
            .handler(move |_, cx| add_to_gitignore(&git, &paths, cx)),
    )
}

fn open_files(git: &GitContext, paths: &[RepoPath], window: &mut Window, cx: &mut App) {
    let Some(repository) = git.repository.upgrade() else {
        return;
    };
    let paths = paths
        .iter()
        .filter_map(|path| repository.read(cx).repo_path_to_project_path(path, cx))
        .collect::<Vec<_>>();
    git.workspace
        .update(cx, |workspace, cx| {
            for path in paths {
                workspace
                    .open_path(path, None, true, window, cx)
                    .detach_and_prompt_err("Failed to open file", window, cx, |_, _, _| None);
            }
        })
        .log_err();
}

fn open_history(git: &GitContext, path: RepoPath, window: &mut Window, cx: &mut App) {
    let Some(repository) = git.repository.upgrade() else {
        return;
    };
    let repository_id = repository.read(cx).id;
    git.workspace
        .update(cx, |workspace, cx| {
            let git_store = workspace.project().read(cx).git_store().clone();
            open_or_reuse_graph(
                workspace,
                repository_id,
                git_store,
                LogSource::Path(path),
                None,
                window,
                cx,
            );
        })
        .log_err();
}

fn add_to_gitignore(git: &GitContext, paths: &[RepoPath], cx: &mut App) {
    let Some(repository) = git.repository.upgrade() else {
        return;
    };
    let receivers = repository.update(cx, |repository, _| {
        paths
            .iter()
            .map(|path| repository.add_path_to_gitignore(path, false))
            .collect::<Vec<_>>()
    });
    let git = git.clone();
    cx.spawn(async move |cx| {
        for receiver in receivers {
            if let Ok(Err(error)) = receiver.await {
                cx.update(|cx| git.show_error("add to .gitignore", error, cx));
            }
        }
    })
    .detach();
}

/// Shows an open menu above everything else.
fn render_context_menu(
    menu: Option<&(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
) -> Option<Deferred> {
    let (menu, position, _) = menu?;
    Some(deferred(anchored().position(*position).child(menu.clone())).with_priority(1))
}

impl Focusable for LocalChangesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LocalChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let commit_form = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.commit_form.clone());
        let above_form = div()
            .flex_none()
            .h(relative(self.splits.commit))
            .w_full()
            .overflow_hidden();
        let divider = self.render_divider(Divider::Commit, cx);
        let content = if self.has_changes {
            let right_side = v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(above_form.child(self.diff.clone()))
                .child(divider)
                .child(commit_form);
            h_flex()
                .size_full()
                .items_start()
                .child(self.render_lists(window, cx))
                .child(self.render_divider(Divider::Columns, cx))
                .child(self.track_divider(right_side, Divider::Commit, cx))
        } else {
            let parts = v_flex()
                .size_full()
                .child(
                    above_form
                        .track_focus(&self.focus_handle)
                        .child(self.render_empty(cx)),
                )
                .child(divider)
                .child(commit_form);
            self.track_divider(parts, Divider::Commit, cx)
        };
        self.track_divider(content, Divider::Columns, cx)
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(|this, _: &FocusChanges, window, cx| {
                this.focus_handle.focus(window, cx);
            }))
            .children(render_context_menu(self.context_menu.as_ref()))
    }
}
