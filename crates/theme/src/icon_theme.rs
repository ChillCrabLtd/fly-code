use std::sync::{Arc, LazyLock};

use collections::HashMap;
use gpui::{Hsla, SharedString, rgb};

use crate::Appearance;

/// An icon theme.
#[derive(Debug, PartialEq)]
pub struct IconTheme {
    /// The unique ID for the icon theme.
    pub id: String,
    /// The name of the icon theme.
    pub name: SharedString,
    /// The appearance of the icon theme (e.g., light or dark).
    pub appearance: Appearance,
    /// The icons used for directories.
    pub directory_icons: DirectoryIcons,
    /// The icons used for named directories.
    pub named_directory_icons: HashMap<String, DirectoryIcons>,
    /// The icons used for chevrons.
    pub chevron_icons: ChevronIcons,
    /// The mapping of file stems to their associated icon keys.
    pub file_stems: HashMap<String, String>,
    /// The mapping of file suffixes to their associated icon keys.
    pub file_suffixes: HashMap<String, String>,
    /// The mapping of icon keys to icon definitions.
    pub file_icons: HashMap<String, IconDefinition>,
}

/// The icons used for directories.
#[derive(Debug, PartialEq, Clone)]
pub struct DirectoryIcons {
    /// The path to the icon to use for a collapsed directory.
    pub collapsed: Option<SharedString>,
    /// The path to the icon to use for an expanded directory.
    pub expanded: Option<SharedString>,
    /// The color both icons are painted in.
    pub color: Option<IconColor>,
}

/// The icons used for chevrons.
#[derive(Debug, PartialEq)]
pub struct ChevronIcons {
    /// The path to the icon to use for a collapsed chevron.
    pub collapsed: Option<SharedString>,
    /// The path to the icon to use for an expanded chevron.
    pub expanded: Option<SharedString>,
}

/// An icon definition.
#[derive(Debug, Clone, PartialEq)]
pub struct IconDefinition {
    /// The path to the icon file.
    pub path: SharedString,
    /// The path to the icon file for dark themes, if they need another one.
    pub dark_path: Option<SharedString>,
    /// The color the icon is painted in. Icons without one can have several colors of their own.
    pub color: Option<IconColor>,
}

impl IconDefinition {
    /// Returns the path to the icon file to use on a theme of the given appearance.
    pub fn path_for_appearance(&self, appearance: Appearance) -> &SharedString {
        match (appearance, &self.dark_path) {
            (Appearance::Dark, Some(dark_path)) => dark_path,
            _ => &self.path,
        }
    }
}

/// The color of an icon, which has to be readable on dark and on light themes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconColor {
    /// The color used on dark themes.
    pub dark: Hsla,
    /// The color used on light themes.
    pub light: Hsla,
}

impl IconColor {
    fn from_hex((dark, light): (u32, u32)) -> Self {
        Self {
            dark: rgb(dark).into(),
            light: rgb(light).into(),
        }
    }

    /// Returns the color to use on a theme of the given appearance.
    pub fn for_appearance(&self, appearance: Appearance) -> Hsla {
        match appearance {
            Appearance::Dark => self.dark,
            Appearance::Light => self.light,
        }
    }
}

const FILE_STEMS_BY_ICON_KEY: &[(&str, &[&str])] = &[
    ("docker", &["Containerfile", "Dockerfile", ".dockerignore"]),
    ("ruby", &["Podfile"]),
    ("heroku", &["Procfile"]),
];

const FILE_SUFFIXES_BY_ICON_KEY: &[(&str, &[&str])] = &[
    ("astro", &["astro"]),
    (
        "audio",
        &[
            "aac", "flac", "m4a", "mka", "mp3", "ogg", "opus", "wav", "wma", "wv",
        ],
    ),
    ("backup", &["bak"]),
    ("ballerina", &["bal"]),
    (
        "bash",
        &[
            "bash",
            "bash_aliases",
            "bash_login",
            "bash_logout",
            "bash_profile",
            "bashrc",
            "brushrc",
            "profile",
            "sh",
        ],
    ),
    ("bicep", &["bicep"]),
    ("bun", &["lockb"]),
    ("c", &["c", "h"]),
    ("cairo", &["cairo"]),
    ("code", &["handlebars", "metadata", "rkt", "scm"]),
    ("coffeescript", &["coffee"]),
    (
        "cpp",
        &[
            "c++", "h++", "cc", "cpp", "cppm", "cxx", "hh", "hpp", "hxx", "inl", "ixx",
        ],
    ),
    ("crystal", &["cr", "ecr"]),
    ("csharp", &["cs"]),
    ("csproj", &["csproj"]),
    ("css", &["css", "pcss", "postcss"]),
    ("cue", &["cue"]),
    ("dart", &["dart"]),
    ("diff", &["diff"]),
    (
        "docker",
        &[
            "docker-compose.yml",
            "docker-compose.yaml",
            "compose.yml",
            "compose.yaml",
        ],
    ),
    (
        "document",
        &[
            "doc", "docx", "mdx", "odp", "ods", "odt", "pdf", "ppt", "pptx", "rtf", "txt", "xls",
            "xlsx",
        ],
    ),
    ("editorconfig", &["editorconfig"]),
    ("elixir", &["eex", "ex", "exs", "heex", "leex", "neex"]),
    ("elm", &["elm"]),
    (
        "erlang",
        &[
            "Emakefile",
            "app.src",
            "erl",
            "escript",
            "hrl",
            "rebar.config",
            "xrl",
            "yrl",
        ],
    ),
    (
        "eslint",
        &[
            "eslint.config.cjs",
            "eslint.config.cts",
            "eslint.config.js",
            "eslint.config.mjs",
            "eslint.config.mts",
            "eslint.config.ts",
            "eslintrc",
            "eslintrc.js",
            "eslintrc.json",
        ],
    ),
    ("fish", &["fish"]),
    ("font", &["otf", "ttf", "woff", "woff2"]),
    ("fsharp", &["fs"]),
    ("fsproj", &["fsproj"]),
    ("gitlab", &["gitlab-ci.yml", "gitlab-ci.yaml"]),
    ("gleam", &["gleam"]),
    ("go", &["go", "mod", "work"]),
    ("graphql", &["gql", "graphql", "graphqls"]),
    ("haskell", &["hs"]),
    ("hcl", &["hcl"]),
    (
        "helm",
        &[
            "helmfile.yaml",
            "helmfile.yml",
            "Chart.yaml",
            "Chart.yml",
            "Chart.lock",
            "values.yaml",
            "values.yml",
            "requirements.yaml",
            "requirements.yml",
            "tpl",
        ],
    ),
    ("html", &["htm", "html"]),
    (
        "image",
        &[
            "avif", "bmp", "gif", "heic", "heif", "ico", "j2k", "jfif", "jp2", "jpeg", "jpg",
            "jxl", "png", "psd", "qoi", "svg", "tiff", "webp",
        ],
    ),
    ("ipynb", &["ipynb"]),
    ("java", &["java"]),
    ("javascript", &["cjs", "js", "mjs"]),
    ("json", &["json", "jsonc"]),
    ("julia", &["jl"]),
    ("kdl", &["kdl"]),
    ("kotlin", &["kt", "kts"]),
    ("lock", &["lock"]),
    ("log", &["log"]),
    ("lua", &["lua"]),
    ("luau", &["luau"]),
    ("markdown", &["markdown", "md"]),
    ("metal", &["metal"]),
    ("nim", &["nim", "nims", "nimble"]),
    ("nix", &["nix"]),
    ("nushell", &["nu"]),
    ("ocaml", &["ml", "mli", "mlx"]),
    ("odin", &["odin"]),
    ("php", &["php"]),
    ("plist", &["plist"]),
    ("powershell", &["ps1", "psd1", "psm1"]),
    (
        "prettier",
        &[
            "prettier.config.cjs",
            "prettier.config.js",
            "prettier.config.mjs",
            "prettierignore",
            "prettierrc",
            "prettierrc.cjs",
            "prettierrc.js",
            "prettierrc.json",
            "prettierrc.json5",
            "prettierrc.mjs",
            "prettierrc.toml",
            "prettierrc.yaml",
            "prettierrc.yml",
        ],
    ),
    ("prisma", &["prisma"]),
    ("puppet", &["pp"]),
    ("python", &["py"]),
    ("r", &["r", "R"]),
    ("react", &["cjsx", "ctsx", "jsx", "mjsx", "mtsx", "tsx"]),
    ("roc", &["roc"]),
    ("ruby", &["rb"]),
    ("rust", &["rs"]),
    ("sass", &["sass", "scss"]),
    ("scala", &["scala", "sc"]),
    ("settings", &["conf", "ini"]),
    ("solidity", &["sol"]),
    (
        "storage",
        &[
            "accdb", "csv", "dat", "db", "dbf", "dll", "fmp", "fp7", "frm", "gdb", "ib", "ldf",
            "mdb", "mdf", "myd", "myi", "pdb", "psv", "RData", "rdata", "sav", "sdf", "sql",
            "sqlite", "ssv", "tsv",
        ],
    ),
    (
        "stylelint",
        &[
            "stylelint.config.cjs",
            "stylelint.config.js",
            "stylelint.config.mjs",
            "stylelintignore",
            "stylelintrc",
            "stylelintrc.cjs",
            "stylelintrc.js",
            "stylelintrc.json",
            "stylelintrc.mjs",
            "stylelintrc.yaml",
            "stylelintrc.yml",
        ],
    ),
    ("surrealql", &["surql"]),
    ("svelte", &["svelte"]),
    ("swift", &["swift"]),
    ("tcl", &["tcl"]),
    ("template", &["hbs", "xml"]),
    ("terraform", &["tf", "tfvars"]),
    ("toml", &["toml"]),
    ("typescript", &["cts", "mts", "ts"]),
    ("v", &["v", "vsh", "vv"]),
    (
        "vcs",
        &[
            "COMMIT_EDITMSG",
            "EDIT_DESCRIPTION",
            "MERGE_MSG",
            "NOTES_EDITMSG",
            "TAG_EDITMSG",
            "gitattributes",
            "gitignore",
            "gitkeep",
            "gitmodules",
        ],
    ),
    ("vbproj", &["vbproj"]),
    ("video", &["avi", "m4v", "mkv", "mov", "mp4", "webm", "wmv"]),
    ("vs_sln", &["sln"]),
    ("vs_suo", &["suo"]),
    ("vue", &["vue"]),
    ("vyper", &["vy", "vyi"]),
    ("wgsl", &["wgsl"]),
    ("yaml", &["yaml", "yml"]),
    ("zig", &["zig"]),
    (
        "zsh",
        &[
            "zlogin",
            "zlogout",
            "zprofile",
            "zsh",
            "zsh_aliases",
            "zsh_histfile",
            "zsh_history",
            "zshenv",
            "zshrc",
        ],
    ),
];

/// A mapping of a file type identifier to the logo of its project, which keeps its own colors.
const FILE_LOGOS: &[(&str, &str)] = &[
    ("astro", "astro"),
    ("ballerina", "ballerina"),
    ("bash", "bash"),
    ("bicep", "bicep"),
    ("bun", "bun"),
    ("c", "c"),
    ("cairo", "cairo"),
    ("coffeescript", "coffeescript"),
    ("cpp", "cpp"),
    ("crystal", "crystal"),
    ("csharp", "csharp"),
    ("csproj", "csharp"),
    ("css", "css"),
    ("cue", "cue"),
    ("dart", "dart"),
    ("docker", "docker"),
    ("editorconfig", "editorconfig"),
    ("elixir", "elixir"),
    ("elm", "elm"),
    ("erlang", "erlang"),
    ("eslint", "eslint"),
    ("fish", "fish"),
    ("fsharp", "fsharp"),
    ("fsproj", "fsharp"),
    ("gitlab", "gitlab"),
    ("gleam", "gleam"),
    ("go", "go"),
    ("graphql", "graphql"),
    ("haskell", "haskell"),
    ("hcl", "hashicorp"),
    ("helm", "helm"),
    ("heroku", "heroku"),
    ("html", "html"),
    ("ipynb", "jupyter"),
    ("java", "java"),
    ("javascript", "javascript"),
    ("json", "json"),
    ("julia", "julia"),
    ("kdl", "kdl"),
    ("kotlin", "kotlin"),
    ("lua", "lua"),
    ("luau", "luau"),
    ("markdown", "markdown"),
    ("nim", "nim"),
    ("nix", "nix"),
    ("nushell", "nushell"),
    ("ocaml", "ocaml"),
    ("odin", "odin"),
    ("phoenix", "phoenix"),
    ("php", "php"),
    ("powershell", "powershell"),
    ("prettier", "prettier"),
    ("prisma", "prisma"),
    ("puppet", "puppet"),
    ("python", "python"),
    ("r", "r"),
    ("react", "react"),
    ("roc", "roc"),
    ("ruby", "ruby"),
    ("rust", "rust"),
    ("sass", "sass"),
    ("scala", "scala"),
    ("solidity", "solidity"),
    ("stylelint", "stylelint"),
    ("surrealql", "surrealdb"),
    ("svelte", "svelte"),
    ("swift", "swift"),
    ("terraform", "terraform"),
    ("toml", "toml"),
    ("typescript", "typescript"),
    ("v", "v"),
    ("vbproj", "visual-studio"),
    ("vcs", "git"),
    ("vs_sln", "visual-studio"),
    ("vs_suo", "visual-studio"),
    ("vue", "vue"),
    ("vyper", "vyper"),
    ("wgsl", "webgpu"),
    ("yaml", "yaml"),
    ("zig", "zig"),
    ("zsh", "zsh"),
];

/// The logos that are too dark for dark themes, where `<name>-dark.svg` replaces them.
const LOGOS_WITH_DARK_VARIANT: &[&str] = &[
    "astro",
    "coffeescript",
    "crystal",
    "cue",
    "hashicorp",
    "helm",
    "json",
    "markdown",
    "prisma",
    "rust",
    "solidity",
    "stylelint",
    "toml",
    "yaml",
    "zsh",
];

/// A mapping of a file type identifier to its icon, for types without a logo.
const FILE_ICONS: &[(&str, &str)] = &[
    ("audio", "icons/file_icons/audio.svg"),
    ("code", "icons/file_icons/code.svg"),
    ("default", "icons/file_icons/file.svg"),
    ("diff", "icons/file_icons/diff.svg"),
    ("document", "icons/file_icons/book.svg"),
    ("font", "icons/file_icons/font.svg"),
    ("image", "icons/file_icons/image.svg"),
    ("lock", "icons/file_icons/lock.svg"),
    ("log", "icons/file_icons/info.svg"),
    ("metal", "icons/file_icons/code.svg"),
    ("plist", "icons/file_icons/table.svg"),
    ("settings", "icons/file_icons/settings.svg"),
    ("storage", "icons/file_icons/database.svg"),
    ("tcl", "icons/file_icons/code.svg"),
    ("template", "icons/file_icons/code.svg"),
    ("terminal", "icons/file_icons/terminal.svg"),
    ("video", "icons/file_icons/video.svg"),
];

/// The color of the folder icons, on dark and on light themes.
const FOLDER_COLOR: (u32, u32) = (0x3fb0ff, 0x1a86ec);

/// The colors of the file icons, on dark and on light themes. Icons that are not listed
/// are painted in the muted color of the theme.
const ICON_KEYS_BY_COLOR: &[((u32, u32), &[&str])] = &[
    ((0xf0925c, 0xb5521a), &["settings"]),
    ((0xffd23f, 0xb07d00), &["lock"]),
    ((0x5bd75b, 0x1f9431), &["storage", "terminal"]),
    (
        (0x36dcc0, 0x058f7c),
        &["audio", "diff", "image", "plist", "template", "video"],
    ),
    ((0x32d3f5, 0x0688ac), &["tcl"]),
    ((0x4aa3ff, 0x1467dc), &["metal"]),
    ((0xff70b5, 0xd42a7c), &["font"]),
];

/// Returns a mapping of file associations to icon keys.
fn icon_keys_by_association(
    associations_by_icon_key: &[(&str, &[&str])],
) -> HashMap<String, String> {
    let mut icon_keys_by_association = HashMap::default();
    for (icon_key, associations) in associations_by_icon_key {
        for association in *associations {
            icon_keys_by_association.insert(association.to_string(), icon_key.to_string());
        }
    }

    icon_keys_by_association
}

fn logo(name: &str) -> IconDefinition {
    IconDefinition {
        path: format!("icons/logos/{name}.svg").into(),
        dark_path: LOGOS_WITH_DARK_VARIANT
            .contains(&name)
            .then(|| format!("icons/logos/{name}-dark.svg").into()),
        color: None,
    }
}

/// The name of the default icon theme.
pub const DEFAULT_ICON_THEME_NAME: &str = "Fly Code";

static DEFAULT_ICON_THEME: LazyLock<Arc<IconTheme>> = LazyLock::new(|| {
    Arc::new(IconTheme {
        id: "zed".into(),
        name: DEFAULT_ICON_THEME_NAME.into(),
        appearance: Appearance::Dark,
        directory_icons: DirectoryIcons {
            collapsed: Some("icons/file_icons/folder.svg".into()),
            expanded: Some("icons/file_icons/folder_open.svg".into()),
            color: Some(IconColor::from_hex(FOLDER_COLOR)),
        },
        named_directory_icons: HashMap::default(),
        chevron_icons: ChevronIcons {
            collapsed: Some("icons/file_icons/chevron_right.svg".into()),
            expanded: Some("icons/file_icons/chevron_down.svg".into()),
        },
        file_stems: icon_keys_by_association(FILE_STEMS_BY_ICON_KEY),
        file_suffixes: icon_keys_by_association(FILE_SUFFIXES_BY_ICON_KEY),
        file_icons: FILE_LOGOS
            .iter()
            .map(|(icon_key, name)| (icon_key.to_string(), logo(name)))
            .chain(FILE_ICONS.iter().map(|(icon_key, path)| {
                let icon = IconDefinition {
                    path: (*path).into(),
                    dark_path: None,
                    color: ICON_KEYS_BY_COLOR
                        .iter()
                        .find(|(_, icon_keys)| icon_keys.contains(icon_key))
                        .map(|(color, _)| IconColor::from_hex(*color)),
                };
                (icon_key.to_string(), icon)
            }))
            .collect(),
    })
});

/// Returns the default icon theme.
pub fn default_icon_theme() -> Arc<IconTheme> {
    DEFAULT_ICON_THEME.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use collections::HashSet;

    #[test]
    fn test_default_icon_theme_is_consistent() {
        let icon_theme = default_icon_theme();
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");

        for (icon_key, icon) in &icon_theme.file_icons {
            for path in std::iter::once(&icon.path).chain(&icon.dark_path) {
                assert!(
                    assets.join(path.as_ref()).is_file(),
                    "missing icon for {icon_key}: {path}"
                );
            }
        }
        let mut colored = HashSet::default();
        for (_, icon_keys) in ICON_KEYS_BY_COLOR {
            for icon_key in *icon_keys {
                assert!(colored.insert(icon_key), "{icon_key} has two colors");
                assert!(
                    icon_theme.file_icons[*icon_key].color.is_some(),
                    "{icon_key} is not colored"
                );
            }
        }
    }
}
