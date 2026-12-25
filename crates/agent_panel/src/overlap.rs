//! Notices when two sessions work in the same folder, where they can undo each other's changes.

use crate::{
    registry::{OpenSession, SessionRegistry},
    thread_view::{ThreadView, ThreadViewEvent},
};
use gpui::{App, Context, EntityId, SharedString};
use std::{path::Path, sync::Arc};

/// Another session that works in the same folder.
#[derive(Clone)]
pub(crate) struct Overlap {
    other: EntityId,
    pub title: SharedString,
}

impl ThreadView {
    fn folders(&self, cx: &App) -> Vec<Arc<Path>> {
        self.project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).abs_path())
            .collect()
    }

    /// The session that works in the folder of this one at the moment.
    pub(crate) fn other_working_session<'a>(
        &self,
        id: EntityId,
        cx: &'a App,
    ) -> Option<&'a OpenSession> {
        SessionRegistry::read_global(cx)?.working_in(&self.folders(cx), id)
    }

    /// Remembers whether another session already works here when a turn starts. Only the later one
    /// tells the user.
    pub(crate) fn note_overlap(&mut self, cx: &mut Context<Self>) {
        self.overlap = self
            .other_working_session(cx.entity_id(), cx)
            .map(|session| Overlap {
                other: session.handle.id(),
                title: session.title.clone(),
            });
    }

    /// The overlap that the user should know about: both sessions are still at work.
    pub(crate) fn current_overlap(&self, cx: &App) -> Option<&Overlap> {
        let overlap = self.overlap.as_ref()?;
        let registry = SessionRegistry::read_global(cx)?;
        (self.is_running(cx) && registry.is_working(overlap.other)).then_some(overlap)
    }

    /// Offers to go on in a worktree with the message that was just sent.
    pub(crate) fn move_to_worktree(&mut self, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::MoveToWorktree);
    }
}
