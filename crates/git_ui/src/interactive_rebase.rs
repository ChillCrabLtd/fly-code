//! Lets the user reorder, combine, reword and drop the commits at the end of a branch.

use crate::git_operations::{GitContext, list_names, operation_name, success_message};
use anyhow::{Context as _, Result};
use editor::{Editor, EditorEvent, actions::Newline};
use git::operation::{GitOperation, RebaseAction, RebaseCommit, RebaseStep};
use gpui::{
    App, ClickEvent, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, PromptLevel, ScrollStrategy, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, uniform_list,
};
use menu::{Cancel, Confirm, SelectFirst, SelectLast, SelectNext, SelectPrevious};
use std::ops::Range;
use ui::{
    ContextMenu, DropdownMenu, DropdownStyle, ListItem, ListItemSpacing, Tooltip, prelude::*,
};
use util::ResultExt as _;
use workspace::ModalView;

struct Row {
    commit: RebaseCommit,
    action: RebaseAction,
    /// What the user has written instead of the commit's message.
    message: Option<String>,
}

pub(crate) struct InteractiveRebaseModal {
    git: GitContext,
    /// The oldest commit that can be changed.
    from: String,
    /// The commits from new to old, like in the graph. `Squash` therefore combines a commit with
    /// the one below it.
    rows: Vec<Row>,
    selected: usize,
    is_loading: bool,
    is_running: bool,
    error: Option<SharedString>,
    message_editor: Entity<Editor>,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    _editor_subscription: Subscription,
    _load_task: Task<()>,
}

impl InteractiveRebaseModal {
    pub(crate) fn open(from: String, git: &GitContext, window: &mut Window, cx: &mut App) {
        let workspace = git.workspace.clone();
        let git = git.clone();
        workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| Self::new(from, git, window, cx));
            })
            .log_err();
    }

    fn new(from: String, git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message_editor = cx.new(|cx| {
            let mut editor = Editor::auto_height(3, 8, window, cx);
            editor.set_placeholder_text("Commit message", window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor.set_show_gutter(false, cx);
            editor
        });
        let editor_subscription = cx.subscribe(&message_editor, Self::on_editor_event);
        let commits = git
            .repository
            .update(cx, |repository, _| repository.rebase_commits(from.clone()));
        let load_task = cx.spawn_in(window, async move |this, cx| {
            let commits: Result<Vec<RebaseCommit>> =
                async { commits?.await.context("the operation was canceled")? }.await;
            this.update_in(cx, |this, window, cx| {
                this.is_loading = false;
                match commits {
                    Ok(commits) => {
                        this.rows = commits
                            .into_iter()
                            .rev()
                            .map(|commit| Row {
                                commit,
                                action: RebaseAction::Pick,
                                message: None,
                            })
                            .collect();
                        this.select(this.rows.len().saturating_sub(1), window, cx);
                    }
                    Err(error) => this.error = Some(capitalize(&format!("{error:#}"))),
                }
                cx.notify();
            })
            .log_err();
        });
        Self {
            git,
            from,
            rows: Vec::new(),
            selected: 0,
            is_loading: true,
            is_running: false,
            error: None,
            message_editor,
            focus_handle: cx.focus_handle(),
            scroll_handle: UniformListScrollHandle::new(),
            _editor_subscription: editor_subscription,
            _load_task: load_task,
        }
    }

    fn on_editor_event(
        &mut self,
        editor: Entity<Editor>,
        event: &EditorEvent,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, EditorEvent::BufferEdited) {
            return;
        }
        let text = editor.read(cx).text(cx);
        if let Some(row) = self.rows.get_mut(self.selected) {
            row.message = (text.trim_end() != row.commit.message.as_ref()).then_some(text);
            cx.notify();
        }
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        self.selected = index;
        let message = row
            .message
            .clone()
            .unwrap_or_else(|| row.commit.message.to_string());
        self.message_editor.update(cx, |editor, cx| {
            if editor.text(cx) != message {
                editor.set_text(message, window, cx);
            }
        });
        self.scroll_handle
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Moves the selected commit up or down in the list.
    fn move_selected(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = if down {
            self.selected + 1
        } else {
            self.selected.wrapping_sub(1)
        };
        if target < self.rows.len() {
            self.rows.swap(self.selected, target);
            self.select(target, window, cx);
        }
    }

    fn set_action(&mut self, index: usize, action: RebaseAction, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.action = action;
            cx.notify();
        }
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.message_editor.focus_handle(cx).is_focused(window) {
            let focus_handle = self.focus_handle.clone();
            window.focus(&focus_handle, cx);
        } else {
            cx.emit(DismissEvent);
        }
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        self.select(self.selected + 1, window, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.select(self.selected.saturating_sub(1), window, cx);
    }

    fn select_first(&mut self, _: &SelectFirst, window: &mut Window, cx: &mut Context<Self>) {
        self.select(0, window, cx);
    }

    fn select_last(&mut self, _: &SelectLast, window: &mut Window, cx: &mut Context<Self>) {
        self.select(self.rows.len().saturating_sub(1), window, cx);
    }

    fn edit_message(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let focus_handle = self.message_editor.focus_handle(cx);
        if focus_handle.is_focused(window) {
            self.message_editor.update(cx, |editor, cx| {
                editor.newline(&Newline, window, cx);
            });
        } else if !self.rows.is_empty() {
            window.focus(&focus_handle, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        if keystroke.modifiers.alt && matches!(keystroke.key.as_str(), "up" | "down") {
            self.move_selected(keystroke.key == "down", window, cx);
        } else if !keystroke.modifiers.modified() {
            let action = match keystroke.key.as_str() {
                "p" => RebaseAction::Pick,
                "e" => RebaseAction::Edit,
                "s" => RebaseAction::Squash,
                "f" => RebaseAction::Fixup,
                "d" => RebaseAction::Drop,
                "r" => return self.edit_message(&Confirm, window, cx),
                _ => return,
            };
            self.set_action(self.selected, action, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// Says why git would refuse the steps.
    fn problem(&self) -> Option<&'static str> {
        let oldest = self
            .rows
            .iter()
            .rev()
            .find(|row| row.action != RebaseAction::Drop);
        match oldest {
            None => Some("At least one commit has to stay."),
            Some(oldest) if oldest.action.joins_previous() => {
                Some("The commit at the bottom has no commit below it to be combined with.")
            }
            _ if self.rows.iter().any(|row| {
                row.action != RebaseAction::Drop
                    && row
                        .message
                        .as_ref()
                        .is_some_and(|message| message.trim().is_empty())
            }) =>
            {
                Some("A commit needs a message.")
            }
            _ => None,
        }
    }

    fn steps(&self) -> Vec<RebaseStep> {
        self.rows
            .iter()
            .rev()
            .map(|row| RebaseStep {
                action: row.action,
                commit: row.commit.sha.to_string(),
                message: row
                    .message
                    .clone()
                    .filter(|_| row.action != RebaseAction::Fixup),
            })
            .collect()
    }

    /// Starts the rebase. If it drops commits, the user is asked first.
    fn confirm_drops(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let dropped = self
            .rows
            .iter()
            .filter(|row| row.action == RebaseAction::Drop)
            .map(|row| format!("“{}”", row.commit.subject()))
            .collect::<Vec<_>>();
        if dropped.is_empty() {
            self.start(event, window, cx);
            return;
        }
        let (question, detail) = match dropped.as_slice() {
            [subject] => (
                format!("Drop the commit {subject}?"),
                "Its changes are removed from the branch.".to_string(),
            ),
            _ => (
                format!("Drop {} commits?", dropped.len()),
                format!(
                    "The changes of these commits are removed from the branch: {}.",
                    list_names(&dropped)
                ),
            ),
        };
        let response = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&detail),
            &["Drop and Rebase", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if response.await == Ok(0) {
                this.update_in(cx, |this, window, cx| {
                    this.start(&ClickEvent::default(), window, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    fn start(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_running || self.problem().is_some() {
            return;
        }
        self.is_running = true;
        self.error = None;
        cx.notify();

        let operation = GitOperation::InteractiveRebase {
            from: self.from.clone(),
            steps: self.steps(),
        };
        let name = operation_name(&operation);
        let success = success_message(&operation);
        let task = self.git.start(operation, window, cx);
        let git = self.git.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let outcome = match outcome {
                Ok(outcome) => {
                    this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
                    Ok(outcome)
                }
                Err(error) => {
                    let message = capitalize(error.to_string().trim());
                    let is_shown = this.update(cx, |this, cx| {
                        this.is_running = false;
                        this.error = Some(message);
                        cx.notify();
                    });
                    if is_shown.is_ok() {
                        return;
                    }
                    Err(error)
                }
            };
            cx.update(|cx| git.report(name, success, outcome, cx));
        })
        .detach();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter_map(|index| Some(self.render_row(index, window, cx)?.into_any_element()))
            .collect()
    }

    fn render_row(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let row = self.rows.get(index)?;
        let is_dropped = row.action == RebaseAction::Drop;
        let is_selected = index == self.selected;
        let current_action = row.action;
        let subject = match &row.message {
            Some(message) => message
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
                .into(),
            None => row.commit.subject(),
        };
        let this = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for action in RebaseAction::ALL {
                let this = this.clone();
                menu = menu.toggleable_entry(
                    action_description(action),
                    action == current_action,
                    ui::IconPosition::Start,
                    None,
                    move |_, cx| {
                        this.update(cx, |this, cx| this.set_action(index, action, cx))
                            .log_err();
                    },
                );
            }
            menu
        });
        let text_color = if is_dropped {
            Color::Disabled
        } else {
            Color::Default
        };
        Some(
            ListItem::new(("rebase-commit", index))
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(is_selected)
                .start_slot(
                    div().w(rems(5.5)).child(
                        DropdownMenu::new(("rebase-action", index), row.action.label(), menu)
                            .style(DropdownStyle::Ghost)
                            .trigger_size(ButtonSize::None),
                    ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            Label::new(row.commit.sha.chars().take(7).collect::<String>())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .buffer_font(cx),
                        )
                        .when(row.action.joins_previous(), |this| {
                            this.child(
                                Icon::new(IconName::ArrowDown)
                                    .size(IconSize::XSmall)
                                    .color(Color::Accent),
                            )
                        })
                        .child(
                            Label::new(subject)
                                .size(LabelSize::Small)
                                .color(text_color)
                                .truncate()
                                .flex_1()
                                .when(is_dropped, |label| label.strikethrough()),
                        )
                        .when(row.message.is_some() && !is_dropped, |this| {
                            this.child(
                                Label::new("Reworded")
                                    .size(LabelSize::Small)
                                    .color(Color::Accent),
                            )
                        })
                        .child(
                            Label::new(row.commit.author_name.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                )
                .end_slot(
                    h_flex()
                        .child(
                            IconButton::new(("move-up", index), IconName::ArrowUp)
                                .icon_size(IconSize::XSmall)
                                .disabled(index == 0)
                                .tooltip(Tooltip::text("Move Up (Alt-Up)"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select(index, window, cx);
                                    this.move_selected(false, window, cx);
                                })),
                        )
                        .child(
                            IconButton::new(("move-down", index), IconName::ArrowDown)
                                .icon_size(IconSize::XSmall)
                                .disabled(index + 1 == self.rows.len())
                                .tooltip(Tooltip::text("Move Down (Alt-Down)"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select(index, window, cx);
                                    this.move_selected(true, window, cx);
                                })),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(index, window, cx);
                    let focus_handle = this.focus_handle.clone();
                    window.focus(&focus_handle, cx);
                })),
        )
    }
}

fn action_description(action: RebaseAction) -> &'static str {
    match action {
        RebaseAction::Pick => "Pick: Keep the Commit",
        RebaseAction::Edit => "Edit: Stop to Change the Commit",
        RebaseAction::Squash => "Squash: Combine with the Commit Below",
        RebaseAction::Fixup => "Fixup: Squash and Discard the Message",
        RebaseAction::Drop => "Drop: Remove the Commit",
    }
}

fn capitalize(message: &str) -> SharedString {
    let mut characters = message.chars();
    match characters.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), characters.as_str()).into(),
        None => SharedString::default(),
    }
}

impl EventEmitter<DismissEvent> for InteractiveRebaseModal {}
impl ModalView for InteractiveRebaseModal {}

impl Focusable for InteractiveRebaseModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for InteractiveRebaseModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.git.current_branch(cx) {
            Some(branch) => format!("Interactive Rebase of “{branch}”"),
            None => "Interactive Rebase".to_string(),
        };
        let problem = (!self.rows.is_empty())
            .then(|| self.problem())
            .flatten()
            .map(SharedString::from);
        let has_problem = problem.is_some();
        let has_message = self
            .rows
            .get(self.selected)
            .is_some_and(|row| !matches!(row.action, RebaseAction::Drop | RebaseAction::Fixup));
        let colors = cx.theme().colors();

        v_flex()
            .key_context("InteractiveRebase")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::edit_message))
            .on_key_down(cx.listener(Self::on_key_down))
            .elevation_2(cx)
            .w(rems(52.))
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_1p5()
                    .border_b_1()
                    .border_color(colors.border_variant)
                    .child(Icon::new(IconName::GitBranch).size(IconSize::XSmall))
                    .child(Headline::new(title).size(HeadlineSize::XSmall)),
            )
            .when(self.is_loading, |this| {
                this.child(
                    div().p_3().child(
                        Label::new("Loading commits…")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
            })
            .when(!self.rows.is_empty(), |this| {
                let visible_rows = self.rows.len().clamp(3, 12);
                this.child(
                    uniform_list(
                        "rebase-commits",
                        self.rows.len(),
                        cx.processor(Self::render_rows),
                    )
                    .track_scroll(&self.scroll_handle)
                    .h(rems(1.9 * visible_rows as f32 + 0.5))
                    .py_1(),
                )
                .child({
                    let action = self.rows.get(self.selected).map(|row| row.action);
                    let label = match action {
                        Some(RebaseAction::Drop) => "The Selected Commit Is Dropped",
                        _ if !has_message => "The Message of the Selected Commit Is Not Used",
                        _ => "Message of the Selected Commit",
                    };
                    v_flex()
                        .p_3()
                        .gap_1()
                        .border_t_1()
                        .border_color(colors.border_variant)
                        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
                        .child(
                            div()
                                .p_2()
                                .border_1()
                                .border_color(colors.border)
                                .rounded_md()
                                .bg(colors.editor_background)
                                .child(
                                    div()
                                        .when(!has_message, |this| this.invisible())
                                        .child(self.message_editor.clone()),
                                ),
                        )
                })
            })
            .children(self.error.clone().or(problem).map(|message| {
                div().px_3().pb_2().pt_1().child(
                    Label::new(message)
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            }))
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(colors.border_variant)
                    .when(!self.rows.is_empty(), |this| {
                        this.child(
                            Label::new("P, E, S, F, D set the action. R edits the message.")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-rebase", "Cancel")
                            .label_size(LabelSize::Small)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(DismissEvent);
                            })),
                    )
                    .child(
                        Button::new("start-rebase", "Start Rebase")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Filled)
                            .loading(self.is_running)
                            .disabled(self.rows.is_empty() || has_problem || self.is_running)
                            .on_click(cx.listener(Self::confirm_drops)),
                    ),
            )
    }
}

#[cfg(test)]
impl InteractiveRebaseModal {
    /// Returns what happens to each commit, from new to old.
    pub(crate) fn outline(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| format!("{} {}", row.action.label(), row.commit.subject()))
            .collect()
    }

    pub(crate) fn set_message(&self, message: &str, window: &mut Window, cx: &mut App) {
        self.message_editor
            .clone()
            .update(cx, |editor, cx| editor.set_text(message, window, cx));
    }

    pub(crate) fn problem_message(&self) -> Option<&'static str> {
        self.problem()
    }

    pub(crate) fn confirm_rebase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(&ClickEvent::default(), window, cx);
    }
}
