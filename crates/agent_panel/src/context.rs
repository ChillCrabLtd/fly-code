//! How files and text get into the message: from other parts of the app, and by dropping them.

use crate::{
    AgentPanel, View,
    composer::{Composer, action_button, render_composer},
};
use gpui::{AnyElement, Context, Entity, ExternalPaths, Focusable as _, Window};
use std::path::PathBuf;
use ui::{Tooltip, prelude::*};
use workspace::{
    DraggedSelection, DraggedTab, Workspace,
    agent_context::{ContextItem, set_context_receiver},
    item::ItemBufferKind,
};

/// The group of the whole panel, so that the composer can show that files may be dropped.
pub(crate) const DROP_GROUP: &str = "agent-panel-drop";

pub(crate) fn init(cx: &mut App) {
    set_context_receiver(AgentPanel::add_context, cx);
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(
            |workspace, _: &flycode_actions::agent_panel::AddToAgent, window, cx| {
                let editor = workspace
                    .active_item(cx)
                    .and_then(|item| item.act_as::<editor::Editor>(cx));
                let items = editor
                    .map(|editor| editor.update(cx, |editor, cx| editor.agent_context(cx)))
                    .unwrap_or_default();
                if items.is_empty() {
                    cx.propagate();
                } else {
                    AgentPanel::add_context(workspace, items, window, cx);
                }
            },
        );
    })
    .detach();
}

impl AgentPanel {
    /// Opens the panel and adds files or text to the message that the user writes there. Nothing
    /// is sent. If no session is open, the next one starts with it.
    pub fn add_context(
        workspace: &mut Workspace,
        items: Vec<ContextItem>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let Some(panel) = workspace.focus_panel::<Self>(window, cx) else {
            return;
        };
        panel.update(cx, |panel, cx| panel.add_items(items, window, cx));
    }

    fn add_items(&mut self, items: Vec<ContextItem>, window: &mut Window, cx: &mut Context<Self>) {
        if items.is_empty() {
            return;
        }
        let composer = self.current_composer(window, cx);
        composer.update(cx, |composer, cx| composer.add_context(items, cx));
        composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The message box while no session can take it over, if something is in it. Otherwise files
    /// that were added in that state would seem to be lost.
    pub(crate) fn render_waiting_draft(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_drawn_already = match &self.view {
            View::Thread(_) => true,
            View::Starting { .. } => self.has_agents(cx) && self.has_project(cx),
            _ => false,
        };
        let draft = self.draft.clone().filter(|_| !is_drawn_already)?;
        if draft.read(cx).is_empty(cx) {
            return None;
        }
        let reason = if self.agent.is_none() {
            "Choose an Agent to Send This"
        } else {
            "The Agent Is Not Running"
        };
        let send = action_button("send", IconName::ArrowUp, "Send", true, true, cx)
            .tooltip(Tooltip::text(reason))
            .into_any_element();
        Some(render_composer(&draft, [], [send], window, cx).into_any_element())
    }

    pub(crate) fn is_choosing_agent(&self, cx: &App) -> bool {
        self.agent.is_none()
            && matches!(self.view, View::Idle)
            && self.has_agents(cx)
            && self.has_project(cx)
    }

    /// The composer of the shown session, or the one that the next session takes over.
    pub(crate) fn current_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Composer> {
        match &self.view {
            View::Thread(thread) => thread.read(cx).composer.clone(),
            _ => self.draft(window, cx),
        }
    }

    /// Lets the user drop files anywhere on the panel: from the project panel, from the tabs and
    /// from other apps.
    pub(crate) fn accept_drops(
        &self,
        panel: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        panel
            .group(DROP_GROUP)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_items(as_items(paths.paths().to_vec()), window, cx);
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedSelection, window, cx| {
                let project = this.project.read(cx);
                let paths = dragged
                    .items()
                    .filter_map(|entry| {
                        let path = project.path_for_entry(entry.entry_id, cx)?;
                        project.absolute_path(&path, cx)
                    })
                    .collect();
                this.add_items(as_items(paths), window, cx);
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedTab, window, cx| {
                let item = &dragged.item;
                let file = (item.buffer_kind(cx) == ItemBufferKind::Singleton)
                    .then(|| item.project_path(cx))
                    .flatten()
                    .and_then(|path| this.project.read(cx).absolute_path(&path, cx));
                let items = match (file, item.act_as::<editor::Editor>(cx)) {
                    (Some(path), _) => vec![ContextItem::Path(path)],
                    (None, Some(editor)) => {
                        editor.update(cx, |editor, cx| editor.agent_context(cx))
                    }
                    (None, None) => Vec::new(),
                };
                this.add_items(items, window, cx);
            }))
    }
}

fn as_items(paths: Vec<PathBuf>) -> Vec<ContextItem> {
    paths.into_iter().map(ContextItem::Path).collect()
}
