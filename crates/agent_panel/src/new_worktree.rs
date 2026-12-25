//! Starts a session in a new worktree, so that it does not touch the files of this window.

use crate::{
    AgentPanel, View,
    composer::{Composer, Draft},
    thread_view::ThreadView,
};
use editor::{Editor, EditorEvent};
use git_ui_core::branch_worktree::{self, OpenedFolder};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, WeakEntity, Window,
};
use menu::{Cancel, Confirm};
use project::{AgentId, Project, git_store::Repository};
use std::path::Path;
use ui::{KeyBinding, prelude::*};
use util::{ResultExt as _, paths::PathExt as _};
use workspace::{DismissDecision, ModalView, Workspace};

/// Where the first message of the new session comes from.
#[derive(Clone)]
enum Source {
    /// It is still in the composer.
    Composer(Entity<Composer>),
    /// It was sent already in a session that works here. That one is stopped.
    Session(Entity<ThreadView>, Draft),
}

impl Source {
    fn draft(&self, cx: &App) -> Draft {
        match self {
            Self::Composer(composer) => composer.read(cx).draft(cx),
            Self::Session(_, draft) => draft.clone(),
        }
    }
}

/// The repository that a worktree can be made of. It needs a commit to start from.
fn worktree_source(project: &Entity<Project>, cx: &App) -> Option<Entity<Repository>> {
    let project = project.read(cx);
    if !project.is_local() {
        return None;
    }
    project
        .active_repository(cx)
        .filter(|repository| repository.read(cx).head_commit.is_some())
}

impl ThreadView {
    pub(crate) fn can_use_worktree(&self, cx: &App) -> bool {
        worktree_source(&self.project, cx).is_some()
    }
}

impl AgentPanel {
    pub(crate) fn can_use_worktree(&self, cx: &App) -> bool {
        worktree_source(&self.project, cx).is_some()
    }

    /// Asks for the name of a branch, then goes on in a worktree with what is in the composer.
    pub(crate) fn ask_for_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.is_none() {
            return;
        }
        let source = Source::Composer(self.current_composer(window, cx));
        self.open_worktree_dialog(source, window, cx);
    }

    /// Like [`Self::ask_for_worktree`], for a session that has just started to work here.
    pub(crate) fn ask_to_move_to_worktree(
        &mut self,
        thread: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = thread.read(cx).last_sent.clone() else {
            return;
        };
        self.open_worktree_dialog(Source::Session(thread, draft), window, cx);
    }

    fn open_worktree_dialog(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let repository = worktree_source(&self.project, cx);
        let panel = cx.weak_entity();
        let agent = self.agent.clone();
        window.defer(cx, move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                let (Some(repository), Some(agent)) = (repository, agent) else {
                    workspace.show_error(
                        "A worktree needs a local project with a git repository that has a commit",
                        cx,
                    );
                    return;
                };
                workspace.toggle_modal(window, cx, |window, cx| {
                    NewWorktree::new(panel, source, agent, repository, window, cx)
                });
            });
        });
    }

    /// Continues in a window that was just opened: chooses the agent and writes the message there.
    /// It is only sent if the user trusts the folder.
    fn continue_in(opened: &OpenedFolder, agent: AgentId, draft: Draft, cx: &mut App) {
        opened
            .window
            .update(cx, |_, window, cx| {
                window.activate_window();
                opened.workspace.update(cx, |workspace, cx| {
                    let folder = workspace
                        .project()
                        .read(cx)
                        .visible_worktrees(cx)
                        .next()
                        .map(|worktree| worktree.read(cx).abs_path());
                    let is_trusted =
                        folder.is_some_and(|folder| workspace.is_directory_trusted(&folder, cx));
                    let Some(panel) = workspace.focus_panel::<Self>(window, cx) else {
                        return;
                    };
                    panel.update(cx, |panel, cx| {
                        panel.start_with(agent, draft, is_trusted, window, cx)
                    });
                });
            })
            .log_err();
    }

    fn start_with(
        &mut self,
        agent: AgentId,
        draft: Draft,
        sends: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sends = sends && !draft.is_empty();
        let unused = match &self.view {
            View::Thread(thread)
                if thread.read(cx).agent() == &agent && thread.read(cx).is_unused(cx) =>
            {
                Some(thread.clone())
            }
            _ => None,
        };
        if let Some(thread) = unused {
            thread.update(cx, |thread, cx| {
                thread.composer.update(cx, |composer, cx| {
                    composer.set_draft(draft, window, cx);
                });
                if sends {
                    thread.send_message(&crate::SendMessage, window, cx);
                }
            });
            return;
        }
        self.agent = Some(agent.clone());
        self.last_agent = Some(agent);
        let composer = self.draft(window, cx);
        composer.update(cx, |composer, cx| composer.set_draft(draft, window, cx));
        self.focus_handle.focus(window, cx);
        self.open_session(None, window, cx);
        self.sends_draft = sends;
    }
}

/// Asks for the name of the branch and says what the worktree contains.
struct NewWorktree {
    panel: WeakEntity<AgentPanel>,
    source: Source,
    agent: AgentId,
    repository: Entity<Repository>,
    name: Entity<Editor>,
    problem: Option<SharedString>,
    is_creating: bool,
    _subscription: Subscription,
}

impl NewWorktree {
    fn new(
        panel: WeakEntity<AgentPanel>,
        source: Source,
        agent: AgentId,
        repository: Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let taken = branch_worktree::taken_names(&repository, cx);
        let suggestion = branch_worktree::suggest_name(&source.draft(cx).text, &taken);
        let name = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Name of the new branch", window, cx);
            editor.set_text(suggestion, window, cx);
            editor.select_all(&editor::actions::SelectAll, window, cx);
            editor
        });
        let subscription = cx.subscribe(&name, |this, _, event, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                this.problem = None;
                cx.notify();
            }
        });
        Self {
            panel,
            source,
            agent,
            repository,
            name,
            problem: None,
            is_creating: false,
            _subscription: subscription,
        }
    }

    fn branch(&self, cx: &App) -> String {
        git::normalize_branch_name(&self.name.read(cx).text(cx))
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_creating {
            cx.emit(DismissEvent);
        }
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_creating {
            return;
        }
        let branch = self.branch(cx);
        self.problem = if let Some(problem) = branch_worktree::check_branch_name(&branch) {
            Some(problem.into())
        } else if branch_worktree::taken_names(&self.repository, cx).contains(&branch) {
            Some(format!("There is a branch or a worktree “{branch}” already").into())
        } else {
            None
        };
        cx.notify();
        let Some(workspace) = self
            .panel
            .upgrade()
            .and_then(|panel| panel.read(cx).workspace.upgrade())
            .filter(|_| self.problem.is_none())
        else {
            return;
        };
        self.is_creating = true;
        self.name.update(cx, |editor, _| editor.set_read_only(true));
        let repository = self.repository.clone();
        cx.spawn_in(window, async move |this, cx| {
            let created = workspace.update_in(cx, |workspace, window, cx| {
                branch_worktree::create(workspace, repository, branch, window, cx)
            });
            let opened = match created {
                Ok(created) => created.await,
                Err(error) => Err(error),
            };
            this.update_in(cx, |this, window, cx| {
                this.is_creating = false;
                match opened {
                    Ok(opened) => this.finish(opened, window, cx),
                    Err(error) => {
                        log::error!("Creating a worktree failed: {error:#}");
                        this.problem = Some(format!("{error:#}").into());
                        this.name
                            .update(cx, |editor, _| editor.set_read_only(false));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn finish(&mut self, opened: OpenedFolder, window: &mut Window, cx: &mut Context<Self>) {
        let mut draft = match &self.source {
            Source::Composer(composer) => {
                composer.update(cx, |composer, cx| composer.take(window, cx))
            }
            Source::Session(thread, draft) => {
                if thread.read(cx).is_running(cx) {
                    thread.update(cx, |thread, cx| thread.cancel_turn(cx));
                }
                draft.clone()
            }
        };
        let old_root = self.repository.read(cx).work_directory_abs_path.clone();
        let new_root = opened
            .workspace
            .read(cx)
            .project()
            .read(cx)
            .active_repository(cx)
            .map(|repository| repository.read(cx).work_directory_abs_path.clone());
        if let Some(new_root) = new_root {
            draft.move_files(&old_root, &new_root);
        }
        let agent = self.agent.clone();
        cx.defer(move |cx| AgentPanel::continue_in(&opened, agent, draft, cx));
        cx.emit(DismissEvent);
    }

    /// What the new worktree starts from, and what it does not have.
    fn render_contents(&self, cx: &App) -> AnyElement {
        let repository = self.repository.read(cx);
        let base = repository
            .branch
            .as_ref()
            .map(|branch| format!("“{}”", branch.name()))
            .unwrap_or_else(|| "the checked out commit".into());
        let uncommitted = repository.status().count();
        let starts_from = format!("It starts from the last commit of {base}.");
        let (icon, color, text) = match uncommitted {
            0 => (IconName::Info, Color::Muted, starts_from),
            1 => (
                IconName::Warning,
                Color::Warning,
                format!("{starts_from} The uncommitted changes in 1 file are not in it."),
            ),
            count => (
                IconName::Warning,
                Color::Warning,
                format!("{starts_from} The uncommitted changes in {count} files are not in it."),
            ),
        };
        note(icon, color, text)
    }
}

fn note(icon: IconName, color: Color, text: impl Into<SharedString>) -> AnyElement {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            h_flex()
                .h(rems_from_px(18_f32))
                .flex_none()
                .child(Icon::new(icon).size(IconSize::Small).color(color)),
        )
        .child(
            div().flex_1().min_w_0().child(
                Label::new(text.into())
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            ),
        )
        .into_any_element()
}

impl EventEmitter<DismissEvent> for NewWorktree {}

impl ModalView for NewWorktree {
    fn on_before_dismiss(&mut self, _: &mut Window, _: &mut Context<Self>) -> DismissDecision {
        DismissDecision::Dismiss(!self.is_creating)
    }
}

impl Focusable for NewWorktree {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl Render for NewWorktree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let branch = self.branch(cx);
        let path = branch_worktree::path_for(&self.repository, &branch, cx)
            .ok()
            .filter(|_| branch_worktree::check_branch_name(&branch).is_none())
            .map(|path| path.compact().display().to_string());
        let draft = self.source.draft(cx);
        let message = draft
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| util::truncate_and_trailoff(line, 80));
        let message = match &self.source {
            Source::Composer(_) => message.map(|message| format!("It begins with “{message}”.")),
            Source::Session(..) => Some(
                "The session here is stopped, and its message is sent again there. Files that it \
                 has changed here stay as they are."
                    .to_string(),
            ),
        };
        let focus_handle = self.name.focus_handle(cx);
        v_flex()
            .key_context("NewWorktreeSession")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_3(cx)
            .w(rems(30.))
            .child(
                v_flex()
                    .p_3()
                    .gap_2p5()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(Icon::new(IconName::GitWorktree).size(IconSize::Small))
                            .child(
                                Headline::new("New Session in a Worktree")
                                    .size(HeadlineSize::XSmall),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                Label::new("Branch")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(if self.problem.is_some() {
                                        cx.theme().status().error_border
                                    } else {
                                        colors.border
                                    })
                                    .bg(colors.editor_background)
                                    .child(self.name.clone()),
                            )
                            .child(match (&self.problem, path) {
                                (Some(problem), _) => Label::new(problem.clone())
                                    .size(LabelSize::Small)
                                    .color(Color::Error)
                                    .into_any_element(),
                                (None, Some(path)) => div()
                                    .w_full()
                                    .min_w_0()
                                    .child(
                                        Label::new(path)
                                            .size(LabelSize::Small)
                                            .color(Color::Muted)
                                            .truncate_start(),
                                    )
                                    .into_any_element(),
                                (None, None) => {
                                    Label::new(" ").size(LabelSize::Small).into_any_element()
                                }
                            }),
                    )
                    .child(v_flex().gap_1p5().child(self.render_contents(cx)).children(
                        message.map(|message| note(IconName::Thread, Color::Muted, message)),
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .p_2()
                    .gap_1()
                    .justify_end()
                    .border_t_1()
                    .border_color(colors.border_variant)
                    .child(
                        Button::new("cancel", "Cancel")
                            .label_size(LabelSize::Small)
                            .disabled(self.is_creating)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel(&Cancel, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("create", "Create and Open")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Filled)
                            .loading(self.is_creating)
                            .disabled(self.is_creating)
                            .key_binding(KeyBinding::for_action_in(&Confirm, &focus_handle, cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm(&Confirm, window, cx)
                            })),
                    ),
            )
    }
}

impl Draft {
    /// Lets the attached files point to another checkout of the same repository.
    fn move_files(&mut self, old_root: &Path, new_root: &Path) {
        for attachment in &mut self.attachments {
            attachment.move_file(old_root, new_root);
        }
    }
}

/// Registers the action that starts a session in a worktree from anywhere in the window.
pub(crate) fn register(workspace: &mut Workspace) {
    workspace.register_action(|workspace, _: &crate::NewWorktreeSession, window, cx| {
        if let Some(panel) = workspace.focus_panel::<AgentPanel>(window, cx) {
            panel.update(cx, |panel, cx| panel.ask_for_worktree(window, cx));
        }
    });
}
