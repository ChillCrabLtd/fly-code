//! Tells which agents read a directory with skills or instructions.
//!
//! Every agent keeps its files in a dot directory with its own name, so the name of the
//! directory says whose they are.

use crate::Scope;
use project::AgentId;
use std::path::Path;

/// The owner of `.claude`.
pub const CLAUDE: &str = "claude";
/// The owner of `.agents`, which most agents read.
const SHARED: &str = "agents";

/// Returns whose dot directory holds a path below a project or the home directory: `claude`
/// for `.claude/skills` and `opencode` for `.config/opencode/AGENTS.md`.
pub fn owner(path: &Path) -> Option<&str> {
    let mut parents = path
        .parent()?
        .components()
        .filter_map(|component| component.as_os_str().to_str());
    match parents.next()?.strip_prefix('.')? {
        "config" => parents.next(),
        name => Some(name),
    }
}

/// Whether the directory of `owner` is the agent's own. An agent is recognized by the words of
/// its id, as in `claude-acp`, `qwen-code` or `github-copilot-cli`.
pub fn owns(agent: &AgentId, owner: &str) -> bool {
    let id = agent.0.to_lowercase();
    words(owner).next().is_some()
        && words(owner).all(|word| words(&id).any(|id_word| id_word == word))
}

/// Whether an agent reads what is in the directory of `owner`, which can be another agent.
pub fn reads(agent: &AgentId, owner: &str, scope: Scope) -> bool {
    let is = |name| owns(agent, name);
    if is(owner) {
        return true;
    }
    match owner {
        SHARED => !is(CLAUDE),
        CLAUDE => is("cursor") || is("opencode") || (is("copilot") && scope == Scope::Project),
        "codex" => is("cursor"),
        "github" => is("copilot"),
        _ => false,
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_owner_of_a_path() {
        let owner = |path| owner(Path::new(path));
        assert_eq!(owner(".claude/skills"), Some("claude"));
        assert_eq!(owner(".config/opencode/AGENTS.md"), Some("opencode"));
        assert_eq!(owner(".config/AGENTS.md"), None);
        assert_eq!(owner(".cursorrules"), None);
        assert_eq!(owner("AGENTS.md"), None);
    }

    #[test]
    fn agents_read_their_own_directories() {
        let reads = |agent, owner| reads(&AgentId::new(agent), owner, Scope::Global);
        assert!(reads("claude-acp", "claude"));
        assert!(!reads("claude-acp", "codex"));
        assert!(!reads("claude-acp", "agents"));
        assert!(reads("codex-acp", "codex"));
        assert!(reads("codex-acp", "agents"));
        assert!(!reads("codex-acp", "claude"));
        assert!(reads("qwen-code", "qwen"));
        assert!(reads("github-copilot-cli", "copilot"));
        assert!(reads("cursor", "claude"));
    }
}
