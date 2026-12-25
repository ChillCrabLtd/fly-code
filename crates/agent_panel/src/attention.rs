//! Tells the user when a session needs them or is done, unless they are looking at it.
//!
//! What a session wants is a [`SessionState`]. The status bar shows the most urgent one. While the
//! window is in the background, the system says it too.

use crate::{AgentPanel, View, registry::SessionHandle, thread_view::ThreadView};
use acp_thread::{AcpThread, AcpThreadEvent, ElicitationStatus};
use agent_client_protocol::v2::schema as acp_v2;
use collections::HashMap;
use gpui::{App, Context, Entity, Global, SharedString, SystemNotification, WeakEntity, Window};
use std::time::Duration;
use ui::prelude::*;

/// How long a request has to wait before it is announced. Some are settled right away without the
/// user, as when the agent takes them back.
const ANNOUNCE_DELAY: Duration = Duration::from_millis(400);

/// What is going on in a session, from the most urgent to the least.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SessionState {
    NeedsApproval,
    NeedsAnswer,
    /// The last turn has failed and the user has not seen it yet.
    Failed,
    /// The last turn is over and the user has not seen it yet.
    Done,
    Working,
}

impl SessionState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NeedsApproval => "Needs approval",
            Self::NeedsAnswer => "Has a question",
            Self::Failed => "Failed",
            Self::Done => "Done",
            Self::Working => "Working",
        }
    }

    /// What follows after the name or the number of the sessions, as in “One needs approval”.
    pub(crate) fn phrase(self) -> &'static str {
        match self {
            Self::NeedsApproval => "needs approval",
            Self::NeedsAnswer => "has a question",
            Self::Failed => "has failed",
            Self::Done => "is done",
            Self::Working => "is working",
        }
    }

    pub(crate) fn color(self) -> Color {
        match self {
            Self::NeedsApproval | Self::NeedsAnswer => Color::Warning,
            Self::Failed => Color::Error,
            Self::Done => Color::Success,
            Self::Working => Color::Accent,
        }
    }

    /// Whether the user has to do something before the agent goes on.
    pub(crate) fn is_waiting(self) -> bool {
        matches!(self, Self::NeedsApproval | Self::NeedsAnswer)
    }
}

/// The sessions that system notifications lead to, by the tag of the notification.
#[derive(Default)]
struct Announced(HashMap<SharedString, SessionHandle>);

impl Global for Announced {}

pub(crate) fn init(cx: &mut App) {
    cx.on_system_notification_response(|response, cx| {
        let session = cx
            .try_global::<Announced>()
            .and_then(|announced| announced.0.get(&response.tag).cloned());
        match session {
            Some(session) => session.show(cx),
            None => cx.activate(true),
        }
    });
}

/// Identifies the notification of a session. A newer one replaces the older one. The process is a
/// part of it, because notifications outlive the app.
fn notification_tag(thread: &Entity<ThreadView>) -> SharedString {
    format!(
        "agent-session-{}-{}",
        std::process::id(),
        thread.entity_id().as_u64()
    )
    .into()
}

impl ThreadView {
    /// How many questions the agent waits for an answer to.
    pub(crate) fn pending_questions(&self, cx: &App) -> usize {
        self.thread
            .read(cx)
            .entries()
            .iter()
            .filter(|entry| match entry {
                acp_thread::AgentThreadEntry::Elicitation(id) => self
                    .thread
                    .read(cx)
                    .elicitation(id)
                    .is_some_and(|(_, question)| {
                        matches!(question.status, ElicitationStatus::Pending { .. })
                    }),
                _ => false,
            })
            .count()
    }
}

impl AgentPanel {
    /// Shows a session, wherever the user is in the window.
    pub(crate) fn reveal_thread(
        workspace: &mut workspace::Workspace,
        thread: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<workspace::Workspace>,
    ) {
        let Some(panel) = workspace.focus_panel::<Self>(window, cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            if panel.threads.contains(&thread) {
                panel.focus_handle.focus(window, cx);
                panel.show_thread(thread, window, cx);
            }
        });
    }

    pub(crate) fn session_state(
        &self,
        thread: &Entity<ThreadView>,
        cx: &App,
    ) -> Option<SessionState> {
        let view = thread.read(cx);
        if view.pending_permissions(cx) > 0 {
            Some(SessionState::NeedsApproval)
        } else if view.pending_questions(cx) > 0 {
            Some(SessionState::NeedsAnswer)
        } else if view.is_running(cx) {
            Some(SessionState::Working)
        } else {
            self.unseen.get(&thread.entity_id()).copied()
        }
    }

    fn is_seen(&self, thread: &Entity<ThreadView>, window: &Window) -> bool {
        self.is_active && window.is_window_active() && self.is_shown(thread)
    }

    /// Forgets that the shown session has something new, if the user is looking at it.
    pub(crate) fn mark_seen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let View::Thread(thread) = &self.view else {
            return;
        };
        if self.is_seen(thread, window) {
            let thread = thread.clone();
            self.unseen.remove(&thread.entity_id());
            withdraw(&thread, cx);
            cx.notify();
        }
    }

    pub(crate) fn forget_attention(&mut self, thread: &Entity<ThreadView>, cx: &mut App) {
        self.unseen.remove(&thread.entity_id());
        withdraw(thread, cx);
    }

    pub(crate) fn note_session_event(
        &mut self,
        thread: &WeakEntity<ThreadView>,
        event: &AcpThreadEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = thread.upgrade() else {
            return;
        };
        match event {
            AcpThreadEvent::ToolAuthorizationRequested(_)
            | AcpThreadEvent::ElicitationRequested(_) => {
                self.announce_request(&thread, window, cx);
            }
            AcpThreadEvent::ToolAuthorizationReceived(_)
            | AcpThreadEvent::ElicitationResponded(_) => {
                if !self
                    .session_state(&thread, cx)
                    .is_some_and(SessionState::is_waiting)
                {
                    withdraw(&thread, cx);
                }
            }
            AcpThreadEvent::Stopped { stop_reason, .. } => match stop_reason {
                Some(acp_v2::StopReason::Cancelled) => {}
                Some(acp_v2::StopReason::EndTurn) | None => {
                    if thread.read(cx).queue.is_empty() {
                        self.turn_ended(&thread, SessionState::Done, window, cx);
                    }
                }
                Some(_) => self.turn_ended(&thread, SessionState::Failed, window, cx),
            },
            AcpThreadEvent::Error => self.turn_ended(&thread, SessionState::Failed, window, cx),
            AcpThreadEvent::ConnectionLost | AcpThreadEvent::LoadError(_) => {
                let was_working = thread
                    .read(cx)
                    .turns
                    .values()
                    .next_back()
                    .is_some_and(|turn| turn.outcome.is_none());
                if was_working {
                    self.turn_ended(&thread, SessionState::Failed, window, cx);
                }
            }
            AcpThreadEvent::StatusChanged => {
                if thread.read(cx).is_running(cx)
                    && self.unseen.remove(&thread.entity_id()).is_some()
                {
                    withdraw(&thread, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn turn_ended(
        &mut self,
        thread: &Entity<ThreadView>,
        outcome: SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.threads.contains(thread) && !self.is_seen(thread, window) {
            self.unseen.insert(thread.entity_id(), outcome);
            self.announce(thread, outcome, window, cx);
        }
    }

    fn announce_request(
        &mut self,
        thread: &Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = thread.clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(ANNOUNCE_DELAY).await;
            this.update_in(cx, |this, window, cx| {
                let state = this
                    .session_state(&thread, cx)
                    .filter(|state| state.is_waiting());
                if let Some(state) = state
                    && this.threads.contains(&thread)
                    && !this.is_seen(&thread, window)
                {
                    this.announce(&thread, state, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Lets the system tell the user, if the window is in the background. In the foreground the
    /// status bar is enough. If the user does not allow notifications, only the icon of the app
    /// asks for attention.
    fn announce(
        &self,
        thread: &Entity<ThreadView>,
        state: SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.is_window_active() {
            return;
        }
        let view = thread.read(cx);
        let agent = &view.agent_name;
        let news = match state {
            SessionState::NeedsApproval => format!("{agent} needs your approval"),
            SessionState::NeedsAnswer => format!("{agent} has a question"),
            SessionState::Failed => format!("{agent} could not finish"),
            SessionState::Done => format!("{agent} is done"),
            SessionState::Working => return,
        };
        let project = self
            .project
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).root_name_str().to_string());
        let title = view.title(cx);
        let tag = notification_tag(thread);
        let session = SessionHandle {
            window: window.window_handle(),
            panel: cx.weak_entity(),
            thread: thread.downgrade(),
        };
        cx.default_global::<Announced>()
            .0
            .insert(tag.clone(), session);
        cx.show_system_notification(SystemNotification {
            tag,
            title: project
                .map(|project| format!("{project}: {title}").into())
                .unwrap_or(title),
            body: news.into(),
            actions: Vec::new(),
        });
        window.request_attention();
    }

    pub(crate) fn watch_session(
        &mut self,
        view: &Entity<ThreadView>,
        thread: &Entity<AcpThread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = view.downgrade();
        self._thread_subscriptions.push(cx.subscribe_in(
            thread,
            window,
            move |this, _, event, window, cx| this.note_session_event(&view, event, window, cx),
        ));
    }
}

/// Takes the notification of a session back, as the user knows by now.
fn withdraw(thread: &Entity<ThreadView>, cx: &mut App) {
    let tag = notification_tag(thread);
    let was_announced = cx
        .try_global::<Announced>()
        .is_some_and(|announced| announced.0.contains_key(&tag));
    if was_announced {
        cx.global_mut::<Announced>().0.remove(&tag);
        cx.dismiss_system_notification(&tag).detach();
    }
}
