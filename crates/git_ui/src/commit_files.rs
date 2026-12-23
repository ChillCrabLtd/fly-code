//! Opens files as they were in a commit.

use crate::{
    commit_view::{GitBlob, build_buffer, worktree_id_for_repo_path},
    git_operations::GitContext,
    image_diff_view::{ImageDiffView, ImageVersion, is_image_path},
    picker_prompt,
};
use anyhow::{Context as _, Result, anyhow, ensure};
use editor::Editor;
use git::{Oid, repository::RepoPath};
use gpui::{App, AsyncWindowContext, SharedString, Window};
use std::sync::Arc;
use ui::prelude::*;
use workspace::notifications::DetachAndPromptErr as _;

/// Lets the user pick one of the files that a commit contains, and opens it.
pub(crate) fn browse(commit: Oid, git: &GitContext, window: &mut Window, cx: &mut App) {
    let git = git.clone();
    window
        .spawn(cx, async move |cx| pick_and_open(commit, git, cx).await)
        .detach_and_prompt_err("Cannot open the file", window, cx, |error, _, _| {
            Some(error.to_string())
        });
}

async fn pick_and_open(commit: Oid, git: GitContext, cx: &mut AsyncWindowContext) -> Result<()> {
    let files = git
        .repository
        .update(cx, |repository, _| repository.files_at(commit.to_string()))?
        .await??;
    ensure!(!files.is_empty(), "the commit has no files");
    let paths = files
        .iter()
        .map(|path| SharedString::from(path.as_unix_str().to_string()))
        .collect::<Vec<_>>();
    let picked = cx.update(|window, cx| {
        let prompt = format!("Open a file of {}…", commit.display_short());
        picker_prompt::prompt_for_path(&prompt, paths, git.workspace.clone(), window, cx)
    })?;
    let Some(path) = picked.await.and_then(|index| files.into_iter().nth(index)) else {
        return Ok(());
    };
    open(commit, path, &git, cx).await
}

async fn open(
    commit: Oid,
    path: RepoPath,
    git: &GitContext,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    if is_image_path(&path) {
        return cx.update(|window, cx| {
            ImageDiffView::open(path, vec![ImageVersion::Commit(commit)], git, window, cx)
        });
    }

    let repository = git
        .repository
        .upgrade()
        .context("the repository is closed")?;
    let (languages, worktree_id) = git.workspace.read_with(cx, |workspace, cx| {
        let project = workspace.project().read(cx);
        let worktree_id = worktree_id_for_repo_path(repository.read(cx), project, &path, cx);
        (project.languages().clone(), worktree_id)
    })?;
    let content = repository
        .update(cx, |repository, _| {
            repository.load_file_at(commit.to_string(), path.clone())
        })
        .await??
        .with_context(|| format!("the commit has no file {:?}", path.as_unix_str()))?;
    let text = Some(content)
        .filter(|content| !content.contains(&0))
        .and_then(|content| String::from_utf8(content).ok())
        .ok_or_else(|| anyhow!("{:?} is not a text file", path.as_unix_str()))?;

    let file_name = path.file_name().unwrap_or_default();
    let blob = Arc::new(GitBlob {
        display_name: format!("{file_name} @ {}", commit.display_short()),
        path,
        worktree_id: worktree_id.context("the project has no folders")?,
        is_deleted: false,
        is_binary: false,
    });
    let buffer = build_buffer(text, blob, &languages, cx).await?;
    git.workspace.update_in(cx, |workspace, window, cx| {
        let project = workspace.project().clone();
        let editor = cx.new(|cx| {
            let mut editor = Editor::for_buffer(buffer, Some(project), window, cx);
            editor.set_read_only(true);
            editor.set_should_serialize(false, cx);
            editor
        });
        workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
    })
}
