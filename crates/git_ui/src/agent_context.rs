//! Hands commits and changed files to the agent, as text it can read without running git.

use crate::git_operations::GitContext;
use anyhow::{Context as _, Result};
use git::{Oid, repository::DiffType, repository::RepoPath};
use gpui::{App, AsyncWindowContext, Window};
use project::git_store::CommitFile;
use std::fmt::Write as _;
use util::ResultExt as _;
use workspace::agent_context::{ContextItem, add_to_agent};

/// How many files are handed over one by one. More of them are put together into one diff.
const MAX_FILES: usize = 8;

/// Adds a commit with its message and its diff, or with the diff of one of its files.
pub(crate) fn add_commit(
    sha: Oid,
    file: Option<RepoPath>,
    git: &GitContext,
    window: &mut Window,
    cx: &mut App,
) {
    let git = git.clone();
    add_when_ready(git.clone(), window, cx, async move |cx| {
        let repository = git
            .repository
            .upgrade()
            .context("the repository is closed")?;
        let (details, diff) = cx.update(|_, cx| {
            let repository = repository.read(cx);
            (
                repository.show_commit(sha.to_string(), cx),
                repository.load_commit_diff(sha.to_string(), true, cx),
            )
        })?;
        let (details, diff) = (details.await?, diff.await?);
        let name = file.as_ref().map(file_name);
        let is_unchanged = file
            .as_ref()
            .is_some_and(|file| !diff.files.iter().any(|changed| changed.path == *file));
        if let Some(file) = file.as_ref().filter(|_| is_unchanged) {
            let path = cx.update(|_, cx| repository.read(cx).repo_path_to_abs_path(file))?;
            return Ok(vec![ContextItem::Path(path)]);
        }
        let text = cx
            .background_executor()
            .spawn(async move {
                let mut text = format!(
                    "commit {}\nAuthor: {}\n\n{}\n",
                    details.sha,
                    details.author_name,
                    details.message.trim()
                );
                for changed in &diff.files {
                    if file.as_ref().is_none_or(|file| *file == changed.path) {
                        push_diff(&mut text, changed);
                    }
                }
                text
            })
            .await;
        let commit = sha.display_short();
        let title = match name {
            Some(name) => format!("{name} in {commit}"),
            None => format!("Commit {commit}"),
        };
        Ok(ContextItem::snippet(title, &text).into_iter().collect())
    });
}

/// Adds what is not committed yet in the given files. New files are added themselves.
pub(crate) fn add_local_changes(
    files: Vec<RepoPath>,
    git: &GitContext,
    window: &mut Window,
    cx: &mut App,
) {
    if files.is_empty() {
        return;
    }
    let git = git.clone();
    add_when_ready(git.clone(), window, cx, async move |cx| {
        let repository = git
            .repository
            .upgrade()
            .context("the repository is closed")?;
        let diff = repository
            .update(cx, |repository, cx| {
                repository.diff(DiffType::HeadToWorktree, cx)
            })
            .await??;
        let mut items = Vec::new();
        let mut diffs = Vec::new();
        for file in &files {
            match diff_of_file(&diff, file) {
                Some(diff) => diffs.push((file, diff)),
                None => {
                    let path =
                        cx.update(|_, cx| repository.read(cx).repo_path_to_abs_path(file))?;
                    items.push(ContextItem::Path(path));
                }
            }
        }
        if diffs.len() > MAX_FILES {
            let title = format!("Changes in {} files", diffs.len());
            let text = diffs.into_iter().map(|(_, diff)| diff).collect::<String>();
            items.extend(ContextItem::snippet(title, &text));
        } else {
            items.extend(diffs.into_iter().filter_map(|(file, diff)| {
                ContextItem::snippet(format!("Changes in {}", file_name(file)), diff)
            }));
        }
        Ok(items)
    });
}

fn add_when_ready(
    git: GitContext,
    window: &mut Window,
    cx: &mut App,
    items: impl AsyncFnOnce(&mut AsyncWindowContext) -> Result<Vec<ContextItem>> + 'static,
) {
    window
        .spawn(cx, async move |cx| {
            if let Some(items) = items(cx).await.log_err() {
                cx.update(|window, cx| add_to_agent(&git.workspace, items, window, cx))
                    .ok();
            }
        })
        .detach();
}

fn file_name(path: &RepoPath) -> String {
    path.file_name().unwrap_or(path.as_unix_str()).to_string()
}

fn push_diff(text: &mut String, file: &CommitFile) {
    let path = file.path.as_unix_str();
    let (old_path, new_path) = match (&file.old_text, &file.new_text) {
        (None, Some(_)) => ("/dev/null".to_string(), format!("b/{path}")),
        (Some(_), None) => (format!("a/{path}"), "/dev/null".to_string()),
        _ => (format!("a/{path}"), format!("b/{path}")),
    };
    writeln!(text, "\n--- {old_path}\n+++ {new_path}").ok();
    if file.is_binary {
        text.push_str("The file is binary.\n");
    } else {
        text.push_str(&language::unified_diff(
            file.old_text.as_deref().unwrap_or_default(),
            file.new_text.as_deref().unwrap_or_default(),
        ));
    }
}

/// The part of git's output that is about one file.
fn diff_of_file<'a>(diff: &'a str, file: &RepoPath) -> Option<&'a str> {
    const HEADER: &str = "diff --git ";
    let path = file.as_unix_str();
    let is_header = |line: &str| {
        line.strip_prefix(HEADER)
            .is_some_and(|paths| paths.trim_end().ends_with(&format!(" b/{path}")))
    };
    let mut start = None;
    let mut offset = 0;
    for line in diff.split_inclusive('\n') {
        if start.is_some() && line.starts_with(HEADER) {
            break;
        }
        if start.is_none() && is_header(line) {
            start = Some(offset);
        }
        offset += line.len();
    }
    start.map(|start| &diff[start..offset])
}
