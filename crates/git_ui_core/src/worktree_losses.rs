//! Tells what is lost with the folder of a worktree before it is deleted.

use anyhow::Result;
use git::repository::WorktreeLosses;
use gpui::{AsyncWindowContext, PromptLevel, WeakEntity};
use project::git_store::Repository;
use std::path::PathBuf;

/// What the user has said about removing a worktree.
pub enum Answer {
    /// `needs_force` is whether git refuses it otherwise.
    Remove {
        needs_force: bool,
    },
    Cancel,
    /// Nothing was asked, because the repository is on a machine that cannot tell what is lost.
    NotAsked,
}

/// Lists a few names and how many more there are.
pub fn list_names(names: &[String]) -> String {
    const MAX_COUNT: usize = 6;
    let shown = names.len().min(MAX_COUNT);
    let mut list = names[..shown].join(", ");
    if names.len() > shown {
        list.push_str(&format!(" and {} more", names.len() - shown));
    }
    list
}

/// Says which work is lost, one sentence for each kind.
pub fn describe_losses(losses: &WorktreeLosses) -> Vec<String> {
    let mut sentences = Vec::new();
    let files = list_names(&losses.uncommitted);
    match losses.uncommitted.len() {
        0 => {}
        1 => sentences.push(format!("1 file is not committed and is lost: {files}.")),
        count => sentences.push(format!(
            "{count} files are not committed and are lost: {files}."
        )),
    }
    let commits = losses
        .detached_commits
        .iter()
        .map(|subject| format!("“{subject}”"))
        .collect::<Vec<_>>();
    match commits.as_slice() {
        [] => {}
        [commit] => sentences.push(format!("The commit {commit} is on no branch and is lost.")),
        _ => sentences.push(format!(
            "{} commits are on no branch and are lost: {}.",
            commits.len(),
            list_names(&commits)
        )),
    }
    if losses.has_submodules {
        sentences.push(
            "The submodules in it are deleted too, with commits in them that were not pushed."
                .to_string(),
        );
    }
    sentences
}

/// Says that the folder is deleted, and names what git ignores in it.
pub fn describe_folder(folder: &str, losses: &WorktreeLosses) -> String {
    if losses.ignored.is_empty() {
        format!("The folder {folder} is deleted.")
    } else {
        format!(
            "The folder {folder} is deleted, with everything in it that git ignores: {}.",
            list_names(&losses.ignored)
        )
    }
}

/// Asks whether a worktree that is not open here is to be removed, and names what is lost.
pub async fn ask_to_remove(
    repository: &WeakEntity<Repository>,
    path: PathBuf,
    name: &str,
    cx: &mut AsyncWindowContext,
) -> Result<Answer> {
    let folder = path.display().to_string();
    let losses = repository
        .update(cx, |repository, _| repository.worktree_losses(path))?
        .await?;
    let (mut sentences, needs_force, folder) = match losses {
        Ok(None) => return Ok(Answer::NotAsked),
        Ok(Some(losses)) => (
            describe_losses(&losses),
            losses.needs_force(),
            describe_folder(&folder, &losses),
        ),
        Err(error) => {
            log::error!("Reading the worktree in {folder} failed: {error:#}");
            let unknown = "It could not be checked whether there is work in it that is lost.";
            let folder = format!("The folder {folder} is deleted.");
            (vec![unknown.to_string()], false, folder)
        }
    };
    let has_losses = !sentences.is_empty();
    sentences.push(folder);
    if !has_losses {
        sentences.push("Its branch and commits stay.".to_string());
    }
    let answer = cx.update(|window, cx| {
        window.prompt(
            if has_losses {
                PromptLevel::Critical
            } else {
                PromptLevel::Warning
            },
            &format!("Remove the worktree “{name}”?"),
            Some(&sentences.join("\n\n")),
            &[
                if has_losses {
                    "Remove Anyway"
                } else {
                    "Remove"
                },
                "Cancel",
            ],
            cx,
        )
    })?;
    Ok(match answer.await {
        Ok(0) => Answer::Remove { needs_force },
        _ => Answer::Cancel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_everything_that_is_lost_is_named() {
        let mut losses = WorktreeLosses::default();
        assert!(describe_losses(&losses).is_empty());
        assert_eq!(describe_folder("/a", &losses), "The folder /a is deleted.");
        losses.uncommitted = vec!["a.txt".into(), "new/".into()];
        losses.detached_commits = vec!["Fix".into()];
        losses.has_submodules = true;
        losses.ignored = vec![".env".into(), "target/".into()];
        let sentences = describe_losses(&losses);
        assert_eq!(sentences.len(), 3);
        assert!(sentences[0].contains("a.txt, new/"));
        assert!(sentences[1].contains("“Fix”"));
        assert!(describe_folder("/a", &losses).contains(".env, target/"));
    }
}
