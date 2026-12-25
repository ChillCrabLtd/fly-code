//! The state of the sessions of all windows in the status bar. Nothing is shown while nothing is
//! going on.

use crate::{
    AgentPanel,
    attention::SessionState,
    registry::{SessionHandle, SessionRegistry},
};
use gpui::{Context, Entity, EntityId, SharedString, Subscription, Window};
use ui::{ButtonLike, Indicator, Tooltip, prelude::*};
use workspace::{HideStatusItem, StatusItemView, item::ItemHandle};

/// How many sessions the tooltip names.
const MAX_LISTED: usize = 8;

pub(crate) struct AgentStatus {
    shown: Vec<ShownSession>,
    _subscription: Subscription,
}

#[derive(PartialEq)]
struct ShownSession {
    state: SessionState,
    title: SharedString,
    /// The project of the session, if another window has it.
    elsewhere: Option<SharedString>,
    handle: SessionHandle,
}

impl AgentStatus {
    pub(crate) fn new(panel: &Entity<AgentPanel>, cx: &mut Context<Self>) -> Self {
        let panel = panel.entity_id();
        let registry = SessionRegistry::global(cx);
        Self {
            shown: Self::sessions(panel, registry.read(cx)),
            _subscription: cx.observe(&registry, move |this, registry, cx| {
                let shown = Self::sessions(panel, registry.read(cx));
                if this.shown != shown {
                    this.shown = shown;
                    cx.notify();
                }
            }),
        }
    }

    fn sessions(panel: EntityId, registry: &SessionRegistry) -> Vec<ShownSession> {
        registry
            .busy_sessions(panel)
            .into_iter()
            .map(|(state, session)| ShownSession {
                state,
                title: session.title.clone(),
                elsewhere: (session.handle.panel.entity_id() != panel)
                    .then(|| session.project.clone()),
                handle: session.handle.clone(),
            })
            .collect()
    }
}

impl Render for AgentStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(first) = self.shown.first() else {
            return div().hidden();
        };
        let label = first.state.label();
        let others = self.shown.len() - 1;
        let mut sessions = self
            .shown
            .iter()
            .take(MAX_LISTED)
            .map(|session| match &session.elsewhere {
                Some(project) => {
                    format!("{} ({project}): {}", session.title, session.state.label())
                }
                None => format!("{}: {}", session.title, session.state.label()),
            })
            .collect::<Vec<_>>();
        if self.shown.len() > MAX_LISTED {
            sessions.push(format!("{} more", self.shown.len() - MAX_LISTED));
        }
        let sessions = sessions.join("\n");
        div().child(
            ButtonLike::new("agent-status")
                .tab_index(0isize)
                .aria_label(format!("Agent sessions: {label}"))
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(Indicator::dot().color(first.state.color()))
                        .child(Label::new(label).size(LabelSize::Small))
                        .children(first.elsewhere.clone().map(|project| {
                            div().max_w(rems_from_px(140_f32)).min_w_0().child(
                                Label::new(project)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            )
                        }))
                        .when(others > 0, |this| {
                            this.child(
                                Label::new(format!("+{others}"))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        }),
                )
                .tooltip(Tooltip::text(sessions))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(session) = this.shown.first() {
                        session.handle.clone().show_soon(cx);
                    }
                })),
        )
    }
}

impl StatusItemView for AgentStatus {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    /// The item is only there while an agent works or waits, so there is nothing to hide.
    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        None
    }
}
