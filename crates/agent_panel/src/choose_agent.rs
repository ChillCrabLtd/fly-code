//! What the panel shows before an agent was chosen.
//!
//! An agent is a program of somebody else, so none is started until the user has picked it once.

use crate::{AgentPanel, manage_agents, prose::MAX_CONTENT_WIDTH, welcome::line};
use gpui::{AnyElement, Context};
use project::trusted_worktrees::TrustedWorktrees;
use ui::prelude::*;

impl AgentPanel {
    pub(crate) fn render_agent_choice(&self, cx: &mut Context<Self>) -> AnyElement {
        let worktree_store = self.project.read(cx).worktree_store();
        let is_restricted = TrustedWorktrees::has_restricted_worktrees(&worktree_store, cx);
        let connections = self.connections.read(cx);
        let agents = connections
            .agents(cx)
            .into_iter()
            .map(|agent| {
                let name = connections.agent_name(&agent, cx);
                let icon = self.agent_icon(&agent, cx);
                (agent, name, icon)
            })
            .collect::<Vec<_>>();
        v_flex()
            .id("agent-choice")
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
                        v_flex()
                            .px_2()
                            .gap_1()
                            .child(
                                Label::new("Choose an agent")
                                    .size(LabelSize::Custom(rems_from_px(18_f32)))
                                    .weight(gpui::FontWeight::SEMIBOLD),
                            )
                            .child(
                                Label::new(if is_restricted {
                                    "You have not trusted this project. An agent also follows \
                                     the settings of the project, which can run programs."
                                } else {
                                    "It starts now, and later whenever you open this panel."
                                })
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .children(agents.into_iter().enumerate().map(
                                |(index, (agent, name, icon))| {
                                    line(("choose-agent", index).into(), icon, name, None, cx)
                                        .when(index == 0, |this| {
                                            this.track_focus(&self.choice_focus_handle)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.focus_handle.focus(window, cx);
                                            this.select_agent(agent.clone(), window, cx);
                                        }))
                                },
                            )),
                    )
                    .child(
                        div().child(
                            line(
                                "manage-agents".into(),
                                Icon::new(IconName::Settings),
                                "Manage Agents…".into(),
                                None,
                                cx,
                            )
                            .on_click(|_, window, cx| window.dispatch_action(manage_agents(), cx)),
                        ),
                    ),
            )
            .into_any_element()
    }
}
