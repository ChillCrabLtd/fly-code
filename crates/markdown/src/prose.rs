//! An evenly spaced layout for text that is read at length, such as the answers of an agent.
//!
//! Without a [`ProseStyle`] every block brings its own margins, which suits popovers. With one,
//! the blocks have no margins and their container sets one gap for all of them.

use crate::parser::CodeBlockKind;
use gpui::{Hsla, Rems, SharedString, TextStyleRefinement};
use language::Language;

/// Surrounds inline code, so that its background has the same distance to the code on both sides
/// and never touches the text around it. Lines do not break at these spaces.
pub(crate) const CODE_SPAN_PADDING: &str = "\u{202f}\u{202f}";

#[derive(Clone)]
pub struct ProseStyle {
    /// The space between two blocks.
    pub block_gap: Rems,
    /// The space between two list items, and between an item and the list inside it.
    pub item_gap: Rems,
    /// How far the text of a bulleted item is moved in. Numbered items get a little more.
    pub item_indent: Rems,
    pub marker_color: Hsla,
    pub strong: TextStyleRefinement,
    /// The color of table headers and of the language above a code block.
    pub caption_color: Hsla,
    /// The color of the lines around and inside tables.
    pub line_color: Hsla,
}

/// The name shown above a code block, if its source names a language or a file.
pub(crate) fn code_block_caption(
    kind: &CodeBlockKind,
    language: Option<&Language>,
) -> Option<SharedString> {
    match kind {
        CodeBlockKind::Indented | CodeBlockKind::Fenced => None,
        CodeBlockKind::FencedSrc(path_range) => Some(path_range.path.to_string().into()),
        CodeBlockKind::FencedLang(info) => {
            if let Some(language) = language {
                return Some(language.name().0);
            }
            let tag = info.split_whitespace().next()?;
            Some(match language_name(&tag.to_lowercase()) {
                Some(name) => name.into(),
                None => tag.to_string().into(),
            })
        }
    }
}

/// The names of common languages, for when no installed extension knows the tag.
fn language_name(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "sh" | "bash" | "zsh" | "shell" | "console" | "shellscript" => "Shell",
        "c" => "C",
        "cpp" | "c++" | "cc" => "C++",
        "cs" | "csharp" => "C#",
        "css" => "CSS",
        "diff" | "patch" => "Diff",
        "dockerfile" | "docker" => "Dockerfile",
        "go" | "golang" => "Go",
        "graphql" => "GraphQL",
        "html" => "HTML",
        "java" => "Java",
        "js" | "javascript" | "mjs" => "JavaScript",
        "json" | "jsonc" | "json5" => "JSON",
        "jsx" => "JSX",
        "kt" | "kotlin" => "Kotlin",
        "lua" => "Lua",
        "make" | "makefile" => "Makefile",
        "md" | "markdown" => "Markdown",
        "php" => "PHP",
        "ps1" | "powershell" => "PowerShell",
        "py" | "python" => "Python",
        "rb" | "ruby" => "Ruby",
        "rs" | "rust" => "Rust",
        "scss" => "SCSS",
        "sql" => "SQL",
        "swift" => "Swift",
        "text" | "txt" | "plaintext" | "plain" => "Text",
        "toml" => "TOML",
        "ts" | "typescript" => "TypeScript",
        "tsx" => "TSX",
        "xml" => "XML",
        "yaml" | "yml" => "YAML",
        "zig" => "Zig",
        _ => return None,
    })
}
