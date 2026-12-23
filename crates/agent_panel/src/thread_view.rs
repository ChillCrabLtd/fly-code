//! One session with an agent: its transcript, what it waits for, and the composer.

use crate::{
    connections::{ElicitationOwner, StartError, answer_elicitation},
    transcript::Fold,
};
use acp_thread::{
    AcpThread, AcpThreadEvent, AgentSessionInfo, AgentThreadEntry, MentionUri, PermissionOptions,
    PermissionRequest, PermissionRequestId, RetryStatus, SelectedPermissionOutcome, ThreadStatus,
    ToolCallContent,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result};
use collections::HashMap;
use editor::{Editor, EditorMode, SizingBehavior};
use gpui::{
    AnyElement, App, Context, Entity, EntityId, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, FollowMode, KeyContext, ListAlignment, ListState, SharedString, Subscription, Task,
    WeakEntity, Window, list, px,
};
use language::Point;
use multi_buffer::MultiBuffer;
use project::{AgentId, Project};
use std::{path::PathBuf, time::Duration};
use ui::{Callout, KeyBinding, SpinnerLabel, Tooltip, WithScrollbar as _, prelude::*};
use util::ResultExt as _;
use workspace::{OpenOptions, OpenVisible, Workspace};

/// How often the transcript is drawn again while the agent works. Streamed text and the output
/// of commands grow without the session reporting it.
const REFRESH_INTERVAL: Duration = Duration::from_millis(60);
/// How long the transcript is still refreshed after a turn, for text that is not shown yet.
const REFRESH_AFTER_TURN: Duration = Duration::from_millis(1000);

pub(crate) enum ThreadViewEvent {
    /// The agent's process has ended.
    Disconnected,
    /// The user wants to continue after the agent has stopped.
    Reconnect,
    AuthRequired(StartError),
    TurnEnded,
}

pub(crate) struct ThreadView {
    agent: AgentId,
    pub(crate) agent_name: SharedString,
    pub(crate) thread: Entity<AcpThread>,
    pub(crate) workspace: WeakEntity<Workspace>,
    pub(crate) project: Entity<Project>,
    pub(crate) list: ListState,
    pub(crate) editor: Entity<Editor>,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) folds: HashMap<Fold, bool>,
    /// Editors that show the diffs of tool calls, by the ID of the diff or of the hunk's buffer.
    pub(crate) diff_editors: HashMap<EntityId, Entity<Editor>>,
    pub(crate) is_plan_expanded: bool,
    is_at_end: bool,
    error: Option<SharedString>,
    retry: Option<RetryStatus>,
    is_disconnected: bool,
    refresh_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

impl ThreadView {
    pub(crate) fn new(
        agent: AgentId,
        agent_name: SharedString,
        thread: Entity<AcpThread>,
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::auto_height(2, 12, window, cx);
            editor.set_placeholder_text(&format!("Message {agent_name}"), window, cx);
            editor.set_soft_wrap();
            editor.set_show_indent_guides(false, cx);
            editor.set_show_completions_on_input(Some(false));
            editor
        });
        let list = ListState::new(0, ListAlignment::Top, px(512.));
        list.set_follow_mode(FollowMode::Tail);
        list.set_scroll_handler({
            let this = cx.weak_entity();
            move |event, _, cx| {
                let is_at_end = event.is_following_tail;
                this.update(cx, |this, cx| {
                    if this.is_at_end != is_at_end {
                        this.is_at_end = is_at_end;
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(&thread, window, Self::handle_thread_event),
            cx.observe(&thread, |_, _, cx| cx.notify()),
            cx.observe(&editor, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            agent,
            agent_name,
            thread,
            workspace,
            project,
            list,
            editor,
            files: Vec::new(),
            folds: HashMap::default(),
            diff_editors: HashMap::default(),
            is_plan_expanded: false,
            is_at_end: true,
            error: None,
            retry: None,
            is_disconnected: false,
            refresh_task: None,
            _subscriptions: subscriptions,
        };
        this.sync_entries(window, cx);
        this.refresh_while_running(cx);
        this
    }

    pub(crate) fn agent(&self) -> &AgentId {
        &self.agent
    }

    pub(crate) fn session_id(&self, cx: &App) -> acp_v2::SessionId {
        self.thread.read(cx).session_id().clone()
    }

    pub(crate) fn session_info(&self, cx: &App) -> AgentSessionInfo {
        self.thread.read(cx).session_info().clone()
    }

    /// Whether the agent can open this session again after it was restarted.
    pub(crate) fn can_reopen(&self, cx: &App) -> bool {
        let thread = self.thread.read(cx);
        !thread.entries().is_empty() && thread.connection().supports_load_session()
    }

    pub(crate) fn title(&self, cx: &App) -> SharedString {
        self.thread
            .read(cx)
            .title()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "New Session".into())
    }

    pub(crate) fn is_running(&self, cx: &App) -> bool {
        !self.is_disconnected && self.thread.read(cx).status() == ThreadStatus::Generating
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        self.is_disconnected
    }

    /// Whether nothing was said in this session yet.
    pub(crate) fn is_unused(&self, cx: &App) -> bool {
        !self.is_disconnected && self.thread.read(cx).entries().is_empty()
    }

    pub(crate) fn pending_permissions(&self, cx: &App) -> usize {
        self.thread.read(cx).pending_permission_requests().count()
    }

    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        let connection = self.thread.read(cx).connection().clone();
        let id = self.session_id(cx);
        let cancel = self.thread.update(cx, |thread, cx| thread.cancel(cx));
        let close = connection
            .supports_close_session()
            .then(|| connection.close_session(&id, cx));
        cx.spawn(async move |_, _| {
            cancel.await.log_err();
            if let Some(close) = close {
                close.await.log_err();
            }
        })
        .detach();
    }

    pub(crate) fn set_error(
        &mut self,
        error: impl Into<Option<SharedString>>,
        cx: &mut Context<Self>,
    ) {
        self.error = error.into();
        cx.notify();
    }

    fn handle_thread_event(
        &mut self,
        thread: &Entity<AcpThread>,
        event: &AcpThreadEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AcpThreadEvent::NewEntry => {
                self.retry = None;
                self.sync_entries(window, cx);
            }
            AcpThreadEvent::EntryUpdated(index) => {
                self.retry = None;
                if *index < self.list.item_count() {
                    self.list.remeasure_items(*index..*index + 1);
                }
                self.sync_diff_editors(*index, window, cx);
            }
            AcpThreadEvent::EntriesRemoved(range) => {
                let end = range.end.min(self.list.item_count());
                self.list.splice(range.start.min(end)..end, 0);
                self.sync_entries(window, cx);
            }
            AcpThreadEvent::Retry(status) => self.retry = Some(status.clone()),
            AcpThreadEvent::Refusal => {
                self.error = Some("The agent refused to answer.".into());
            }
            AcpThreadEvent::Stopped { stop_reason, .. } => {
                self.retry = None;
                match stop_reason {
                    Some(acp_v2::StopReason::MaxTokens) => {
                        self.error = Some("The agent reached its token limit.".into());
                    }
                    Some(acp_v2::StopReason::MaxTurnRequests) => {
                        self.error =
                            Some("The agent reached its limit of requests for one turn.".into());
                    }
                    _ => {}
                }
                cx.emit(ThreadViewEvent::TurnEnded);
            }
            AcpThreadEvent::Error => {
                self.retry = None;
                if let Some(error) = thread.read(cx).local_execution_error() {
                    self.error = Some(format!("{error:#}").into());
                }
            }
            AcpThreadEvent::LoadError(error) => {
                self.disconnected(Some(error.to_string().into()), cx);
            }
            AcpThreadEvent::ConnectionLost => self.disconnected(None, cx),
            AcpThreadEvent::ElicitationRequested(id) => answer_elicitation(
                ElicitationOwner::Session(thread.clone()),
                id.clone(),
                window.window_handle(),
                cx,
            ),
            _ => {}
        }
        self.refresh_while_running(cx);
        cx.notify();
    }

    fn disconnected(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.is_disconnected = true;
        self.retry = None;
        self.error = error;
        cx.emit(ThreadViewEvent::Disconnected);
    }

    /// Gives the list one item per entry, and shows the diffs of new entries.
    fn sync_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old_count = self.list.item_count();
        let count = self.thread.read(cx).entries().len();
        if count > old_count {
            self.list.splice(old_count..old_count, count - old_count);
        } else if count < old_count {
            self.list.splice(count..old_count, 0);
        }
        for index in old_count.min(count)..count {
            self.sync_diff_editors(index, window, cx);
        }
    }

    fn sync_diff_editors(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut diffs = Vec::new();
        let mut buffers = Vec::new();
        if let Some(AgentThreadEntry::ToolCall(call)) = self.thread.read(cx).entries().get(index) {
            diffs.extend(call.diffs().cloned());
            for content in call.content() {
                if let ToolCallContent::DiffPatch { render, .. } = content {
                    buffers.extend(
                        render
                            .files
                            .iter()
                            .flat_map(|file| &file.hunks)
                            .map(|hunk| (hunk.buffer.entity_id(), hunk.buffer.clone())),
                    );
                }
            }
        }
        for diff in diffs {
            let buffer = diff.update(cx, |diff, cx| diff.multibuffer(cx));
            buffers.push((diff.entity_id(), buffer));
        }
        for (id, buffer) in buffers {
            self.diff_editors
                .entry(id)
                .or_insert_with(|| cx.new(|cx| diff_editor(buffer, window, cx)));
        }
    }

    fn refresh_while_running(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() || !self.is_running(cx) {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let mut time_since_turn = Duration::ZERO;
            while time_since_turn < REFRESH_AFTER_TURN {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                let is_running = this.update(cx, |this, cx| {
                    cx.notify();
                    this.is_running(cx)
                });
                match is_running {
                    Ok(true) => time_since_turn = Duration::ZERO,
                    Ok(false) => time_since_turn += REFRESH_INTERVAL,
                    Err(_) => return,
                }
            }
            this.update(cx, |this, _| this.refresh_task = None).ok();
        }));
    }

    pub(crate) fn send_message(
        &mut self,
        _: &crate::SendMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disconnected || self.is_running(cx) {
            return;
        }
        let text = self.editor.read(cx).text(cx).trim().to_string();
        if text.is_empty() && self.files.is_empty() {
            return;
        }
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(acp_v2::ContentBlock::from(text.clone()));
        }
        for path in &self.files {
            match file_link(path) {
                Ok(link) => content.push(acp_v2::ContentBlock::ResourceLink(link)),
                Err(error) => {
                    self.set_error(SharedString::from(format!("{error:#}")), cx);
                    return;
                }
            }
        }
        let files = std::mem::take(&mut self.files);
        self.error = None;
        self.editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        self.scroll_to_end(cx);

        let connection = self.thread.read(cx).connection().clone();
        let submission = self
            .thread
            .update(cx, |thread, cx| thread.send(content, cx));
        cx.spawn_in(window, async move |this, cx| {
            let Err(error) = submission.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                match StartError::from_agent(error, connection.as_ref()) {
                    StartError::Failed(message) => {
                        if !this.is_disconnected {
                            this.error = Some(message);
                        }
                    }
                    error => cx.emit(ThreadViewEvent::AuthRequired(error)),
                }
                if this.editor.read(cx).is_empty(cx) && this.files.is_empty() {
                    this.files = files;
                    this.editor
                        .update(cx, |editor, cx| editor.set_text(text, window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.refresh_while_running(cx);
        cx.notify();
    }

    fn retry_turn(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let submission = self.thread.update(cx, |thread, cx| thread.retry(cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = submission.await {
                this.update(cx, |this, cx| {
                    this.set_error(SharedString::from(format!("{error:#}")), cx)
                })
                .ok();
            }
        })
        .detach();
        self.refresh_while_running(cx);
        cx.notify();
    }

    pub(crate) fn stop(
        &mut self,
        _: &crate::StopGeneration,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_running(cx) {
            cx.propagate();
            return;
        }
        self.thread
            .update(cx, |thread, cx| thread.cancel(cx))
            .detach_and_log_err(cx);
        cx.notify();
    }

    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.is_at_end = true;
        cx.notify();
    }

    /// Opens what a link in a message points to: a file in the editor, or a page in the browser.
    pub(crate) fn open_link(
        workspace: &WeakEntity<Workspace>,
        url: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(workspace) = workspace.upgrade() else {
            return;
        };
        let path_style = workspace.read(cx).project().read(cx).path_style(cx);
        let target = match MentionUri::parse_hyperlink(url, path_style) {
            Ok(MentionUri::File { abs_path }) => Some((abs_path, None)),
            Ok(MentionUri::Selection {
                abs_path: Some(abs_path),
                line_range,
                ..
            }) => Some((abs_path, Some(*line_range.start() + 1))),
            _ => None,
        };
        match target {
            Some((path, line)) => {
                Self::open_file(&workspace.downgrade(), path, line, window, cx);
            }
            None => cx.open_url(url),
        }
    }

    /// Opens a file in the editor. Lines count from 1.
    pub(crate) fn open_file(
        workspace: &WeakEntity<Workspace>,
        path: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let open = workspace.update(cx, |workspace, cx| {
            let project = workspace.project().read(cx);
            let path = if path.is_absolute() {
                path
            } else if let Some(worktree) = project.visible_worktrees(cx).next() {
                worktree.read(cx).abs_path().join(path)
            } else {
                path
            };
            match project.project_path_for_absolute_path(&path, cx) {
                Some(path) => workspace.open_path(path, None, true, window, cx),
                None => workspace.open_abs_path(
                    path,
                    OpenOptions {
                        visible: Some(OpenVisible::None),
                        ..Default::default()
                    },
                    window,
                    cx,
                ),
            }
        });
        let Ok(open) = open else { return };
        window
            .spawn(cx, async move |cx| {
                let item = open.await?;
                if let Some(line) = line
                    && let Some(editor) = item.downcast::<Editor>()
                {
                    editor.update_in(cx, |editor, window, cx| {
                        let point = Point::new(line.saturating_sub(1), 0);
                        editor.go_to_singleton_buffer_point(point, window, cx);
                    })?;
                }
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    fn answer_permission(
        &mut self,
        id: PermissionRequestId,
        option: acp_v2::PermissionOptionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.thread.update(cx, |thread, cx| {
            let Some(request) = thread.permission_request(id) else {
                return;
            };
            let Some(options) = request.legacy_options() else {
                thread.select_permission_option(id, option, cx);
                return;
            };
            if let Some(kind) = options
                .option_for_id(&option)
                .map(|option| option.kind.clone())
            {
                thread.authorize_permission_request(
                    id,
                    SelectedPermissionOutcome::new(option, kind),
                    cx,
                );
            }
        });
        self.editor.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Answers the oldest permission request with its first option that allows or rejects.
    fn answer_first_permission(
        &mut self,
        allow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = self
            .thread
            .read(cx)
            .pending_permission_requests()
            .next()
            .and_then(|request| {
                permission_options(request)
                    .into_iter()
                    .find(|option| is_allowed(&option.kind) == Some(allow))
                    .map(|option| (request.id, option.option_id))
            });
        match choice {
            Some((id, option)) => self.answer_permission(id, option, window, cx),
            None => cx.propagate(),
        }
    }

    fn render_permission(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let thread = self.thread.read(cx);
        let request = thread.pending_permission_requests().next()?;
        let count = self.pending_permissions(cx);
        let (title, description) = match request.generic_request() {
            Some(generic) => (generic.title.clone(), generic.description.clone()),
            None => (
                request
                    .legacy_tool_call_id()
                    .and_then(|id| thread.tool_call(id))
                    .map(|(_, call)| crate::transcript::tool_title(call, cx).to_string())
                    .unwrap_or_default(),
                None,
            ),
        };
        let id = request.id;
        let mut has_allow_key = false;
        let mut has_reject_key = false;
        let focus = self.editor.focus_handle(cx);
        let buttons = permission_options(request)
            .into_iter()
            .enumerate()
            .map(|(index, option)| {
                let allowed = is_allowed(&option.kind);
                let key: Option<Box<dyn gpui::Action>> = match allowed {
                    Some(true) if !std::mem::replace(&mut has_allow_key, true) => {
                        Some(Box::new(crate::AllowPermission))
                    }
                    Some(false) if !std::mem::replace(&mut has_reject_key, true) => {
                        Some(Box::new(crate::RejectPermission))
                    }
                    _ => None,
                };
                let is_primary = allowed == Some(true) && key.is_some();
                let option_id = option.option_id.clone();
                Button::new(("permission-option", index), option.name)
                    .label_size(LabelSize::Small)
                    .style(if is_primary {
                        ButtonStyle::Tinted(ui::TintColor::Accent)
                    } else {
                        ButtonStyle::Outlined
                    })
                    .key_binding(key.map(|action| {
                        KeyBinding::for_action_in(action.as_ref(), &focus, cx)
                            .size(rems_from_px(11_f32))
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.answer_permission(id, option_id.clone(), window, cx);
                    }))
            })
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .w_full()
                .flex_none()
                .p_2()
                .gap_2()
                .border_t_1()
                .border_color(cx.theme().status().warning_border)
                .bg(cx.theme().status().warning_background.opacity(0.4))
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .items_start()
                        .child(
                            h_flex().h_5().flex_none().child(
                                Icon::new(IconName::Warning)
                                    .size(IconSize::Small)
                                    .color(Color::Warning),
                            ),
                        )
                        .child(
                            v_flex()
                                .id("permission-text")
                                .flex_1()
                                .min_w_0()
                                .max_h_32()
                                .overflow_y_scroll()
                                .gap_0p5()
                                .child(
                                    Label::new(format!("{} asks for permission", self.agent_name))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                                .when(!title.is_empty(), |this| this.child(Label::new(title)))
                                .children(description.map(|description| {
                                    Label::new(description)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted)
                                })),
                        )
                        .when(count > 1, |this| {
                            this.child(
                                Label::new(format!("1 of {count}"))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        }),
                )
                .child(h_flex().flex_wrap().gap_1().children(buttons))
                .into_any_element(),
        )
    }

    fn render_notices(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let thread = self.thread.read(cx);
        let mut notices = thread
            .notices()
            .iter()
            .map(|(id, notice)| {
                let id = *id;
                let (severity, icon) = match notice.severity {
                    acp_v2::NoticeSeverity::Warning => (Severity::Warning, IconName::Warning),
                    acp_v2::NoticeSeverity::Error => (Severity::Error, IconName::XCircle),
                    _ => (Severity::Info, IconName::Info),
                };
                Callout::new()
                    .severity(severity)
                    .icon(icon)
                    .title(notice.title.clone())
                    .when_some(notice.description.clone(), |this, description| {
                        this.description(description)
                    })
                    .dismiss_action(dismiss_button(("dismiss-notice", id)).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.thread
                                .update(cx, |thread, cx| thread.dismiss_notice(id, cx));
                        },
                    )))
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        if let Some(retry) = &self.retry {
            notices.push(
                Callout::new()
                    .severity(Severity::Warning)
                    .icon(IconName::Warning)
                    .title(format!(
                        "Retrying ({} of {})…",
                        retry.attempt, retry.max_attempts
                    ))
                    .description(retry.last_error.clone())
                    .into_any_element(),
            );
        }
        if self.is_disconnected {
            notices.push(
                Callout::new()
                    .severity(Severity::Error)
                    .icon(IconName::Disconnected)
                    .title(format!("{} has stopped", self.agent_name))
                    .when_some(self.error.clone(), |this, error| this.description(error))
                    .actions_slot(
                        Button::new("reconnect", "Restart")
                            .label_size(LabelSize::Small)
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ThreadViewEvent::Reconnect);
                            })),
                    )
                    .into_any_element(),
            );
        } else if let Some(error) = self.error.clone() {
            let can_retry = !self.is_running(cx) && thread.can_retry(cx);
            notices.push(
                Callout::new()
                    .severity(Severity::Error)
                    .icon(IconName::XCircle)
                    .title("Something went wrong")
                    .description(error)
                    .when(can_retry, |this| {
                        this.actions_slot(
                            Button::new("retry-turn", "Try Again")
                                .label_size(LabelSize::Small)
                                .style(ButtonStyle::Outlined)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.retry_turn(cx);
                                })),
                        )
                    })
                    .dismiss_action(
                        dismiss_button("dismiss-error")
                            .on_click(cx.listener(|this, _, _, cx| this.set_error(None, cx))),
                    )
                    .into_any_element(),
            );
        }
        notices
    }

    fn render_activity(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        if !self.is_running(cx) || self.pending_permissions(cx) > 0 {
            return None;
        }
        let seconds = self
            .thread
            .read(cx)
            .activity_started_at()
            .map(|started_at| started_at.elapsed().as_secs())
            .unwrap_or_default();
        let elapsed = match seconds {
            0 => String::new(),
            1..60 => format!("{seconds}s"),
            _ => format!("{}m {}s", seconds / 60, seconds % 60),
        };
        Some(
            h_flex()
                .w_full()
                .flex_none()
                .px_3()
                .pb_1()
                .gap_1p5()
                .child(
                    SpinnerLabel::new()
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(
                    Label::new("Working…")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(
                    Label::new(elapsed)
                        .size(LabelSize::Small)
                        .color(Color::Placeholder),
                ),
        )
    }

    fn render_transcript(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.thread.read(cx).entries().is_empty() {
            return v_flex()
                .flex_1()
                .min_h_0()
                .p_4()
                .gap_1()
                .items_center()
                .justify_center()
                .child(Label::new(format!(
                    "Start working with {}",
                    self.agent_name
                )))
                .child(
                    Label::new("Ask a question or describe a change to this project.")
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .text_center(),
                )
                .into_any_element();
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                list(self.list.clone(), cx.processor(Self::render_entry))
                    .size_full()
                    .py_2(),
            )
            .vertical_scrollbar_for(&self.list, window, cx)
            .when(!self.is_at_end, |this| {
                this.child(
                    h_flex()
                        .absolute()
                        .bottom_2()
                        .left_0()
                        .right_0()
                        .justify_center()
                        .child(
                            div()
                                .rounded_md()
                                .border_1()
                                .border_color(cx.theme().colors().border)
                                .bg(cx.theme().colors().elevated_surface_background)
                                .child(
                                    IconButton::new("scroll-to-end", IconName::ArrowDown)
                                        .icon_size(IconSize::Small)
                                        .aria_label("Scroll to End")
                                        .tooltip(Tooltip::text("Scroll to End"))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.scroll_to_end(cx)),
                                        ),
                                ),
                        ),
                )
            })
            .into_any_element()
    }
}

/// The options of a request, in the order in which the agent offers them.
fn permission_options(request: &PermissionRequest) -> Vec<acp_v2::PermissionOption> {
    if let Some(generic) = request.generic_request() {
        return generic.options.clone();
    }
    match request.legacy_options() {
        Some(PermissionOptions::Flat(options)) => options.clone(),
        Some(
            PermissionOptions::Dropdown(choices)
            | PermissionOptions::DropdownWithPatterns { choices, .. },
        ) => choices
            .iter()
            .flat_map(|choice| [choice.allow.clone(), choice.deny.clone()])
            .collect(),
        None => Vec::new(),
    }
}

fn is_allowed(kind: &acp_v2::PermissionOptionKind) -> Option<bool> {
    match kind {
        acp_v2::PermissionOptionKind::AllowOnce | acp_v2::PermissionOptionKind::AllowAlways => {
            Some(true)
        }
        acp_v2::PermissionOptionKind::RejectOnce | acp_v2::PermissionOptionKind::RejectAlways => {
            Some(false)
        }
        _ => None,
    }
}

fn dismiss_button(id: impl Into<ElementId>) -> IconButton {
    IconButton::new(id, IconName::Close)
        .icon_size(IconSize::Small)
        .icon_color(Color::Muted)
        .aria_label("Dismiss")
        .tooltip(Tooltip::text("Dismiss"))
}

fn file_link(path: &PathBuf) -> Result<acp_v2::ResourceLink> {
    let uri = url::Url::from_file_path(path)
        .ok()
        .with_context(|| format!("{path:?} is not an absolute path"))?;
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    Ok(acp_v2::ResourceLink::new(name, uri.to_string()))
}

fn diff_editor(
    buffer: Entity<MultiBuffer>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> Editor {
    let mut editor = Editor::for_multibuffer(buffer, None, window, cx);
    editor.set_mode(EditorMode::Full {
        scale_ui_elements_with_buffer_font_size: false,
        show_active_line_background: false,
        sizing_behavior: SizingBehavior::SizeByContent,
    });
    editor.set_read_only(true);
    editor.set_show_gutter(false, cx);
    editor.disable_scrollbars_and_minimap(window, cx);
    editor.set_forbid_vertical_scroll(true);
    editor.disable_inline_diagnostics();
    editor.disable_expand_excerpt_buttons(cx);
    editor.set_show_indent_guides(false, cx);
    editor.set_soft_wrap();
    editor.set_expand_all_diff_hunks(cx);
    editor.set_text_style_refinement(gpui::TextStyleRefinement {
        font_size: Some(TextSize::Small.rems(cx).into()),
        ..Default::default()
    });
    editor
}

impl Focusable for ThreadView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::default();
        key_context.add("AgentSession");
        v_flex()
            .key_context(key_context)
            .flex_1()
            .min_h_0()
            .w_full()
            .on_action(cx.listener(Self::send_message))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(|this, _: &crate::AllowPermission, window, cx| {
                this.answer_first_permission(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::RejectPermission, window, cx| {
                    this.answer_first_permission(false, window, cx)
                }),
            )
            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                style.bg(cx.theme().colors().drop_target_background)
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.add_files(paths.paths().to_vec(), cx);
            }))
            .child(self.render_transcript(window, cx))
            .children(self.render_activity(cx))
            .children(self.render_plan(window, cx))
            .children(self.render_notices(cx))
            .children(self.render_permission(cx))
            .child(self.render_composer(window, cx))
    }
}
