//! What the panel shows at first: the pages, branches, tags and stashes of the repository. The
//! pages themselves are in a tab of the workspace.

use super::*;
use crate::{
    git_graph::GitGraph,
    refs_sidebar::{RefsSidebar, RefsSidebarEvent},
};
use gpui::EntityId;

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
    if let Some(panel) = workspace.panel::<GitPanel>(cx) {
        panel.update(cx, |panel, cx| {
            panel.set_active_tab(GitPanelTab::Repository, window, cx)
        });
    }
    show_git_view(workspace, false, window, cx);
}

/// Shows the changes of the working copy, with the cursor in the message of the next commit.
pub(super) fn write_commit_message(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(view) = show_git_view(workspace, true, window, cx) {
        view.update(cx, |view, cx| view.write_commit_message(window, cx));
    }
}

impl GitPanel {
    pub(super) fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.show_in_git_view(page, None, window, cx);
    }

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
            let mut sidebar = RefsSidebar::new(&repository, self.workspace.clone(), window, cx);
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
                RefsSidebarEvent::ShowPage(page) => this.show_page(*page, window, cx),
            });
        self.sidebar = Some(Sidebar {
            repository_id: repository.entity_id(),
            view: view.clone(),
            _subscription: subscription,
        });
        Some(view)
    }

    pub(super) fn render_repository_tab(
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

    /// Leads from the lists of changes or commits back to the repository.
    pub(super) fn render_back_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        IconButton::new("back-to-repository", IconName::ArrowLeft)
            .icon_size(IconSize::Small)
            .tooltip(Tooltip::text("Back to Branches"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_active_tab(GitPanelTab::Repository, window, cx);
            }))
    }
}
