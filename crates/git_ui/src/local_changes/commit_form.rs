//! Writes the message of a commit and creates it.
//!
//! The Git panel keeps the draft of every repository while the app is closed.

use super::render_context_menu;
use crate::{
    git_operations::GitContext,
    git_panel::{GitPanel, commit_title_exceeds_limit},
    git_panel_settings::GitPanelSettings,
};
use anyhow::{Context as _, Result, bail};
use askpass::AskPassDelegate;
use editor::{Editor, EditorEvent, MinimapVisibility};
use futures::{FutureExt as _, future::Shared};
use git::repository::CommitOptions;
use git_ui_core::askpass_modal::AskPassModal;
use gpui::{
    Action as _, ClickEvent, Context, DismissEvent, Entity, Focusable as _, Pixels, Point,
    SharedString, Subscription, Task, TextStyleRefinement, Window,
};
use language::{Buffer, BufferEvent};
use settings::{CurrentLineHighlight, Settings as _};
use theme_settings::ThemeSettings;
use ui::{
    ButtonLike, Checkbox, ContextMenu, ContextMenuEntry, ElevationIndex, PopoverMenu, SplitButton,
    Tooltip, prelude::*,
};
use util::ResultExt as _;

const RECENT_MESSAGE_COUNT: usize = 15;
const MAX_RECENT_MESSAGE_LENGTH: usize = 60;

pub(super) struct CommitForm {
    git: GitContext,
    /// Missing until it is loaded.
    message: Option<Entity<Buffer>>,
    pub(super) subject: Entity<Editor>,
    pub(super) description: Entity<Editor>,
    /// While the last commit is being amended, the message that the user was writing before. The
    /// Git panel keeps this instead if it shows the same repository, so that both agree.
    draft: Option<String>,
    /// The commit that was the last one when amending started.
    amended_commit: Option<SharedString>,
    /// Says whether files were staged or unstaged, which has to be done before committing.
    index_updates: Vec<Shared<Task<bool>>>,
    staged_count: usize,
    has_conflicts: bool,
    pending_commit: Option<Task<()>>,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    message_subscription: Option<Subscription>,
    panel_subscription: Option<Subscription>,
    _subscriptions: [Subscription; 2],
}

impl CommitForm {
    pub(super) fn new(git: GitContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subject = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text_style_refinement(crate::filter_field::field_text_style(cx));
            editor
        });
        let description = cx.new(|cx| {
            let mut editor = Editor::multi_line(window, cx);
            editor.set_placeholder_text("Description", window, cx);
            editor.set_show_gutter(false, cx);
            editor.set_show_wrap_guides(false, cx);
            editor.set_show_indent_guides(false, cx);
            editor.set_minimap_visibility(MinimapVisibility::Disabled, window, cx);
            editor.set_use_autoclose(false);
            editor.set_soft_wrap();
            editor.set_show_vertical_scrollbar(false, cx);
            editor.set_current_line_highlight(Some(CurrentLineHighlight::None));
            editor
        });
        let subscriptions = [&subject, &description].map(|editor| {
            cx.subscribe(editor, |this, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.save_message(cx);
                    cx.notify();
                }
            })
        });
        cx.defer_in(window, |this, window, cx| this.load_message(window, cx));
        Self {
            git,
            message: None,
            subject,
            description,
            draft: None,
            amended_commit: None,
            index_updates: Vec::new(),
            staged_count: 0,
            has_conflicts: false,
            pending_commit: None,
            context_menu: None,
            message_subscription: None,
            panel_subscription: None,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn set_changes(
        &mut self,
        staged_count: usize,
        has_conflicts: bool,
        cx: &mut Context<Self>,
    ) {
        self.staged_count = staged_count;
        self.has_conflicts = has_conflicts;
        cx.notify();
    }

    /// Makes the next commit wait until the index is updated.
    pub(super) fn wait_for_index(&mut self, update: Shared<Task<bool>>) {
        self.index_updates
            .retain(|update| update.clone().now_or_never().is_none());
        self.index_updates.push(update);
    }

    /// Remembers which commit is being amended. The Git panel can start and end this too.
    fn track_amended_commit(&mut self, cx: &App) {
        if !self.is_amending(cx) {
            self.amended_commit = None;
        } else if self.amended_commit.is_none() {
            self.amended_commit = self.last_commit(cx);
        }
    }

    fn load_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repository), Some(workspace)) =
            (self.git.repository.upgrade(), self.git.workspace.upgrade())
        else {
            return;
        };
        self.panel_subscription = self.git_panel(cx).map(|panel| {
            cx.observe(&panel, |this, _, cx| {
                this.track_amended_commit(cx);
                cx.notify();
            })
        });
        self.track_amended_commit(cx);
        let project = workspace.read(cx).project().read(cx);
        let languages = project.languages().clone();
        let buffer_store = project.buffer_store().clone();
        cx.spawn_in(window, async move |this, cx| {
            let open = repository.update(cx, |repository, cx| {
                repository.open_commit_buffer(Some(languages), buffer_store.clone(), cx)
            });
            let buffer = match open.await {
                Ok(buffer) => buffer,
                Err(error) => {
                    log::warn!("could not open the commit message with its language: {error:#}");
                    let open = repository.update(cx, |repository, cx| {
                        repository.open_commit_buffer(None, buffer_store, cx)
                    });
                    open.await?
                }
            };
            let Some(buffer) = buffer else {
                return Ok(());
            };
            this.update_in(cx, |this, window, cx| this.set_buffer(buffer, window, cx))
        })
        .detach_and_log_err(cx);
    }

    fn set_buffer(&mut self, buffer: Entity<Buffer>, window: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.subscribe_in(&buffer, window, |this, _, event, window, cx| {
            if matches!(event, BufferEvent::Edited { .. }) {
                this.show_message(window, cx);
            }
        });
        self.message_subscription = Some(subscription);
        let language = buffer.read(cx).language().cloned();
        if let Some(description) = self.description.read(cx).buffer().read(cx).as_singleton() {
            description.update(cx, |buffer, cx| buffer.set_language(language, cx));
        }
        let is_empty = buffer.read(cx).is_empty();
        self.message = Some(buffer);
        if is_empty {
            self.save_message(cx);
        } else {
            self.show_message(window, cx);
        }
    }

    /// Whether the editors contain what the buffer says. Neither side is changed if they do, as
    /// they would answer each other forever otherwise.
    fn is_message_shown(&self, message: &str, cx: &App) -> bool {
        let (subject, description) = split_message(message);
        self.subject.read(cx).text(cx) == subject
            && self.description.read(cx).text(cx) == description
    }

    fn save_message(&mut self, cx: &mut Context<Self>) {
        let Some(buffer) = self.message.clone() else {
            return;
        };
        if !self.is_message_shown(&buffer.read(cx).text(), cx) {
            let message = join_message(
                &self.subject.read(cx).text(cx),
                &self.description.read(cx).text(cx),
            );
            buffer.update(cx, |buffer, cx| {
                buffer.set_text(message, cx);
            });
        }
    }

    fn show_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(buffer) = &self.message {
            let message = buffer.read(cx).text();
            self.show_text(&message, window, cx);
        }
    }

    fn show_text(&mut self, message: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (subject, description) = split_message(message);
        for (editor, text) in [(&self.subject, subject), (&self.description, description)] {
            editor.update(cx, |editor, cx| {
                if editor.text(cx) != text {
                    editor.set_text(text, window, cx);
                }
            });
        }
        cx.notify();
    }

    fn message(&self, cx: &App) -> String {
        match &self.message {
            Some(buffer) => buffer.read(cx).text(),
            None => join_message(
                &self.subject.read(cx).text(cx),
                &self.description.read(cx).text(cx),
            ),
        }
    }

    pub(super) fn set_message(
        &mut self,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(buffer) = self.message.clone() {
            buffer.update(cx, |buffer, cx| {
                buffer.set_text(message, cx);
            });
        }
        self.show_text(message, window, cx);
    }

    /// The message as it is committed.
    pub(super) fn commit_message(&self, cx: &App) -> String {
        let subject = self.subject.read(cx).text(cx);
        let description = self.description.read(cx).text(cx);
        join_message(subject.trim(), description.trim_end())
    }

    pub(super) fn is_amending(&self, cx: &App) -> bool {
        self.draft.is_some()
            || self
                .git_panel(cx)
                .is_some_and(|panel| panel.read(cx).amend_pending())
    }

    pub(super) fn set_amending(
        &mut self,
        is_amending: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_amending == self.is_amending(cx) || self.pending_commit.is_some() {
            return;
        }
        if !is_amending {
            self.stop_amending(window, cx);
            return;
        }
        let Some(last_message) = self.last_message(cx) else {
            return;
        };
        if let Some(panel) = self.git_panel(cx) {
            panel.update(cx, |panel, cx| panel.toggle_amend_pending(cx));
        } else {
            self.draft = Some(self.message(cx));
        }
        self.set_message(last_message.trim_end(), window, cx);
        self.track_amended_commit(cx);
    }

    /// Puts back what was written before.
    fn stop_amending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.git_panel(cx) {
            panel.update(cx, |panel, cx| panel.set_amend_pending(false, cx));
        }
        if let Some(draft) = self.draft.take() {
            self.set_message(&draft, window, cx);
        }
        self.track_amended_commit(cx);
    }

    fn last_commit(&self, cx: &App) -> Option<SharedString> {
        let repository = self.git.repository.upgrade()?;
        let commit = repository.read(cx).head_commit.as_ref()?;
        Some(commit.sha.clone())
    }

    pub(super) fn last_message(&self, cx: &App) -> Option<SharedString> {
        let repository = self.git.repository.upgrade()?;
        let commit = repository.read(cx).head_commit.as_ref()?;
        Some(commit.message.clone())
    }

    fn is_last_commit_pushed(&self, cx: &App) -> bool {
        let Some(repository) = self.git.repository.upgrade() else {
            return false;
        };
        let branch = repository.read(cx).branch.as_ref();
        let upstream = branch.and_then(|branch| branch.upstream.as_ref());
        upstream
            .and_then(|upstream| upstream.tracking.status())
            .is_some_and(|status| status.ahead == 0)
    }

    /// The message that git has prepared for the merge in progress. It is used unless another one
    /// is written.
    fn merge_message(&self, cx: &App) -> Option<SharedString> {
        if self.is_amending(cx) {
            return None;
        }
        let repository = self.git.repository.upgrade()?;
        let message = repository.read(cx).merge.message.clone()?;
        (!message.trim().is_empty()).then_some(message)
    }

    fn button_label(&self, cx: &App) -> SharedString {
        if self.is_amending(cx) {
            return "Amend Last Commit".into();
        }
        match self.staged_count {
            0 => "Commit".into(),
            1 => "Commit 1 File".into(),
            count => format!("Commit {count} Files").into(),
        }
    }

    /// Says why it is not possible to commit.
    pub(super) fn obstacle(&self, cx: &App) -> Option<&'static str> {
        let subject = self.subject.read(cx).text(cx);
        let subject = subject.trim();
        let is_amending = self.is_amending(cx);
        if self.pending_commit.is_some() {
            Some("Commit in progress")
        } else if self.has_conflicts {
            Some("Resolve the conflicts and stage them first")
        } else if is_amending
            && self.amended_commit.is_some()
            && self.amended_commit != self.last_commit(cx)
        {
            Some("The last commit is another one now. Turn Amend off and on again")
        } else if self.staged_count == 0 && !is_amending {
            Some("Nothing is staged")
        } else if subject.is_empty()
            && (self.merge_message(cx).is_none() || !self.commit_message(cx).is_empty())
        {
            Some("Write a subject first")
        } else if subject.starts_with('#') {
            Some("Git leaves out lines that start with #, so change the subject")
        } else {
            None
        }
    }

    fn git_panel(&self, cx: &App) -> Option<Entity<GitPanel>> {
        let panel = self
            .git
            .workspace
            .upgrade()?
            .read(cx)
            .panel::<GitPanel>(cx)?;
        let repository = self.git.repository.upgrade()?;
        let is_same = panel.read(cx).active_repository.as_ref() == Some(&repository);
        is_same.then_some(panel)
    }

    fn commit_options(&self, cx: &App) -> CommitOptions {
        let options = self
            .git_panel(cx)
            .map(|panel| panel.read(cx).commit_options())
            .unwrap_or_default();
        CommitOptions {
            amend: self.is_amending(cx),
            ..options
        }
    }

    pub(super) fn commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.obstacle(cx).is_some() {
            return;
        }
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let options = self.commit_options(cx);
        let written = self.message(cx);
        let mut message = self.commit_message(cx);
        if message.is_empty()
            && let Some(merge_message) = self.merge_message(cx)
        {
            message = merge_message.to_string();
        }
        let message = message.into();
        let askpass = self.askpass(window, cx);
        let index_updates = std::mem::take(&mut self.index_updates);
        let this = cx.entity();
        self.pending_commit = Some(cx.spawn_in(window, async move |_, cx| {
            let result = async {
                let updates = futures::future::join_all(index_updates).await;
                if updates.contains(&false) {
                    bail!("the files could not be staged or unstaged");
                }
                let receiver = repository.update(cx, |repository, cx| {
                    repository.commit(message, None, options, askpass, cx)
                });
                receiver
                    .await
                    .context("the operation was canceled")
                    .flatten()
            }
            .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_commit(result, &written, options, push, window, cx)
            })
            .log_err();
        }));
        cx.notify();
    }

    fn finish_commit(
        &mut self,
        result: Result<()>,
        written: &str,
        options: CommitOptions,
        push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_commit = None;
        cx.notify();
        if let Err(error) = result {
            self.git.show_error("commit", error, cx);
            return;
        }
        let message = self.message(cx);
        let next_message = (message.trim_end() != written.trim_end()).then_some(message);
        if options.amend && self.is_amending(cx) {
            self.stop_amending(window, cx);
            if let Some(next_message) = next_message {
                let draft = self.message(cx);
                let is_blank = next_message.trim().is_empty();
                let message = if is_blank {
                    draft
                } else {
                    join_message(&next_message, &draft)
                };
                self.set_message(&message, window, cx);
            }
        } else if next_message.is_none() {
            self.set_message("", window, cx);
        }
        let Some(panel) = self.git_panel(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            if options.no_verify && panel.skip_hooks_enabled() {
                panel.toggle_skip_hooks(&git::SkipHooks, window, cx);
            }
            if push {
                panel.push(false, false, window, cx);
            }
        });
    }

    fn askpass(&self, window: &Window, cx: &App) -> AskPassDelegate {
        let workspace = self.git.workspace.clone();
        let window = window.window_handle();
        AskPassDelegate::new_with_cancellation(
            &mut cx.to_async(),
            move |prompt, tx, cancellation, cx| {
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.toggle_modal(window, cx, |window, cx| {
                                AskPassModal::new(
                                    "git commit".into(),
                                    prompt.into(),
                                    tx,
                                    cancellation,
                                    window,
                                    cx,
                                )
                            });
                        })
                    })
                    .log_err();
            },
        )
    }

    fn show_recent_messages(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let messages = repository.update(cx, |repository, _| {
            repository.recent_messages(RECENT_MESSAGE_COUNT)
        });
        cx.spawn_in(window, async move |this, cx| {
            let messages = messages.await?;
            this.update_in(cx, |this, window, cx| match messages {
                Ok(messages) => this.deploy_recent_messages(messages, position, window, cx),
                Err(error) => this.git.show_error("git log", error, cx),
            })
        })
        .detach_and_log_err(cx);
    }

    fn deploy_recent_messages(
        &mut self,
        messages: Vec<SharedString>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let menu = menu.header("Recent Commit Messages");
            if messages.is_empty() {
                return menu.item(ContextMenuEntry::new("No Commits Yet").disabled(true));
            }
            messages.into_iter().fold(menu, |menu, message| {
                let title = message.lines().next().unwrap_or_default();
                let title = util::truncate_and_trailoff(title, MAX_RECENT_MESSAGE_LENGTH);
                let this = this.clone();
                menu.entry(title, None, move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.set_message(message.trim_end(), window, cx);
                        this.subject.focus_handle(cx).focus(window, cx);
                    })
                    .log_err();
                })
            })
        });
        menu.focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu = None;
            cx.notify();
        });
        self.context_menu = Some((menu, position, subscription));
        cx.notify();
    }

    /// Shows how many characters are left for the subject.
    fn render_counter(&self, cx: &App) -> Option<Label> {
        let limit = GitPanelSettings::get_global(cx).commit_title_max_length;
        if limit == 0 {
            return None;
        }
        let subject = self.subject.read(cx).text(cx);
        let remaining = limit as isize - subject.chars().count() as isize;
        let color = if commit_title_exceeds_limit(&subject, limit) {
            Color::Warning
        } else {
            Color::Muted
        };
        Some(
            Label::new(remaining.to_string())
                .size(LabelSize::Small)
                .color(color),
        )
    }

    fn render_subject(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_none()
            .px_2()
            .py_1()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_action(cx.listener(
                        |this, _: &editor::actions::Newline, window, cx| {
                            cx.stop_propagation();
                            this.description.focus_handle(cx).focus(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |this, _: &crate::git_panel::FocusChanges, window, cx| {
                            this.description.focus_handle(cx).focus(window, cx);
                        },
                    ))
                    .child(self.subject.clone()),
            )
            .children(self.render_counter(cx))
            .child(
                IconButton::new("recent-commit-messages", IconName::HistoryRerun)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text("Recent Commit Messages"))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.show_recent_messages(event.position(), window, cx)
                    })),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_last_commit = self.last_message(cx).is_some();
        let amends_pushed_commit = self.is_amending(cx) && self.is_last_commit_pushed(cx);
        h_flex()
            .debug_selector(|| "commit-footer".into())
            .flex_none()
            .px_2()
            .py_1()
            .gap_2()
            .justify_between()
            .border_t_1()
            .border_color(cx.theme().colors().border_variant)
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(
                        Checkbox::new("amend", self.is_amending(cx).into())
                            .label("Amend")
                            .label_size(LabelSize::Small)
                            .disabled(!has_last_commit || self.pending_commit.is_some())
                            .tooltip(Tooltip::text("Change the last commit"))
                            .on_click(cx.listener(|this, state: &ToggleState, window, cx| {
                                this.set_amending(state.selected(), window, cx);
                            })),
                    )
                    .when(amends_pushed_commit, |this| {
                        this.child(
                            Label::new("This commit is already pushed")
                                .size(LabelSize::Small)
                                .color(Color::Warning)
                                .truncate(),
                        )
                    }),
            )
            .child(SplitButton::new(
                self.render_commit_button(cx),
                self.render_commit_menu(cx).into_any_element(),
            ))
    }

    fn render_commit_button(&self, cx: &mut Context<Self>) -> ButtonLike {
        let obstacle = self.obstacle(cx);
        let color = if obstacle.is_some() {
            Color::Disabled
        } else {
            Color::Accent
        };
        let focus_handle = self.subject.focus_handle(cx);
        ButtonLike::new_rounded_left("commit")
            .layer(ElevationIndex::ModalSurface)
            .size(ButtonSize::Compact)
            .disabled(obstacle.is_some())
            .child(
                Label::new(self.button_label(cx))
                    .size(LabelSize::Small)
                    .color(color),
            )
            .tooltip(move |_, cx| match obstacle {
                Some(obstacle) => Tooltip::simple(obstacle, cx),
                None => Tooltip::for_action_in("Commit", &git::Commit, &focus_handle, cx),
            })
            .on_click(cx.listener(|this, _, window, cx| this.commit(false, window, cx)))
    }

    fn render_commit_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let panel = self.git_panel(cx);
        let is_disabled = self.obstacle(cx).is_some() || panel.is_none();
        let options = self.commit_options(cx);
        let focus_handle = self.subject.focus_handle(cx);
        let label = if self.is_amending(cx) {
            "Amend and Push"
        } else {
            "Commit and Push"
        };
        PopoverMenu::new("commit-menu")
            .trigger(crate::render_split_button_chevron_trigger(
                "commit-menu-trigger",
                false,
            ))
            .anchor(gpui::Anchor::BottomRight)
            .menu(move |window, cx| {
                let (this, panel, focus_handle) =
                    (this.clone(), panel.clone(), focus_handle.clone());
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = menu.context(focus_handle).item(
                        ContextMenuEntry::new(label).disabled(is_disabled).handler(
                            move |window, cx| {
                                this.update(cx, |this, cx| this.commit(true, window, cx))
                                    .log_err();
                            },
                        ),
                    );
                    let Some(panel) = panel else {
                        return menu;
                    };
                    let hooks_panel = panel.clone();
                    menu.separator()
                        .toggleable_entry(
                            "Sign Off",
                            options.signoff,
                            IconPosition::End,
                            Some(git::Signoff.boxed_clone()),
                            move |window, cx| {
                                panel.update(cx, |panel, cx| {
                                    panel.toggle_signoff_enabled(&git::Signoff, window, cx)
                                })
                            },
                        )
                        .toggleable_entry(
                            "Skip Hooks Once",
                            options.no_verify,
                            IconPosition::End,
                            Some(git::SkipHooks.boxed_clone()),
                            move |window, cx| {
                                hooks_panel.update(cx, |panel, cx| {
                                    panel.toggle_skip_hooks(&git::SkipHooks, window, cx)
                                })
                            },
                        )
                }))
            })
    }
}

impl Render for CommitForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text_style = TextStyleRefinement {
            font_family: Some(ThemeSettings::get_global(cx).ui_font.family.clone()),
            font_size: Some(TextSize::Small.pixels(cx).into()),
            ..Default::default()
        };
        self.description
            .update(cx, |editor, _| editor.set_text_style_refinement(text_style));
        let merge_message = self.merge_message(cx);
        let placeholder = merge_message
            .as_ref()
            .and_then(|message| message.lines().next())
            .unwrap_or("Commit subject");
        self.subject.update(cx, |editor, cx| {
            editor.set_placeholder_text(placeholder, window, cx)
        });
        v_flex()
            .key_context("CommitEditor")
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .on_action(cx.listener(|this, _: &git::Commit, window, cx| {
                this.commit(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &git::Amend, window, cx| {
                if this.is_amending(cx) {
                    this.commit(false, window, cx);
                } else {
                    this.set_amending(true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, action: &git::Signoff, window, cx| {
                if let Some(panel) = this.git_panel(cx) {
                    panel.update(cx, |panel, cx| {
                        panel.toggle_signoff_enabled(action, window, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, action: &git::SkipHooks, window, cx| {
                if let Some(panel) = this.git_panel(cx) {
                    panel.update(cx, |panel, cx| panel.toggle_skip_hooks(action, window, cx));
                }
            }))
            .child(self.render_subject(cx))
            .child(
                div()
                    .debug_selector(|| "commit-description".into())
                    .flex_1()
                    .min_h_0()
                    .pl_1()
                    .pr_2()
                    .py_1()
                    .child(self.description.clone()),
            )
            .child(self.render_footer(cx))
            .children(render_context_menu(self.context_menu.as_ref()))
    }
}

/// The first line of a message, and what comes after the blank line below it.
pub(super) fn split_message(message: &str) -> (&str, &str) {
    let (subject, rest) = message.split_once('\n').unwrap_or((message, ""));
    (subject, rest.strip_prefix('\n').unwrap_or(rest))
}

pub(super) fn join_message(subject: &str, description: &str) -> String {
    if description.is_empty() {
        subject.to_string()
    } else {
        format!("{subject}\n\n{description}")
    }
}
