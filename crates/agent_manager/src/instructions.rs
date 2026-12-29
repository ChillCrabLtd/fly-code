//! Finds the instruction files that agents read at the start of a session.

use crate::{Scope, owners, skills::Roots};
use fs::Fs;
use gpui::SharedString;
use project::AgentId;
use std::path::{Path, PathBuf};

pub const SHARED_FILE: &str = "AGENTS.md";

const PROJECT_FILES: &[&str] = &[
    SHARED_FILE,
    "AGENTS.override.md",
    "AGENT.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    ".claude/CLAUDE.md",
    "GEMINI.md",
    "QWEN.md",
    ".github/copilot-instructions.md",
    ".junie/guidelines.md",
    ".clinerules",
    ".cursorrules",
    ".goosehints",
    ".rules",
    ".windsurfrules",
];

const HOME_FILES: &[&str] = &[
    ".agents/AGENTS.md",
    ".claude/CLAUDE.md",
    ".codex/AGENTS.md",
    ".codex/AGENTS.override.md",
    ".copilot/copilot-instructions.md",
    ".factory/AGENTS.md",
    ".gemini/GEMINI.md",
    ".qwen/QWEN.md",
    ".config/AGENTS.md",
    ".config/goose/.goosehints",
    ".config/opencode/AGENTS.md",
];

/// Files that only add to or replace another one. They are not offered for creation.
const EXTRA_FILES: &[&str] = &[".codex/AGENTS.override.md", ".config/AGENTS.md"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionFile {
    pub scope: Scope,
    pub path: PathBuf,
    /// The path below the project or the home directory.
    pub name: SharedString,
    /// `None` if the file does not exist and can be created.
    pub contents: Option<Contents>,
}

impl InstructionFile {
    /// Whether the file is not in the directory of another agent.
    pub fn is_for(&self, agent: &AgentId) -> bool {
        owners::owner(Path::new(self.name.as_ref()))
            .is_none_or(|owner| owners::reads(agent, owner, self.scope))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub lines: usize,
    /// The first line with text.
    pub summary: Option<SharedString>,
    pub link_target: Option<PathBuf>,
}

/// Whether a file of the project with this path belongs on the page.
pub fn is_project_file(path: &str) -> bool {
    PROJECT_FILES.contains(&path)
}

/// Returns the files that exist and the missing ones that are worth creating: the shared
/// one of the project, and those of the agents that keep a directory at home.
pub async fn scan(fs: &dyn Fs, roots: &Roots) -> Vec<InstructionFile> {
    let mut files = Vec::new();
    for (scope, root) in roots.iter() {
        let names = match scope {
            Scope::Project => PROJECT_FILES,
            Scope::Global => HOME_FILES,
        };
        for name in names {
            let path = root.join(name);
            let contents = if fs.is_file(&path).await {
                Some(read(fs, &path).await)
            } else {
                let is_offered = match scope {
                    Scope::Project => *name == SHARED_FILE,
                    Scope::Global => {
                        !EXTRA_FILES.contains(name)
                            && match path.parent() {
                                Some(parent) => fs.is_dir(parent).await,
                                None => false,
                            }
                    }
                };
                if !is_offered {
                    continue;
                }
                None
            };
            files.push(InstructionFile {
                scope,
                path,
                name: SharedString::new_static(name),
                contents,
            });
        }
    }
    files
}

async fn read(fs: &dyn Fs, path: &Path) -> Contents {
    let text = fs.load(path).await.unwrap_or_default();
    let link_target = match fs.is_symlink(path).await {
        Ok(true) => fs.read_link(path).await.ok(),
        _ => None,
    };
    Contents {
        lines: text.lines().count(),
        summary: summary(&text),
        link_target,
    }
}

fn summary(text: &str) -> Option<SharedString> {
    const MAX_LENGTH: usize = 160;
    text.lines()
        .map(|line| line.trim().trim_start_matches('#').trim_start())
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(MAX_LENGTH).collect::<String>().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::FakeFs;
    use gpui::TestAppContext;
    use serde_json::json;

    #[gpui::test]
    async fn offers_only_files_that_make_sense(cx: &mut TestAppContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/project", json!({ "CLAUDE.md": "\n# Rules\ntext\n" }))
            .await;
        fs.insert_tree("/home", json!({ ".gemini": {} })).await;
        let roots = Roots {
            project: vec!["/project".into()],
            home: Some("/home".into()),
        };

        let files = scan(fs.as_ref(), &roots).await;

        let found = files
            .iter()
            .map(|file| {
                let summary = file
                    .contents
                    .as_ref()
                    .map(|contents| contents.summary.clone().unwrap_or_default().to_string());
                (file.name.as_ref(), summary)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            [
                ("AGENTS.md", None),
                ("CLAUDE.md", Some("Rules".to_string())),
                (".gemini/GEMINI.md", None),
            ]
        );
    }
}
