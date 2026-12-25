//! One session with an agent: its transcript, what it waits for, and the composer.

use crate::{
    changes::ChangeTracker,
    comments::SavedComment,
    composer::{Composer, Draft, render_composer},
    connections::{AgentConnections, StartError},
    context_button::ContextButton,
    follow::Follow,
    overlap::Overlap,
    question::Question,
    restore::PendingRestore,
    rows::{Row, lay_out},
    snapshots::Snapshots,
    transcript::{SentMessage, message_text},
};
use acp_thread::{
    AcpThread, AcpThreadEvent, AgentSessionInfo, AgentThreadEntry, AssistantMessageChunk,
    MentionUri, RetryStatus, ThreadStatus, ToolCall, ToolCallContent,
};
use agent_client_protocol::v2::schema as acp_v2;
use chrono::{DateTime, Utc};
use collections::HashMap;
use editor::{Editor, EditorMode, SizingBehavior};
use gpui::{
    AnyElement, App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, FollowMode,
    KeyContext, KeyDownEvent, ListAlignment, ListState, SharedString, Subscription, Task,
    WeakEntity, Window, list, px,
};
use language::Point;
use multi_buffer::MultiBuffer;
use project::{AgentId, Project};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use ui::{Tooltip, WithScrollbar as _, prelude::*};
use util::ResultExt as _;
use workspace::{OpenOptions, OpenVisible, Workspace};

/// How often the transcript is drawn again while the agent works. Streamed text and the output
/// of commands grow without the session reporting it.
const REFRESH_INTERVAL: Duration = Duration::from_millis(60);
/// How close to its end the transcript counts as being there.
const NEAR_END: Pixels = px(24.);
/// How long the transcript is still refreshed after a turn, for text that is not shown yet.
const REFRESH_AFTER_TURN: Duration = Duration::from_millis(1000);

pub(crate) enum ThreadViewEvent {
    /// The agent's process has ended.
    Disconnected,
    /// The user wants to continue after the agent has stopped.
    Reconnect,
    AuthRequired(StartError),
    TurnEnded,
    /// The user wants to continue an earlier session.
    OpenSession(AgentSessionInfo),
    /// The user wants to go on in a copy of this session, which knows its first entries or all of
    /// them.
    Fork {
        entry_count: Option<usize>,
    },
    /// The user wants to start over with the last message in a worktree.
    MoveToWorktree,
}

/// A part of the transcript that the user can open or close.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Fold {
    Message(usize),
    Thought { entry: usize, chunk: usize },
    ToolCall(acp_v2::ToolCallId),
    Output(EntityId),
    Compaction(usize),
    Group(usize),
}

/// A turn that the user started while this view was open.
pub(crate) struct Turn {
    pub sent_at: SharedString,
    pub outcome: Option<TurnOutcome>,
    /// The number of the turn in the [`ChangeTracker`].
    pub files: Option<usize>,
}

pub(crate) struct TurnOutcome {
    pub ended_at: SharedString,
    pub duration: Option<Duration>,
    pub was_stopped: bool,
}

/// When the agent started a thought, and how long it took once it is over.
pub(crate) struct ThoughtTime {
    started_at: Instant,
    pub duration: Option<Duration>,
}

pub(crate) struct ThreadView {
    agent: AgentId,
    pub(crate) agent_name: SharedString,
    pub(crate) thread: Entity<AcpThread>,
    pub(crate) connections: Entity<AgentConnections>,
    pub(crate) workspace: WeakEntity<Workspace>,
    pub(crate) project: Entity<Project>,
    /// Has one item per entry, and one more for the line that ends the transcript.
    pub(crate) list: ListState,
    pub(crate) rows: Vec<Row>,
    pub(crate) composer: Entity<Composer>,
    pub(crate) context_button: Entity<ContextButton>,
    /// Messages that were written while the agent worked, in the order in which they are sent.
    pub(crate) queue: Vec<Draft>,
    /// The latest message that was sent in this window.
    pub(crate) last_sent: Option<Draft>,
    /// The other session that worked in the same folder when the current turn started.
    pub(crate) overlap: Option<Overlap>,
    /// Whether the queue goes on after the turn that is being stopped.
    sends_queue_after_stop: bool,
    pub(crate) folds: HashMap<Fold, bool>,
    /// Editors that show the diffs of tool calls, by the ID of the diff or of the hunk's buffer.
    pub(crate) diff_editors: HashMap<EntityId, Entity<Editor>>,
    /// The messages of the user, by the index of their entry.
    pub(crate) messages: HashMap<usize, SentMessage>,
    /// The turns by the index of the message that started them.
    pub(crate) turns: BTreeMap<usize, Turn>,
    /// Thoughts by the index of their entry and of the chunk in it.
    pub(crate) thoughts: HashMap<(usize, usize), ThoughtTime>,
    pub(crate) is_plan_expanded: bool,
    pub(crate) changes: Entity<ChangeTracker>,
    pub(crate) is_changes_expanded: bool,
    /// The number of the turn that starts with the message that is being sent.
    starting_turn: Option<usize>,
    pub(crate) pending_restore: Option<PendingRestore>,
    /// What the agent asks in this session, oldest first.
    pub(crate) questions: Vec<Entity<Question>>,
    /// Comments on changes that were not sent before their review was closed.
    pub(crate) unsent_comments: Vec<SavedComment>,
    /// The title and the description of something that went wrong here, not in the agent.
    pub(crate) problem: Option<(SharedString, SharedString)>,
    pub(crate) error: Option<SharedString>,
    pub(crate) retry: Option<RetryStatus>,
    is_disconnected: bool,
    /// When a turn has started or ended here last.
    pub(crate) active_at: DateTime<Utc>,
    pub(crate) follow: Follow,
    refresh_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

/// What a session needs from the panel.
pub(crate) struct ThreadViewParams {
    pub agent: AgentId,
    pub agent_name: SharedString,
    pub thread: Entity<AcpThread>,
    pub connections: Entity<AgentConnections>,
    pub composer: Entity<Composer>,
    pub queue: Vec<Draft>,
    pub snapshots: Rc<Snapshots>,
    pub workspace: WeakEntity<Workspace>,
    pub project: Entity<Project>,
}

impl ThreadView {
    pub(crate) fn new(
        params: ThreadViewParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ThreadViewParams {
            agent,
            agent_name,
            thread,
            connections,
            composer,
            queue,
            snapshots,
            workspace,
            project,
        } = params;
        let action_log = thread.read(cx).action_log().clone();
        let changes = cx.new(|cx| ChangeTracker::new(project.clone(), snapshots, action_log, cx));
        let list = ListState::new(1, ListAlignment::Top, px(512.));
        list.set_follow_mode(FollowMode::Tail);
        let subscriptions = vec![
            cx.subscribe_in(&thread, window, Self::handle_thread_event),
            cx.observe(&thread, |_, _, cx| cx.notify()),
            cx.observe(&composer, |_, _, cx| cx.notify()),
            cx.observe(&changes, |_, _, cx| cx.notify()),
            cx.observe(&connections, |_, _, cx| cx.notify()),
        ];
        let active_at = thread
            .read(cx)
            .session_info()
            .updated_at
            .unwrap_or_else(Utc::now);
        let context_button = cx.new(|cx| ContextButton::new(&thread, &project, &workspace, cx));
        let mut this = Self {
            agent,
            agent_name,
            thread,
            connections,
            workspace,
            project,
            list,
            rows: Vec::new(),
            composer,
            context_button,
            queue,
            last_sent: None,
            overlap: None,
            sends_queue_after_stop: false,
            folds: HashMap::default(),
            diff_editors: HashMap::default(),
            messages: HashMap::default(),
            turns: BTreeMap::new(),
            thoughts: HashMap::default(),
            is_plan_expanded: false,
            changes,
            is_changes_expanded: false,
            starting_turn: None,
            pending_restore: None,
            questions: Vec::new(),
            unsent_comments: Vec::new(),
            problem: None,
            error: None,
            retry: None,
            is_disconnected: false,
            active_at,
            follow: Follow::default(),
            refresh_task: None,
            _subscriptions: subscriptions,
        };
        this.sync_entries(window, cx);
        this.sync_composer(cx);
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
        let first_line = |text: &str| {
            let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
            Some(SharedString::from(line.to_string()))
        };
        self.thread
            .read(cx)
            .title()
            .and_then(|title| first_line(&title))
            .or_else(|| first_line(&self.messages.get(&0)?.text))
            .unwrap_or_else(|| "New Session".into())
    }

    /// Whether the agent keeps a name that the user gives to this session.
    pub(crate) fn can_rename(&self, cx: &App) -> bool {
        !self.is_disconnected && self.thread.read(cx).connection().supports_set_title()
    }

    /// Gives the session another name. If the agent refuses it, the old one comes back.
    pub(crate) fn rename(&mut self, title: SharedString, cx: &mut Context<Self>) {
        let previous = self.session_info(cx).title;
        let renamed = self
            .thread
            .update(cx, |thread, cx| thread.set_title(title.clone(), cx));
        cx.spawn(async move |this, cx| {
            let Err(error) = renamed.await else { return };
            this.update(cx, |this, cx| {
                this.thread.update(cx, |thread, cx| {
                    if thread.session_info().title.as_ref() == Some(&title) {
                        let previous = previous.map(|title| title.to_string());
                        thread.update_session_info(
                            acp_v2::SessionInfoUpdate::new().title(previous),
                            cx,
                        );
                    }
                });
                this.problem = Some((
                    "The session was not renamed".into(),
                    format!("{error:#}").into(),
                ));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn is_running(&self, cx: &App) -> bool {
        !self.is_disconnected && self.thread.read(cx).status() == ThreadStatus::Generating
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        self.is_disconnected
    }

    /// Whether nothing was said in this session yet.
    pub(crate) fn is_unused(&self, cx: &App) -> bool {
        !self.is_disconnected
            && self.thread.read(cx).entries().is_empty()
            && self.changed_files(cx).is_empty()
    }

    pub(crate) fn pending_permissions(&self, cx: &App) -> usize {
        self.thread.read(cx).pending_permission_requests().count()
    }

    /// Whether the agent cannot go on before the user has decided or answered something.
    pub(crate) fn waits_for_user(&self, cx: &App) -> bool {
        self.pending_permissions(cx) + self.pending_questions(cx) > 0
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
                self.note_turn_start(cx);
            }
            AcpThreadEvent::EntryUpdated(index) => {
                self.retry = None;
                if *index < self.list.item_count() {
                    self.list.remeasure_items(*index..*index + 1);
                }
                self.sync_message(*index, cx);
                self.sync_diff_editors(*index, window, cx);
            }
            AcpThreadEvent::EntriesRemoved(range) => {
                let end = range.end.min(self.list.item_count().saturating_sub(1));
                self.list.splice(range.start.min(end)..end, 0);
                self.messages.retain(|index, _| *index < range.start);
                self.turns.retain(|index, _| *index < range.start);
                self.thoughts.retain(|(index, _), _| *index < range.start);
                self.sync_entries(window, cx);
            }
            AcpThreadEvent::PromptCapabilitiesUpdated
            | AcpThreadEvent::AvailableCommandsUpdated(_) => self.sync_composer(cx),
            AcpThreadEvent::Retry(status) => self.retry = Some(status.clone()),
            AcpThreadEvent::Refusal => {
                self.error = Some("The agent refused to answer.".into());
            }
            AcpThreadEvent::Stopped {
                stop_reason,
                activity_duration,
                ..
            } => {
                self.retry = None;
                let was_stopped = matches!(stop_reason, Some(acp_v2::StopReason::Cancelled));
                self.note_turn_end(*activity_duration, was_stopped, cx);
                let is_done = matches!(stop_reason, Some(acp_v2::StopReason::EndTurn) | None);
                if is_done || (was_stopped && self.sends_queue_after_stop) {
                    self.send_queue_soon(window, cx);
                }
                self.sends_queue_after_stop = false;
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
                self.sends_queue_after_stop = false;
                self.note_turn_end(None, false, cx);
                if let Some(error) = thread.read(cx).local_execution_error() {
                    self.error = Some(format!("{error:#}").into());
                }
            }
            AcpThreadEvent::LoadError(error) => {
                self.disconnected(Some(error.to_string().into()), cx);
            }
            AcpThreadEvent::ConnectionLost => self.disconnected(None, cx),
            AcpThreadEvent::LocationChanged(location) => {
                self.agent_moved(location.clone(), window, cx);
            }
            AcpThreadEvent::ElicitationRequested(id) => self.add_question(id.clone(), window, cx),
            AcpThreadEvent::ElicitationResponded(id) => self.remove_question(id, window, cx),
            _ => {}
        }
        self.sync_rows(cx);
        self.refresh_while_running(cx);
        cx.notify();
    }

    fn disconnected(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.is_disconnected = true;
        self.changes.update(cx, |changes, cx| changes.end_turn(cx));
        self.retry = None;
        self.error = error;
        cx.emit(ThreadViewEvent::Disconnected);
    }

    /// Tells the composer what the agent offers and accepts.
    fn sync_composer(&mut self, cx: &mut Context<Self>) {
        let thread = self.thread.read(cx);
        let accepts_images = thread.prompt_capabilities().image.is_some();
        let commands = thread
            .available_commands()
            .iter()
            .map(|command| crate::composer::AgentCommand {
                name: command.name().to_string().into(),
                description: command.description().to_string().into(),
            })
            .collect();
        let agent_name = self.agent_name.clone();
        self.composer.update(cx, |composer, cx| {
            composer.set_agent_name(agent_name);
            composer.commands = commands;
            composer.set_accepts_images(accepts_images, cx);
        });
    }

    /// Gives the list one item per entry, and prepares new entries for drawing.
    fn sync_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old_count = self.list.item_count().saturating_sub(1);
        let count = self.thread.read(cx).entries().len();
        if count > old_count {
            self.list.splice(old_count..old_count, count - old_count);
        } else if count < old_count {
            self.list.splice(count..old_count, 0);
        }
        for index in old_count.min(count)..count {
            self.sync_message(index, cx);
            self.sync_diff_editors(index, window, cx);
        }
        self.sync_rows(cx);
    }

    /// Lays the entries out again, and measures those that are drawn differently now.
    fn sync_rows(&mut self, cx: &mut Context<Self>) {
        let is_running = self.is_running(cx);
        let entries = self.thread.read(cx).entries();
        let kinds = entries
            .iter()
            .map(|entry| self.entry_kind(entry, cx))
            .collect::<Vec<_>>();
        let last_thought = is_running
            .then(|| match entries.last()? {
                AgentThreadEntry::AssistantMessage(message) => match message.chunks.last()? {
                    AssistantMessageChunk::Thought { .. } => {
                        Some((entries.len() - 1, message.chunks.len() - 1))
                    }
                    AssistantMessageChunk::Message { .. } => None,
                },
                _ => None,
            })
            .flatten();
        for (position, time) in &mut self.thoughts {
            if time.duration.is_none() && Some(*position) != last_thought {
                time.duration = Some(time.started_at.elapsed());
            }
        }
        if let Some(position) = last_thought {
            self.thoughts
                .entry(position)
                .or_insert_with(|| ThoughtTime {
                    started_at: Instant::now(),
                    duration: None,
                });
        }

        let rows = lay_out(&kinds, is_running);
        for (index, row) in rows.iter().enumerate() {
            if self.rows.get(index) != Some(row) && index < self.list.item_count() {
                self.list.remeasure_items(index..index + 1);
            }
        }
        self.rows = rows;
    }

    fn note_turn_start(&mut self, cx: &Context<Self>) {
        let entries = self.thread.read(cx).entries();
        let Some(index) = entries.len().checked_sub(1) else {
            return;
        };
        if matches!(entries[index], AgentThreadEntry::UserMessage(_)) {
            let files = self.starting_turn.take();
            self.active_at = Utc::now();
            self.turns.entry(index).or_insert_with(|| Turn {
                sent_at: local_time(),
                outcome: None,
                files,
            });
        }
    }

    fn note_turn_end(
        &mut self,
        duration: Option<Duration>,
        was_stopped: bool,
        cx: &mut Context<Self>,
    ) {
        self.forget_agent_location(cx);
        self.active_at = Utc::now();
        self.overlap = None;
        self.changes.update(cx, |changes, cx| changes.end_turn(cx));
        if let Some(turn) = self.turns.values_mut().next_back()
            && turn.outcome.is_none()
        {
            turn.outcome = Some(TurnOutcome {
                ended_at: local_time(),
                duration,
                was_stopped,
            });
        }
        self.thread.update(cx, |thread, cx| thread.clear_plan(cx));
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

    /// The editors that show the changes of a tool call.
    pub(crate) fn diff_editors_of<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> impl Iterator<Item = &'a Entity<Editor>> {
        call.content()
            .iter()
            .flat_map(|content| match content {
                ToolCallContent::Diff(diff) | ToolCallContent::LegacyDiff { diff, .. } => {
                    vec![diff.entity_id()]
                }
                ToolCallContent::DiffPatch { render, .. } => render
                    .files
                    .iter()
                    .flat_map(|file| &file.hunks)
                    .map(|hunk| hunk.buffer.entity_id())
                    .collect(),
                _ => Vec::new(),
            })
            .filter_map(|id| self.diff_editors.get(&id))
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

    /// Sends what is in the composer, or queues it while the agent works.
    pub(crate) fn send_message(
        &mut self,
        _: &crate::SendMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.read(cx).is_choosing_mention(cx) {
            cx.propagate();
            return;
        }
        if self.is_disconnected {
            return;
        }
        if self.composer.read(cx).is_empty(cx) {
            if !self.is_running(cx) {
                self.send_next_queued(window, cx);
            }
            return;
        }
        let draft = self
            .composer
            .update(cx, |composer, cx| composer.take(window, cx));
        self.send_or_queue(draft, window, cx);
    }

    /// Sends a message, or queues it while the agent works.
    pub(crate) fn send_or_queue(
        &mut self,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_running(cx) || self.is_disconnected {
            self.queue.push(draft);
            cx.notify();
        } else {
            self.send(draft, window, cx);
        }
    }

    pub(crate) fn send(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let thread = self.thread.read(cx);
        let embeds_text = thread.prompt_capabilities().embedded_context.is_some();
        let connection = thread.connection().clone();
        let mut content = draft
            .attachments
            .iter()
            .map(|attachment| attachment.to_block(embeds_text))
            .collect::<Vec<_>>();
        if !draft.text.is_empty() {
            let text = acp_v2::ContentBlock::from(draft.text.clone());
            if draft.text.starts_with('/') {
                content.insert(0, text);
            } else {
                content.push(text);
            }
        }
        self.error = None;
        self.problem = None;
        self.scroll_to_end(cx);
        self.last_sent = Some(draft.clone());
        self.note_overlap(cx);

        self.pending_restore = None;
        let (turn, ready) = self
            .changes
            .update(cx, |changes, cx| changes.start_turn(cx));
        self.starting_turn = Some(turn);
        let submission = self
            .thread
            .update(cx, |thread, cx| thread.send_after(ready, content, cx));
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
                if this.composer.read(cx).is_empty(cx) {
                    this.composer
                        .update(cx, |composer, cx| composer.set_draft(draft, window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.refresh_while_running(cx);
        cx.notify();
    }

    /// Sends the next message of the queue once the turn that just ended is settled.
    fn send_queue_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.queue.is_empty() {
            cx.defer_in(window, |this, window, cx| this.send_next_queued(window, cx));
        }
    }

    pub(crate) fn send_next_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.queue.is_empty() && !self.is_disconnected && !self.is_running(cx) {
            let draft = self.queue.remove(0);
            self.send(draft, window, cx);
        }
    }

    /// Sends a queued message now. If the agent works, it is stopped first.
    pub(crate) fn send_queued_now(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.queue.len() {
            return;
        }
        let draft = self.queue.remove(index);
        self.queue.insert(0, draft);
        if self.is_running(cx) {
            self.sends_queue_after_stop = true;
            self.cancel_turn(cx);
        } else {
            self.send_next_queued(window, cx);
        }
        cx.notify();
    }

    /// Brings back what the user wrote before: a queued message, or one that was sent.
    fn recall(&mut self, earlier: bool, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer.clone();
        if composer.read(cx).is_choosing_mention(cx) {
            cx.propagate();
            return;
        }
        if earlier
            && composer.read(cx).is_empty(cx)
            && let Some(draft) = self.queue.pop()
        {
            composer.update(cx, |composer, cx| composer.set_draft(draft, window, cx));
            cx.notify();
            return;
        }
        let mut messages = self
            .thread
            .read(cx)
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                AgentThreadEntry::UserMessage(message) => Some(message_text(&message.content)),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        messages.dedup();
        let recalled = composer.update(cx, |composer, cx| {
            composer.recall(earlier, &messages, window, cx)
        });
        if !recalled {
            cx.propagate();
        }
    }

    pub(crate) fn retry_turn(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let (_, ready) = self
            .changes
            .update(cx, |changes, cx| changes.start_turn(cx));
        cx.spawn(async move |this, cx| {
            ready.await;
            let Ok(submission) = this.update(cx, |this, cx| {
                let submission = this.thread.update(cx, |thread, cx| thread.retry(cx));
                this.refresh_while_running(cx);
                submission
            }) else {
                return;
            };
            if let Err(error) = submission.await {
                this.update(cx, |this, cx| {
                    this.set_error(SharedString::from(format!("{error:#}")), cx)
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn stop(
        &mut self,
        _: &crate::StopGeneration,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_asking_to_restore() {
            self.cancel_restore(cx);
            return;
        }
        if !self.is_running(cx) || self.composer.read(cx).is_choosing_mention(cx) {
            cx.propagate();
            return;
        }
        self.cancel_turn(cx);
    }

    pub(crate) fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        self.thread
            .update(cx, |thread, cx| thread.cancel(cx))
            .detach_and_log_err(cx);
        cx.notify();
    }

    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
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
            None if is_web_address(url) => cx.open_url(url),
            None => workspace.update(cx, |workspace, cx| {
                let url = crate::prose::visible(&util::truncate_and_trailoff(url, 200));
                workspace.show_error(format!("Links like {url} are not opened"), cx)
            }),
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

    /// Typing after a click into the transcript goes to the composer.
    fn type_into_composer(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.composer.focus_handle(cx);
        let modifiers = event.keystroke.modifiers;
        if focus.contains_focused(window, cx)
            || self.is_answering(window, cx)
            || modifiers.platform
            || modifiers.control
            || modifiers.function
        {
            return;
        }
        let Some(text) = event.keystroke.key_char.clone().filter(|text| {
            text.chars()
                .all(|character| !character.is_whitespace() && !character.is_control())
        }) else {
            return;
        };
        cx.stop_propagation();
        focus.focus(window, cx);
        let editor = self.composer.read(cx).editor.clone();
        editor.update(cx, |editor, cx| editor.handle_input(&text, window, cx));
    }

    fn render_transcript(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.thread.read(cx).entries().is_empty() {
            return self.render_welcome(cx);
        }
        let distance =
            self.list.max_offset_for_scrollbar().y + self.list.scroll_px_offset_for_scrollbar().y;
        let is_at_end = self.list.is_following_tail() || distance < NEAR_END;
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(list(self.list.clone(), cx.processor(Self::render_entry)).size_full())
            .vertical_scrollbar_for(&self.list, window, cx)
            .when(!is_at_end, |this| {
                this.child(
                    h_flex()
                        .absolute()
                        .bottom_2()
                        .left_0()
                        .right_0()
                        .justify_center()
                        .child(
                            div()
                                .rounded_full()
                                .border_1()
                                .border_color(cx.theme().colors().border)
                                .bg(cx.theme().colors().elevated_surface_background)
                                .shadow_md()
                                .p_0p5()
                                .child(
                                    IconButton::new("scroll-to-end", IconName::ArrowDown)
                                        .icon_size(IconSize::Small)
                                        .style(ButtonStyle::Transparent)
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

/// Whether a link leads to a page. Other addresses can start any program that has registered for
/// them, with whatever the agent has written into the link.
fn is_web_address(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
}

fn local_time() -> SharedString {
    let now = time::OffsetDateTime::now_utc();
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    time_format::format_time(now.to_offset(offset)).into()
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
        font_features: Some(gpui::FontFeatures::disable_ligatures()),
        ..Default::default()
    });
    editor
}

impl Focusable for ThreadView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::default();
        key_context.add("AgentSession");
        let placeholder = if self.is_running(cx) {
            "Add a message to the queue"
        } else {
            crate::PLACEHOLDER
        };
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx);
        });
        let options = self.render_options(cx);
        let actions = self.render_actions(cx);
        v_flex()
            .key_context(key_context)
            .flex_1()
            .min_h_0()
            .w_full()
            .on_key_down(cx.listener(Self::type_into_composer))
            .on_action(cx.listener(Self::send_message))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                if this.is_answering(window, cx) {
                    this.composer.focus_handle(cx).focus(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::ReviewChanges, window, cx| {
                this.open_review(None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::RecallPreviousMessage, window, cx| {
                    this.recall(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::RecallNextMessage, window, cx| {
                    this.recall(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::AllowPermission, window, cx| {
                this.answer_first_permission(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::RejectPermission, window, cx| {
                    this.answer_first_permission(false, window, cx)
                }),
            )
            .child(self.render_transcript(window, cx))
            .child(self.render_tray(window, cx))
            .child(render_composer(
                &self.composer,
                options,
                actions,
                window,
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_links_only_open_pages() {
        for url in [
            "https://example.com/a?b",
            "HTTP://example.com",
            "mailto:a@example.com",
        ] {
            assert!(is_web_address(url), "{url}");
        }
        for url in [
            "shortcuts://run-shortcut?name=x",
            "flycode://settings",
            "ssh://a",
            "a b",
            "",
        ] {
            assert!(!is_web_address(url), "{url}");
        }
    }
}
