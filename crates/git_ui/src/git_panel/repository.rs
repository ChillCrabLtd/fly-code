//! The branches, tags and stashes in the panel, and the page of the repository that is shown in the
//! center.

use super::GitPanel;
use crate::{
    git_graph::{GitGraph, show_git_view},
    refs_sidebar::{Page, RefsSidebar, RefsSidebarEvent},
};
use git::{Oid, repository::GitAccess};
use gpui::{AnyElement, Context, Entity, EntityId, Subscription, Window};
use ui::prelude::*;
use util::ResultExt as _;
use workspace::Workspace;

/// The sidebar of a repository.
pub(super) struct Sidebar {
    repository_id: EntityId,
    view: Entity<RefsSidebar>,
    _subscription: Subscription,
}

/// The page that the active tab of the workspace shows, if it shows one.
#[derive(Default)]
pub(super) struct ShownPage {
    page: Option<Page>,
    _subscription: Option<Subscription>,
}

/// Shows the repository in the panel, and one of its pages in the center.
pub(super) fn show_repository(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    show_git_view(workspace, false, window, cx);
}

/// Shows the changes of the working copy, with the cursor in the message of the next commit.
pub(crate) fn write_commit_message(
    workspace: &mut Workspace,
    amends: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(view) = show_git_view(workspace, true, window, cx) {
        view.update(cx, |view, cx| view.write_commit_message(amends, window, cx));
    }
}

/// Shows the changes of the working copy.
pub(crate) fn show_local_changes(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    show_page(workspace, Page::LocalChanges, window, cx);
}

/// Shows a page of the repository.
pub(super) fn show_page(
    workspace: &mut Workspace,
    page: Page,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(view) = show_git_view(workspace, true, window, cx) {
        view.update(cx, |view, cx| view.show(page, None, window, cx));
    }
}

impl GitPanel {
    fn show_in_git_view(
        &mut self,
        page: Page,
        commit: Option<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    if let Some(view) = show_git_view(workspace, true, window, cx) {
                        view.update(cx, |view, cx| view.show(page, commit, window, cx));
                    }
                })
                .log_err();
        });
    }

    /// Follows the active tab, to highlight the page that it shows.
    pub(super) fn follow_git_view(&mut self, cx: &mut Context<Self>) {
        let view = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).active_item_as::<GitGraph>(cx));
        self.shown_page._subscription = view
            .as_ref()
            .map(|view| cx.observe(view, |this, view, cx| this.set_shown_page(Some(&view), cx)));
        self.set_shown_page(view.as_ref(), cx);
    }

    fn set_shown_page(&mut self, view: Option<&Entity<GitGraph>>, cx: &mut Context<Self>) {
        let page = view
            .zip(self.active_repository.as_ref())
            .and_then(|(view, repository)| view.read(cx).shown_page(repository.read(cx).id));
        self.shown_page.page = page;
        if let Some(sidebar) = &self.sidebar {
            sidebar
                .view
                .update(cx, |sidebar, cx| sidebar.set_page(page, cx));
        }
    }

    pub(super) fn is_git_view_shown(&self) -> bool {
        self.shown_page.page.is_some()
    }

    #[cfg(test)]
    pub(super) fn highlighted_page(&self) -> Option<Page> {
        self.shown_page.page
    }

    /// Returns the sidebar of the active repository. It is only created once it can be seen.
    fn sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<RefsSidebar>> {
        let repository = self.active_repository.clone()?;
        if let Some(sidebar) = &self.sidebar
            && sidebar.repository_id == repository.entity_id()
        {
            return Some(sidebar.view.clone());
        }
        let page = self.shown_page.page;
        let view = cx.new(|cx| {
            let mut sidebar = RefsSidebar::new(
                &repository,
                &self.project,
                self.workspace.clone(),
                window,
                cx,
            );
            sidebar.set_page(page, cx);
            sidebar
        });
        let subscription =
            cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                RefsSidebarEvent::SelectCommit(commit) => {
                    if let Some(commit) = commit.parse().log_err() {
                        this.show_in_git_view(Page::AllCommits, Some(commit), window, cx);
                    }
                }
                RefsSidebarEvent::ShowPage(page) => this.show_in_git_view(*page, None, window, cx),
            });
        self.sidebar = Some(Sidebar {
            repository_id: repository.entity_id(),
            view: view.clone(),
            _subscription: subscription,
        });
        Some(view)
    }

    pub(super) fn render_repository(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_accessible = matches!(self.git_access, None | Some(Ok(GitAccess::Yes)));
        match self.sidebar(window, cx).filter(|_| is_accessible) {
            Some(sidebar) => div()
                .debug_selector(|| "git-panel-sidebar".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .child(sidebar)
                .into_any_element(),
            None => self.render_empty_state(cx).into_any_element(),
        }
    }
}
