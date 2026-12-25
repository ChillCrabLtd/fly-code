//! Completes `@` with files and folders of the project, and `/` with the agent's commands.

use crate::composer::{AgentCommand, Composer};
use anyhow::Result;
use editor::{CompletionContext, CompletionProvider, Editor};
use file_icons::FileIcons;
use fuzzy_nucleo::{MaxResults, PathMatchOptions};
use gpui::{App, Context, Entity, SharedString, Task, WeakEntity, Window};
use language::{Anchor, Buffer, CodeLabel, ToOffset as _};
use path::rel_path::RelPath;
use project::{
    Candidates, Completion, CompletionDisplayOptions, CompletionResponse, CompletionSource,
    PathMatchCandidateSet, ProjectPath, WorktreeId, lsp_store::CompletionDocumentation,
};
use std::{ops::Range, path::PathBuf, sync::Arc};
use ui::IconName;
use workspace::Workspace;

const MAX_RESULTS: usize = 40;

pub(crate) struct MentionProvider {
    composer: WeakEntity<Composer>,
    workspace: WeakEntity<Workspace>,
}

/// What the word before the cursor asks for.
#[derive(Debug, PartialEq, Eq)]
enum Query {
    Path(String),
    Command(String),
}

/// Finds a mention that ends at the end of `text`, and where it starts.
fn parse_query(text: &str) -> Option<(usize, Query)> {
    let start = text
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map_or(0, |(index, character)| index + character.len_utf8());
    let word = &text[start..];
    if let Some(query) = word.strip_prefix('@') {
        return Some((start, Query::Path(query.to_string())));
    }
    let command = word.strip_prefix('/').filter(|_| start == 0)?;
    Some((start, Query::Command(command.to_string())))
}

struct FoundPath {
    path: PathBuf,
    relative_path: Arc<RelPath>,
    is_folder: bool,
}

impl MentionProvider {
    pub(crate) fn new(composer: WeakEntity<Composer>, workspace: WeakEntity<Workspace>) -> Self {
        Self {
            composer,
            workspace,
        }
    }

    /// The files in the open tabs, then what is at the top of the project.
    fn suggested_paths(&self, cx: &App) -> Vec<FoundPath> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Vec::new();
        };
        let workspace = workspace.read(cx);
        let project = workspace.project().read(cx);
        let mut found = Vec::<FoundPath>::new();
        let mut add = |path: ProjectPath, is_folder: bool| {
            if let Some(absolute) = project.absolute_path(&path, cx)
                && !found.iter().any(|existing| existing.path == absolute)
            {
                found.push(FoundPath {
                    path: absolute,
                    relative_path: path.path,
                    is_folder,
                });
            }
        };
        let active = workspace.active_item(cx);
        for item in active
            .into_iter()
            .chain(workspace.items(cx).map(|item| item.boxed_clone()))
        {
            if let Some(path) = item.project_path(cx) {
                add(path, false);
            }
        }
        for worktree in project.visible_worktrees(cx) {
            let worktree = worktree.read(cx);
            for entry in worktree.child_entries(RelPath::empty()) {
                if !entry.is_ignored && !entry.is_hidden {
                    let path = ProjectPath {
                        worktree_id: worktree.id(),
                        path: entry.path.clone(),
                    };
                    add(path, entry.is_dir());
                }
            }
        }
        found.truncate(MAX_RESULTS);
        found
    }

    fn find_paths(&self, query: String, cx: &mut Context<Editor>) -> Task<Vec<FoundPath>> {
        if query.is_empty() {
            return Task::ready(self.suggested_paths(cx));
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return Task::ready(Vec::new());
        };
        let project = workspace.read(cx).project().clone();
        let candidates = project
            .read(cx)
            .visible_worktrees(cx)
            .map(|worktree| PathMatchCandidateSet {
                snapshot: worktree.read(cx).snapshot(),
                include_ignored: false,
                include_root_name: false,
                candidates: Candidates::Entries,
            })
            .collect::<Vec<_>>();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, cx| {
            let matches = fuzzy_nucleo::match_path_sets(
                candidates,
                &query,
                &None,
                PathMatchOptions {
                    max_results: MaxResults::limit::<MAX_RESULTS>(),
                    ..Default::default()
                },
                executor,
            )
            .await;
            project.read_with(cx, |project, cx| {
                matches
                    .into_iter()
                    .filter(|found| !found.path.is_empty())
                    .filter_map(|found| {
                        let path = ProjectPath {
                            worktree_id: WorktreeId::from_usize(found.worktree_id),
                            path: found.path.clone(),
                        };
                        Some(FoundPath {
                            path: project.absolute_path(&path, cx)?,
                            relative_path: found.path,
                            is_folder: found.is_dir,
                        })
                    })
                    .collect()
            })
        })
    }

    fn path_completion(&self, found: FoundPath, range: Range<Anchor>, cx: &App) -> Completion {
        let name = found.relative_path.file_name().unwrap_or_default();
        let folder = found
            .relative_path
            .parent()
            .map(|parent| parent.as_unix_str().to_string())
            .unwrap_or_default();
        let label = CodeLabel::filtered(
            format!("{name}  {folder}").trim_end().to_string(),
            name.len(),
            None,
            Vec::new(),
        );
        let is_ambiguous = self.composer.read_with(cx, |composer, _| {
            composer.has_other_path_named(name, &found.path)
        });
        let mention = if is_ambiguous.unwrap_or(false) {
            format!("@{}", found.relative_path.as_unix_str())
        } else {
            format!("@{name}")
        };
        let icon = if found.is_folder {
            FileIcons::get_folder_icon(false, &found.path, cx)
        } else {
            FileIcons::get_icon(&found.path, cx)
        };
        let (icon_path, icon_color) = match icon {
            Some(icon) => (icon.path, icon.color),
            None if found.is_folder => (IconName::Folder.path().into(), None),
            None => (IconName::File.path().into(), None),
        };
        let composer = self.composer.clone();
        let path = found.path;
        Completion {
            confirm: Some(Arc::new({
                let mention = mention.clone();
                move |_, _, cx| {
                    let (path, mention) = (path.clone(), mention.clone());
                    composer
                        .update(cx, |composer, cx| composer.add_mention(path, mention, cx))
                        .ok();
                    false
                }
            })),
            ..completion(
                range,
                format!("{mention} "),
                label,
                Some(icon_path),
                icon_color,
            )
        }
    }

    fn command_completions(&self, query: &str, range: Range<Anchor>, cx: &App) -> Vec<Completion> {
        let Some(composer) = self.composer.upgrade() else {
            return Vec::new();
        };
        matching_commands(&composer.read(cx).commands, query)
            .map(|command| {
                let label = CodeLabel::plain(format!("/{}", command.name), None);
                Completion {
                    documentation: Some(CompletionDocumentation::SingleLine(
                        first_line(&command.description).to_string().into(),
                    )),
                    ..completion(
                        range.clone(),
                        format!("/{} ", command.name),
                        label,
                        None,
                        None,
                    )
                }
            })
            .collect()
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// The commands with the query in their name. Those that start with it come first.
fn matching_commands<'a>(
    commands: &'a [AgentCommand],
    query: &str,
) -> impl Iterator<Item = &'a AgentCommand> {
    let query = query.to_lowercase();
    let mut matches = commands
        .iter()
        .filter(|command| command.name.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    matches.sort_by_key(|command| !command.name.to_lowercase().starts_with(&query));
    matches.into_iter()
}

fn completion(
    replace_range: Range<Anchor>,
    new_text: String,
    label: CodeLabel,
    icon_path: Option<SharedString>,
    icon_color: Option<gpui::Hsla>,
) -> Completion {
    Completion {
        replace_range,
        new_text,
        label,
        documentation: None,
        source: CompletionSource::Custom,
        icon_path,
        icon_color,
        match_start: None,
        snippet_deduplication_key: None,
        insert_text_mode: None,
        confirm: None,
        group: None,
    }
}

impl CompletionProvider for MentionProvider {
    fn completions(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Task<Result<Vec<CompletionResponse>>> {
        let snapshot = buffer.read(cx);
        let end = position.to_offset(snapshot);
        let before = snapshot.text_for_range(0..end).collect::<String>();
        let Some((start, query)) = parse_query(&before) else {
            return Task::ready(Ok(Vec::new()));
        };
        let range = snapshot.anchor_after(start)..position;
        let respond = |completions| {
            Ok(vec![CompletionResponse {
                completions,
                display_options: CompletionDisplayOptions {
                    dynamic_width: true,
                },
                is_incomplete: true,
            }])
        };
        match query {
            Query::Command(query) => {
                Task::ready(respond(self.command_completions(&query, range, cx)))
            }
            Query::Path(query) => {
                let paths = self.find_paths(query, cx);
                let this = Self::new(self.composer.clone(), self.workspace.clone());
                cx.spawn(async move |_, cx| {
                    let paths = paths.await;
                    respond(cx.update(|cx| {
                        paths
                            .into_iter()
                            .map(|found| this.path_completion(found, range.clone(), cx))
                            .collect()
                    }))
                })
            }
        }
    }

    fn is_completion_trigger(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        _: &str,
        _: bool,
        cx: &mut Context<Editor>,
    ) -> bool {
        let snapshot = buffer.read(cx);
        let end = position.to_offset(snapshot);
        let before = snapshot.text_for_range(0..end).collect::<String>();
        parse_query(&before).is_some()
    }

    fn sort_completions(&self) -> bool {
        false
    }

    fn filter_completions(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_mention_at_the_cursor() {
        let path = |query: &str| Query::Path(query.to_string());
        let command = |query: &str| Query::Command(query.to_string());
        assert_eq!(parse_query("@"), Some((0, path(""))));
        assert_eq!(parse_query("look at @src/ma"), Some((8, path("src/ma"))));
        assert_eq!(parse_query("/rev"), Some((0, command("rev"))));
        assert_eq!(parse_query("see /tmp"), None);
        assert_eq!(parse_query("name@example.com"), None);
        assert_eq!(parse_query("@done "), None);
        assert_eq!(parse_query(""), None);
    }
}
