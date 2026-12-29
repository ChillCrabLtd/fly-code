//! Finds the skills that agents can read from disk: folders with a `SKILL.md`.

use crate::{Scope, claude_plugins, owners};
use anyhow::{Context as _, Result, bail};
use collections::HashMap;
use fs::{CopyOptions, Fs};
use futures::StreamExt as _;
use gpui::SharedString;
use project::AgentId;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use util::paths::PathExt as _;

pub const SKILL_FILE: &str = "SKILL.md";
/// Where Fly Code creates skills, below a project or the home directory.
pub const SKILLS_DIR: &str = ".agents/skills";
/// Where Claude keeps the skills of a claude.ai account, in one folder for each account.
const CLAUDE_SYNCED_DIR: &str = "synced";
const MAX_NAME_LENGTH: usize = 64;
const MAX_DESCRIPTION_LENGTH: usize = 1024;

/// The directories that are searched for skills and instructions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    pub project: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Roots {
    pub fn iter(&self) -> impl Iterator<Item = (Scope, &Path)> {
        let project = self
            .project
            .iter()
            .map(|root| (Scope::Project, root.as_path()));
        let home = self.home.iter().map(|root| (Scope::Global, root.as_path()));
        project.chain(home)
    }

    /// The first directory of the scope, in which new files are created.
    pub fn first(&self, scope: Scope) -> Option<&Path> {
        match scope {
            Scope::Project => self.project.first().map(PathBuf::as_path),
            Scope::Global => self.home.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// An agent cannot use the skill.
    Error(SharedString),
    /// Some agents may refuse the skill or change how they use it.
    Warning(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub scope: Scope,
    pub name: SharedString,
    pub description: Option<SharedString>,
    pub folder: PathBuf,
    /// The skills directories that lead to this folder. All but the first are links to it.
    pub locations: Vec<PathBuf>,
    /// Whose directories the locations are in.
    owners: Vec<String>,
    /// Where an agent got the skill from, if it installs and updates the skill by itself.
    pub source: Option<SharedString>,
    pub problems: Vec<Problem>,
    /// The folder is only a link to the real one.
    pub is_link: bool,
    /// Other skills with the same name.
    pub same_name: Vec<PathBuf>,
    /// The folder after following every link.
    pub real_folder: PathBuf,
}

impl Skill {
    pub fn file(&self) -> PathBuf {
        self.folder.join(SKILL_FILE)
    }

    pub fn is_usable(&self) -> bool {
        !self
            .problems
            .iter()
            .any(|problem| matches!(problem, Problem::Error(_)))
    }

    /// Whether the agent looks for skills in one of the locations. What an agent installs by
    /// itself is only for that agent.
    pub fn is_for(&self, agent: &AgentId) -> bool {
        self.owners.iter().any(|owner| {
            if self.source.is_some() {
                owners::owns(agent, owner)
            } else {
                owners::reads(agent, owner, self.scope)
            }
        })
    }

    pub fn folder_name(&self) -> String {
        file_name(&self.folder)
    }
}

/// A directory with a folder for every skill.
struct SkillDirectory {
    scope: Scope,
    path: PathBuf,
    owner: String,
    /// The name that the agent puts before the names of the skills.
    prefix: Option<String>,
    source: Option<SharedString>,
}

/// What a scan found, and the directories to watch for changes.
#[derive(Debug, Default)]
pub struct SkillScan {
    pub skills: Vec<Skill>,
    pub directories: Vec<PathBuf>,
}

pub async fn scan(fs: &dyn Fs, roots: &Roots) -> SkillScan {
    let mut scan = SkillScan::default();
    let mut directories = Vec::new();
    for (scope, root) in roots.iter() {
        directories.extend(skill_directories(fs, root, scope).await);
    }
    for plugin in claude_plugins::find(fs, roots).await {
        directories.push(SkillDirectory {
            scope: plugin.scope,
            path: plugin.skills,
            owner: owners::CLAUDE.into(),
            prefix: Some(plugin.name),
            source: Some(format!("Plugin {}", plugin.id).into()),
        });
    }
    for directory in directories {
        for folder in skill_folders(fs, &directory).await {
            let skill = load_skill(fs, folder, &directory).await;
            add_skill(&mut scan.skills, skill);
        }
        scan.directories.push(directory.path);
    }
    find_same_names(&mut scan.skills);
    scan.skills
        .sort_by_cached_key(|skill| (skill.scope, skill.name.to_lowercase(), skill.folder.clone()));
    scan
}

/// Every agent keeps its skills in a `skills` folder of its own dot directory, so all of
/// them are searched. The shared location comes first.
async fn skill_directories(fs: &dyn Fs, root: &Path, scope: Scope) -> Vec<SkillDirectory> {
    let mut parents = child_directories(fs, root, |name| {
        name.starts_with('.') && name != ".Trash" && name != ".git"
    })
    .await;
    if scope == Scope::Global {
        parents.extend(child_directories(fs, &root.join(".config"), |_| true).await);
    }
    let shared = root.join(SKILLS_DIR);
    let mut directories = Vec::new();
    for parent in parents {
        let directory = parent.join("skills");
        if fs.is_dir(&directory).await {
            directories.push(directory);
        }
    }
    directories.sort_by_key(|directory| (*directory != shared, directory.clone()));

    let mut found = Vec::new();
    for path in directories {
        let owner = path
            .strip_prefix(root)
            .ok()
            .and_then(owners::owner)
            .unwrap_or_default()
            .to_string();
        let synced = if owner == owners::CLAUDE {
            child_directories(fs, &path.join(CLAUDE_SYNCED_DIR), |_| true).await
        } else {
            Vec::new()
        };
        found.push(SkillDirectory {
            scope,
            path,
            owner: owner.clone(),
            prefix: None,
            source: None,
        });
        found.extend(synced.into_iter().map(|path| SkillDirectory {
            scope,
            path,
            owner: owner.clone(),
            prefix: None,
            source: Some("Synced from claude.ai".into()),
        }));
    }
    found
}

async fn child_directories(
    fs: &dyn Fs,
    directory: &Path,
    include: impl Fn(&str) -> bool,
) -> Vec<PathBuf> {
    let Ok(mut entries) = fs.read_dir(directory).await else {
        return Vec::new();
    };
    let mut directories = Vec::new();
    while let Some(entry) = entries.next().await {
        if let Ok(path) = entry
            && include(&file_name(&path))
            && fs.is_dir(&path).await
        {
            directories.push(path);
        }
    }
    directories.sort();
    directories
}

/// The folders in a skills directory that are, or should be, skills. A folder without a
/// `SKILL.md` can also group skills one level below it, except for Claude, which ignores them.
async fn skill_folders(fs: &dyn Fs, directory: &SkillDirectory) -> Vec<PathBuf> {
    let is_claude = directory.owner == owners::CLAUDE;
    let mut folders = Vec::new();
    let is_included = |name: &str| !is_claude || name != CLAUDE_SYNCED_DIR;
    for folder in child_directories(fs, &directory.path, is_included).await {
        if fs.is_file(&folder.join(SKILL_FILE)).await {
            folders.push(folder);
            continue;
        }
        let mut nested = Vec::new();
        for child in child_directories(fs, &folder, |_| !is_claude).await {
            if fs.is_file(&child.join(SKILL_FILE)).await {
                nested.push(child);
            }
        }
        let is_hidden = file_name(&folder).starts_with('.');
        if nested.is_empty() && !is_hidden {
            folders.push(folder);
        } else {
            folders.extend(nested);
        }
    }
    folders
}

async fn load_skill(fs: &dyn Fs, folder: PathBuf, directory: &SkillDirectory) -> Skill {
    let folder_name = file_name(&folder);
    let real_folder = fs
        .canonicalize(&folder)
        .await
        .unwrap_or_else(|_| folder.clone());
    let is_link = fs.is_symlink(&folder).await.unwrap_or(false);
    let file = folder.join(SKILL_FILE);
    let (front_matter, problems) = if !fs.is_file(&file).await {
        let message = "This folder has no SKILL.md, so agents ignore it.";
        (FrontMatter::default(), vec![Problem::Error(message.into())])
    } else {
        match fs.load(&file).await {
            Ok(text) => match parse_front_matter(&text) {
                Ok(front_matter) => {
                    let problems = check(&front_matter, &folder_name);
                    (front_matter, problems)
                }
                Err(message) => (FrontMatter::default(), vec![Problem::Error(message.into())]),
            },
            Err(error) => {
                let message = format!("SKILL.md cannot be read: {error}");
                (FrontMatter::default(), vec![Problem::Error(message.into())])
            }
        }
    };
    let name = front_matter
        .name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(folder_name);
    Skill {
        scope: directory.scope,
        name: match &directory.prefix {
            Some(prefix) => format!("{prefix}:{name}").into(),
            None => name.into(),
        },
        description: front_matter
            .description
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty())
            .map(Into::into),
        folder,
        locations: vec![directory.path.clone()],
        owners: vec![directory.owner.clone()],
        source: directory.source.clone(),
        problems,
        is_link,
        same_name: Vec::new(),
        real_folder,
    }
}

/// Adds a skill, or another location of a skill that links lead to more than once.
fn add_skill(skills: &mut Vec<Skill>, mut skill: Skill) {
    let known = skills
        .iter_mut()
        .find(|known| known.scope == skill.scope && known.real_folder == skill.real_folder);
    let Some(known) = known else {
        skills.push(skill);
        return;
    };
    if known.is_link && !skill.is_link {
        std::mem::swap(known, &mut skill);
    }
    known.locations.append(&mut skill.locations);
    known.owners.append(&mut skill.owners);
}

fn find_same_names(skills: &mut [Skill]) {
    let mut folders = HashMap::<SharedString, Vec<(PathBuf, PathBuf)>>::default();
    for skill in skills.iter().filter(|skill| skill.is_usable()) {
        folders
            .entry(skill.name.clone())
            .or_default()
            .push((skill.real_folder.clone(), skill.folder.clone()));
    }
    for skill in skills.iter_mut().filter(|skill| skill.is_usable()) {
        skill.same_name = folders
            .get(&skill.name)
            .into_iter()
            .flatten()
            .filter(|(real_folder, _)| *real_folder != skill.real_folder)
            .map(|(_, folder)| folder.clone())
            .collect();
    }
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
struct FrontMatter {
    name: Option<String>,
    description: Option<String>,
}

fn parse_front_matter(text: &str) -> Result<FrontMatter, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(
            "SKILL.md must start with a front matter block: a line with ---, then name \
                    and description, then another line with ---."
                .into(),
        );
    }
    let mut is_closed = false;
    let mut yaml = String::from("\n");
    for line in lines {
        if line.trim_end() == "---" {
            is_closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !is_closed {
        return Err(
            "The front matter is not closed. End it with a line that contains only ---.".into(),
        );
    }
    if yaml.trim().is_empty() {
        return Ok(FrontMatter::default());
    }
    serde_yaml::from_str(&yaml).map_err(|error| format!("The front matter is not valid: {error}."))
}

fn check(front_matter: &FrontMatter, folder_name: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    match front_matter.name.as_deref().map(str::trim) {
        None | Some("") => problems.push(Problem::Error("The front matter has no name.".into())),
        Some(name) => {
            if let Err(message) = check_name(name) {
                problems.push(Problem::Warning(message));
            } else if name != folder_name {
                problems.push(Problem::Warning(
                    format!(
                        "The name differs from the folder “{folder_name}”. Some agents need them \
                         to match."
                    )
                    .into(),
                ));
            }
        }
    }
    match front_matter.description.as_deref().map(str::trim) {
        None | Some("") => problems.push(Problem::Error(
            "The front matter has no description, so an agent cannot tell when to use the skill."
                .into(),
        )),
        Some(description) if description.chars().count() > MAX_DESCRIPTION_LENGTH => {
            problems.push(Problem::Warning(
                format!("The description is longer than {MAX_DESCRIPTION_LENGTH} characters.")
                    .into(),
            ))
        }
        Some(_) => {}
    }
    problems
}

/// Checks a name against what every agent accepts.
pub fn check_name(name: &str) -> Result<(), SharedString> {
    if name.is_empty() {
        return Err("Enter a name.".into());
    }
    if name.chars().count() > MAX_NAME_LENGTH {
        return Err(format!("Use at most {MAX_NAME_LENGTH} characters for the name.").into());
    }
    let has_valid_characters = name
        .chars()
        .all(|character| matches!(character, 'a'..='z' | '0'..='9' | '-'));
    if !has_valid_characters || name.starts_with('-') || name.ends_with('-') {
        return Err("Use lowercase letters, digits and hyphens for the name.".into());
    }
    Ok(())
}

/// Creates a skill from a template and returns the path of its `SKILL.md`.
pub async fn create(fs: &dyn Fs, root: &Path, name: &str, description: &str) -> Result<PathBuf> {
    let folder = root.join(SKILLS_DIR).join(name);
    if fs.metadata(&folder).await?.is_some() {
        bail!("{} already exists.", folder.compact().display());
    }
    fs.create_dir(&folder).await?;
    let file = folder.join(SKILL_FILE);
    fs.write(&file, template(name, description)?.as_bytes())
        .await
        .with_context(|| format!("Could not write {}", file.compact().display()))?;
    Ok(file)
}

fn template(name: &str, description: &str) -> Result<String> {
    let description = serde_yaml::to_string(description)?;
    Ok(format!(
        "---\nname: {name}\ndescription: {}\n---\n\n# {name}\n\n\
         ## When to use\n\nDescribe the requests and situations this skill is for.\n\n\
         ## Steps\n\n1. First step.\n2. Second step.\n",
        description.trim_end()
    ))
}

/// Copies a skill to the shared skills directory of another scope.
pub async fn copy(fs: &dyn Fs, skill: &Skill, root: &Path) -> Result<PathBuf> {
    let target = root.join(SKILLS_DIR).join(skill.folder_name());
    if fs.metadata(&target).await?.is_some() {
        bail!("{} already exists.", target.compact().display());
    }
    fs.create_dir(&root.join(SKILLS_DIR)).await?;
    fs::copy_recursive(fs, &skill.real_folder, &target, CopyOptions::default()).await?;
    Ok(target)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::FakeFs;
    use gpui::TestAppContext;
    use serde_json::json;

    const VALID: &str = "---\nname: review\ndescription: Reviews code.\n---\nBody";

    #[test]
    fn explains_invalid_front_matter() {
        let message = |text| parse_front_matter(text).expect_err("invalid front matter");
        assert!(message("# Title").contains("must start"));
        assert!(message("---\nname: a\n").contains("not closed"));
        assert!(message("---\nname: \"a\n---\n").contains("not valid"));
        assert_eq!(
            parse_front_matter("---\r\nname: a\r\nlicense: MIT\r\n---\r\n"),
            Ok(FrontMatter {
                name: Some("a".into()),
                description: None
            })
        );
    }

    #[test]
    fn checks_names_and_descriptions() {
        assert!(check_name("release-notes-2").is_ok());
        for name in ["", "Release", "a b", "-a", "a-", &"a".repeat(65)] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
        let front_matter = FrontMatter {
            name: Some("review".into()),
            description: None,
        };
        assert!(matches!(
            check(&front_matter, "other")[..],
            [Problem::Warning(_), Problem::Error(_)]
        ));
    }

    #[test]
    fn template_is_a_valid_skill() {
        let text = template("review", "Say \"why\": always").expect("template");
        let front_matter = parse_front_matter(&text).expect("front matter");
        assert_eq!(
            front_matter.description.as_deref(),
            Some("Say \"why\": always")
        );
        assert_eq!(check(&front_matter, "review"), Vec::new());
    }

    #[gpui::test]
    async fn finds_skills_in_every_dot_directory(cx: &mut TestAppContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/project",
            json!({
                ".agents": { "skills": {
                    "review": { "SKILL.md": VALID },
                    "empty": {},
                    "group": { "nested": { "SKILL.md": VALID } },
                }},
                "skills": { "ignored": { "SKILL.md": VALID } },
            }),
        )
        .await;
        fs.insert_tree(
            "/home",
            json!({
                ".agents": { "skills": { "review": { "SKILL.md": VALID } } },
                ".tool": { "skills": { ".system": { "built-in": { "SKILL.md": VALID } } } },
                ".claude": {
                    "skills": {
                        "group": { "nested": { "SKILL.md": VALID } },
                        "synced": { "account": { "review": { "SKILL.md": VALID } } },
                    },
                    "settings.json": r#"{ "enabledPlugins": { "a@market": true, "b@market": false } }"#,
                    "plugins": {
                        "installed_plugins.json": r#"{ "plugins": {
                            "a@market": [{ "installPath": "/home/.claude/plugins/a" }],
                            "b@market": [{ "installPath": "/home/.claude/plugins/b" }]
                        } }"#,
                        "a": { "skills": { "review": { "SKILL.md": VALID } } },
                        "b": { "skills": { "review": { "SKILL.md": VALID } } },
                    },
                },
                ".config": { "other": { "skills": {} } },
            }),
        )
        .await;
        fs.create_symlink(
            Path::new("/home/.tool/skills/review"),
            PathBuf::from("/home/.agents/skills/review"),
        )
        .await
        .expect("link");
        let roots = Roots {
            project: vec!["/project".into()],
            home: Some("/home".into()),
        };

        let scan = scan(fs.as_ref(), &roots).await;

        assert_eq!(
            scan.directories,
            [
                "/project/.agents/skills",
                "/home/.agents/skills",
                "/home/.claude/skills",
                "/home/.claude/skills/synced/account",
                "/home/.config/other/skills",
                "/home/.tool/skills",
                "/home/.claude/plugins/a/skills",
            ]
            .map(PathBuf::from)
        );
        let folders = scan
            .skills
            .iter()
            .map(|skill| skill.folder.to_str().expect("path"))
            .collect::<Vec<_>>();
        assert_eq!(
            folders,
            [
                "/project/.agents/skills/empty",
                "/project/.agents/skills/group/nested",
                "/project/.agents/skills/review",
                "/home/.claude/plugins/a/skills/review",
                "/home/.claude/skills/group",
                "/home/.agents/skills/review",
                "/home/.claude/skills/synced/account/review",
                "/home/.tool/skills/.system/built-in",
            ]
        );
        assert!(!scan.skills[0].is_usable());
        assert_eq!(scan.skills[3].name.as_ref(), "a:review");
        assert_eq!(scan.skills[5].locations.len(), 2);
        let usable_by = |agent: &str| {
            let agent = AgentId::new(agent.to_string());
            scan.skills
                .iter()
                .filter(|skill| skill.is_usable() && skill.is_for(&agent))
                .map(|skill| skill.folder.to_str().expect("path"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            usable_by("claude-acp"),
            [
                "/home/.claude/plugins/a/skills/review",
                "/home/.claude/skills/synced/account/review",
            ]
        );
        assert_eq!(
            usable_by("tool-acp"),
            [
                "/project/.agents/skills/group/nested",
                "/project/.agents/skills/review",
                "/home/.agents/skills/review",
                "/home/.tool/skills/.system/built-in",
            ]
        );
        assert!(
            scan.skills[2]
                .same_name
                .contains(&PathBuf::from("/home/.agents/skills/review"))
        );
    }

    #[gpui::test]
    async fn creates_and_copies_without_overwriting(cx: &mut TestAppContext) {
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/project", json!({})).await;
        fs.insert_tree("/home", json!({})).await;
        let file = create(
            fs.as_ref(),
            Path::new("/project"),
            "review",
            "Reviews code.",
        )
        .await
        .expect("created");
        assert_eq!(file, Path::new("/project/.agents/skills/review/SKILL.md"));
        assert!(
            create(fs.as_ref(), Path::new("/project"), "review", "Again.")
                .await
                .is_err()
        );

        let roots = Roots {
            project: vec!["/project".into()],
            home: Some("/home".into()),
        };
        let skills = scan(fs.as_ref(), &roots).await.skills;
        copy(fs.as_ref(), &skills[0], Path::new("/home"))
            .await
            .expect("copied");
        assert!(
            fs.is_file(Path::new("/home/.agents/skills/review/SKILL.md"))
                .await
        );
        assert!(
            copy(fs.as_ref(), &skills[0], Path::new("/home"))
                .await
                .is_err()
        );
    }
}
