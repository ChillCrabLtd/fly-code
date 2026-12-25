//! What a session shows before the first message: ideas for one, and earlier sessions.

use crate::{
    NewWorktreeSession,
    composer::Composer,
    prose::MAX_CONTENT_WIDTH,
    thread_view::{ThreadView, ThreadViewEvent},
};
use acp_thread::AgentSessionInfo;
use gpui::{AnyElement, App, Context, Entity, Focusable as _, SharedString, Window};
use std::rc::Rc;
use ui::{Tooltip, prelude::*};

/// How many earlier sessions are offered. The menu in the header has more.
const MAX_RECENT_SESSIONS: usize = 4;

struct Idea {
    icon: IconName,
    title: &'static str,
    prompt: &'static str,
}

/// First messages that fit any project. One that ends with `@` asks for a file next.
const IDEAS: [Idea; 4] = [
    Idea {
        icon: IconName::ListTree,
        title: "Explain this project",
        prompt: "Explain how this project is organized and where to start reading.",
    },
    Idea {
        icon: IconName::Diff,
        title: "Review my changes",
        prompt: "Review my uncommitted changes. Look for bugs, missing cases and unclear code.",
    },
    Idea {
        icon: IconName::Debug,
        title: "Fix a bug",
        prompt: "Find the cause of this bug and fix it: ",
    },
    Idea {
        icon: IconName::CheckDouble,
        title: "Write tests for a file",
        prompt: "Write tests for @",
    },
];

fn use_idea(composer: &Entity<Composer>, prompt: &str, window: &mut Window, cx: &mut App) {
    composer.update(cx, |composer, cx| {
        composer.focus_handle(cx).focus(window, cx);
        let text = prompt.trim_end_matches('@');
        composer.set_text(text, window, cx);
        if prompt.ends_with('@') {
            composer
                .editor
                .update(cx, |editor, cx| editor.handle_input("@", window, cx));
        }
    });
}

/// The offer to start the session in a new worktree instead.
pub(crate) struct WorktreeOffer {
    /// The name of a session that works in this folder already.
    pub other_session: Option<SharedString>,
}

type OpenSession = Rc<dyn Fn(AgentSessionInfo, &mut Window, &mut App)>;

pub(crate) fn render_welcome(
    composer: &Entity<Composer>,
    recent: &[AgentSessionInfo],
    open_session: OpenSession,
    worktree: Option<WorktreeOffer>,
    cx: &App,
) -> AnyElement {
    let now = chrono::Utc::now();
    let recent = recent
        .iter()
        .take(MAX_RECENT_SESSIONS)
        .cloned()
        .collect::<Vec<_>>();
    v_flex()
        .id("welcome")
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .max_w(MAX_CONTENT_WIDTH)
                .px_4()
                .pt(rems_from_px(40_f32))
                .pb_4()
                .gap_5()
                .child(
                    div().px_2().child(
                        Label::new("What should we work on?")
                            .size(LabelSize::Custom(rems_from_px(18_f32)))
                            .weight(gpui::FontWeight::SEMIBOLD),
                    ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .children(IDEAS.iter().enumerate().map(|(index, idea)| {
                            let composer = composer.clone();
                            line(
                                ("idea", index).into(),
                                Icon::new(idea.icon),
                                idea.title.into(),
                                None,
                                cx,
                            )
                            .on_click(move |_, window, cx| {
                                use_idea(&composer, idea.prompt, window, cx)
                            })
                        })),
                )
                .children(worktree.map(|offer| render_worktree_offer(offer, cx)))
                .when(!recent.is_empty(), |this| {
                    this.child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div().px_2().child(
                                    Label::new("Recent sessions")
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                            )
                            .child(
                                v_flex()
                                    .w_full()
                                    .children(recent.into_iter().enumerate().map(
                                        |(index, session)| {
                                            let open_session = open_session.clone();
                                            let age = session.updated_at.map(|updated_at| {
                                                short_age(now.signed_duration_since(updated_at))
                                            });
                                            line(
                                                ("recent-session", index).into(),
                                                Icon::new(IconName::HistoryRerun),
                                                session_title(&session),
                                                age,
                                                cx,
                                            )
                                            .on_click(
                                                move |_, window, cx| {
                                                    open_session(session.clone(), window, cx)
                                                },
                                            )
                                        },
                                    )),
                            ),
                    )
                }),
        )
        .into_any_element()
}

fn render_worktree_offer(offer: WorktreeOffer, cx: &App) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_1()
        .children(offer.other_session.map(|title| {
            div().px_2().child(
                Label::new(format!(
                    "“{title}” is working in this folder. In a worktree, the agents do not change \
                     each other's files."
                ))
                .size(LabelSize::Small)
                .color(Color::Muted),
            )
        }))
        .child(
            line(
                "new-worktree".into(),
                Icon::new(IconName::GitWorktree),
                "Start in a new worktree…".into(),
                None,
                cx,
            )
            .tooltip(Tooltip::for_action_title(
                "New Session in Its Own Window and Branch",
                &NewWorktreeSession,
            ))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewWorktreeSession), cx)),
        )
}

pub(crate) fn line(
    id: ElementId,
    icon: Icon,
    title: SharedString,
    detail: Option<SharedString>,
    cx: &App,
) -> gpui::Stateful<Div> {
    let colors = cx.theme().colors();
    let (hover, focused) = (colors.ghost_element_hover, colors.border_focused);
    h_flex()
        .id(id)
        .w_full()
        .h(rems_from_px(32_f32))
        .px_2()
        .gap_2p5()
        .rounded_md()
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .tab_index(0)
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .focus_visible(move |style| style.border_color(focused))
        .hover(move |style| style.bg(hover))
        .child(icon.size(IconSize::Small).color(Color::Muted))
        .child(div().flex_1().min_w_0().child(Label::new(title).truncate()))
        .children(detail.map(|detail| {
            Label::new(detail)
                .size(LabelSize::Small)
                .color(Color::Placeholder)
        }))
}

pub(crate) fn session_title(session: &AgentSessionInfo) -> SharedString {
    session
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| "Untitled Session".into())
}

/// A duration such as `5m`, `3h` or `12d`.
pub(crate) fn short_age(age: chrono::TimeDelta) -> SharedString {
    if age.num_minutes() < 1 {
        "now".into()
    } else if age.num_hours() < 1 {
        format!("{}m", age.num_minutes()).into()
    } else if age.num_days() < 1 {
        format!("{}h", age.num_hours()).into()
    } else {
        format!("{}d", age.num_days()).into()
    }
}

impl ThreadView {
    pub(crate) fn render_welcome(&self, cx: &Context<Self>) -> AnyElement {
        let session = self.session_id(cx);
        let recent = self
            .connections
            .read(cx)
            .past_sessions(self.agent())
            .iter()
            .filter(|past| past.session_id != session)
            .cloned()
            .collect::<Vec<_>>();
        let this = cx.weak_entity();
        let open_session = move |session: AgentSessionInfo, _: &mut Window, cx: &mut App| {
            this.update(cx, |_, cx| cx.emit(ThreadViewEvent::OpenSession(session)))
                .ok();
        };
        let worktree = self.can_use_worktree(cx).then(|| WorktreeOffer {
            other_session: self
                .other_working_session(cx.entity_id(), cx)
                .map(|session| session.title.clone()),
        });
        render_welcome(&self.composer, &recent, Rc::new(open_session), worktree, cx)
    }
}
