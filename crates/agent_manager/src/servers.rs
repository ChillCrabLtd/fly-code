//! Reads and writes the MCP servers of the user and project settings files.

use crate::{AgentContext, Scope, ToolList};
use anyhow::{Context as _, Result};
use collections::{HashMap, HashSet};
use context_server::{ContextServerId, secrets};
use fs::Fs;
use gpui::{App, Entity, ReadGlobal as _, SharedString, Task};
use project::{
    Project, ProjectPath, WorktreeId,
    context_server_store::{ContextServerStatus, ContextServerStore},
    trusted_worktrees::TrustedWorktrees,
};
use settings::{ContextServerSettingsContent, SettingsFile, SettingsStore};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use util::{ResultExt as _, paths::PathExt as _, rel_path::RelPath};

/// The settings file that a server is defined in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsTarget {
    User,
    Project(WorktreeId),
}

impl SettingsTarget {
    pub fn scope(self) -> Scope {
        match self {
            Self::User => Scope::Global,
            Self::Project(_) => Scope::Project,
        }
    }

    pub fn for_scope(scope: Scope, project: &Entity<Project>, cx: &App) -> Option<Self> {
        match scope {
            Scope::Global => Some(Self::User),
            Scope::Project => project
                .read(cx)
                .visible_worktrees(cx)
                .find(|worktree| worktree.read(cx).root_dir().is_some())
                .map(|worktree| Self::Project(worktree.read(cx).id())),
        }
    }

    pub fn file(self) -> SettingsFile {
        match self {
            Self::User => SettingsFile::User,
            Self::Project(id) => SettingsFile::Project((id, RelPath::empty_arc())),
        }
    }

    /// The absolute path of the settings file.
    pub fn path(self, project: &Entity<Project>, cx: &App) -> Option<PathBuf> {
        match self {
            Self::User => Some(paths::settings_file().clone()),
            Self::Project(id) => {
                let worktree = project.read(cx).worktree_for_id(id, cx)?;
                Some(
                    worktree
                        .read(cx)
                        .absolutize(paths::local_settings_file_relative_path()),
                )
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerKey {
    pub target: SettingsTarget,
    pub id: ContextServerId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub key: ServerKey,
    pub settings: ContextServerSettingsContent,
    /// Another settings file that takes precedence also defines a server with this name.
    pub is_overridden: bool,
}

/// What a server is doing, in the terms that the manager shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    Off,
    Overridden,
    /// Project settings do not apply until the project is trusted, and no command runs in it.
    NotTrusted,
    Waiting,
    Starting,
    Running(Option<ToolList>),
    Failed(SharedString),
    NeedsSignIn,
    NeedsClientSecret(Option<SharedString>),
    SigningIn,
}

impl ServerState {
    /// Whether the user has to do something before the server works.
    pub fn needs_attention(&self) -> bool {
        matches!(
            self,
            Self::Failed(_) | Self::NeedsSignIn | Self::NeedsClientSecret(_)
        )
    }
}

impl Server {
    pub fn is_enabled(&self) -> bool {
        match &self.settings {
            ContextServerSettingsContent::Stdio { enabled, .. }
            | ContextServerSettingsContent::Http { enabled, .. } => *enabled,
        }
    }

    /// The command line or the address, without anything that can hold a secret.
    pub fn transport(&self) -> SharedString {
        match &self.settings {
            ContextServerSettingsContent::Stdio { command, .. } => {
                shown_command(&command.path, &command.args)
            }
            ContextServerSettingsContent::Http { url, .. } => display_url(url).into(),
        }
    }

    pub fn is_http(&self) -> bool {
        matches!(self.settings, ContextServerSettingsContent::Http { .. })
    }

    /// Whether Fly Code signs in to the server, instead of sending a configured header.
    pub fn can_sign_in(&self) -> bool {
        match &self.settings {
            ContextServerSettingsContent::Http { headers, .. } => !headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("authorization")),
            ContextServerSettingsContent::Stdio { .. } => false,
        }
    }

    /// Whether agents get this server in the project. Agents of a remote project run on its
    /// host, where commands of this computer do not exist.
    pub fn reaches_agents(&self, project: &Project) -> bool {
        match &self.settings {
            ContextServerSettingsContent::Stdio { remote, .. } => project.is_local() || *remote,
            ContextServerSettingsContent::Http { .. } => true,
        }
    }

    pub fn state(&self, context: &AgentContext, project: &Project, cx: &App) -> ServerState {
        if let SettingsTarget::Project(worktree_id) = self.key.target
            && !is_trusted(project, worktree_id, cx)
        {
            return ServerState::NotTrusted;
        }
        if self.is_overridden {
            return ServerState::Overridden;
        }
        if !self.is_enabled() {
            return ServerState::Off;
        }
        if let ContextServerSettingsContent::Http { url, .. } = &self.settings
            && let Err(error) = url::Url::parse(url)
        {
            return ServerState::Failed(format!("The URL is not valid: {error}").into());
        }
        if !matches!(self.settings, ContextServerSettingsContent::Http { .. })
            && TrustedWorktrees::has_restricted_worktrees(&project.worktree_store(), cx)
        {
            return ServerState::NotTrusted;
        }
        let status = project
            .context_server_store()
            .read(cx)
            .status_for_server(&self.key.id);
        match status {
            None | Some(ContextServerStatus::Stopped) => ServerState::Waiting,
            Some(ContextServerStatus::Starting) => ServerState::Starting,
            Some(ContextServerStatus::Running) => {
                ServerState::Running(context.tools(&self.key.id).cloned())
            }
            Some(ContextServerStatus::Error(error)) => {
                ServerState::Failed(SharedString::from(error))
            }
            Some(ContextServerStatus::AuthRequired) => ServerState::NeedsSignIn,
            Some(ContextServerStatus::ClientSecretRequired { error }) => {
                ServerState::NeedsClientSecret(error.map(SharedString::from))
            }
            Some(ContextServerStatus::Authenticating) => ServerState::SigningIn,
        }
    }
}

/// The command line for reading, without the values of options that hold secrets.
pub fn shown_command(program: &Path, args: &[String]) -> SharedString {
    let line = std::iter::once(program.compact().to_string_lossy().into_owned())
        .chain(secrets::redact_args(args))
        .map(|part| {
            if part.contains(char::is_whitespace) {
                format!("\"{part}\"")
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    secrets::redact(&line, secrets::secret_args(args)).into()
}

/// The command line for editing, quoted so that [`parse_command_line`] reads it back.
pub fn command_line(program: &str, args: &[String]) -> String {
    std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .map(|part| {
            shlex::try_quote(part)
                .map(|part| part.into_owned())
                .unwrap_or_else(|_| part.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits what the user typed into a program and its arguments.
pub fn parse_command_line(text: &str) -> Result<(String, Vec<String>), SharedString> {
    let mut parts = shlex::split(text)
        .ok_or("A quotation mark in the command is not closed.")?
        .into_iter();
    let program = parts
        .next()
        .filter(|program| !program.is_empty())
        .ok_or("Enter the command that starts it.")?;
    let program = match program.strip_prefix("~/") {
        Some(rest) => util::paths::home_dir()
            .join(rest)
            .to_string_lossy()
            .into_owned(),
        None => program,
    };
    Ok((program, parts.collect()))
}

/// Leaves out the user name, password and query of an address, which can hold secrets.
fn display_url(url: &str) -> String {
    let Ok(mut url) = url::Url::parse(url) else {
        return url.to_string();
    };
    url.set_username("").ok();
    url.set_password(None).ok();
    let has_query = url.query().is_some();
    url.set_query(None);
    url.set_fragment(None);
    let mut text = url.to_string();
    if has_query {
        text.push_str("?…");
    }
    text
}

fn is_trusted(project: &Project, worktree_id: WorktreeId, cx: &App) -> bool {
    TrustedWorktrees::try_get_global(cx).is_none_or(|trusted| {
        !trusted
            .read(cx)
            .restricted_worktrees(&project.worktree_store(), cx)
            .iter()
            .any(|(id, _)| *id == worktree_id)
    })
}

/// Whether the settings of the project are ignored because it is not trusted.
pub fn has_untrusted_worktree(project: &Entity<Project>, cx: &App) -> bool {
    let project = project.read(cx);
    project
        .visible_worktrees(cx)
        .any(|worktree| !is_trusted(project, worktree.read(cx).id(), cx))
}

/// The servers of the project settings, then those of the user settings, ordered by name.
pub fn configured(project: &Entity<Project>, cx: &App) -> Vec<Server> {
    let store = SettingsStore::global(cx);
    let targets = project
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| SettingsTarget::Project(worktree.read(cx).id()))
        .chain([SettingsTarget::User]);
    let mut servers = Vec::new();
    let mut names = HashSet::default();
    for target in targets {
        let Some(content) = store.get_content_for_file(target.file()) else {
            continue;
        };
        let mut entries = content.project.context_servers.iter().collect::<Vec<_>>();
        entries.sort_by_cached_key(|(name, _)| name.to_lowercase());
        for (name, settings) in entries {
            servers.push(Server {
                key: ServerKey {
                    target,
                    id: ContextServerId(name.clone()),
                },
                settings: settings.clone(),
                is_overridden: !names.insert(name.clone()),
            });
        }
    }
    servers
}

type Servers = HashMap<Arc<str>, ContextServerSettingsContent>;

/// Changes the servers of one settings file, and leaves the rest of the file as it is.
pub fn update(
    target: SettingsTarget,
    project: &Entity<Project>,
    change: impl FnOnce(&mut Servers) + Send + 'static,
    cx: &mut App,
) -> Task<Result<()>> {
    match target {
        SettingsTarget::User => {
            let saved = settings::update_settings_file_with_completion(
                <dyn Fs>::global(cx),
                cx,
                move |settings, _| change(&mut settings.project.context_servers),
            );
            cx.spawn(async move |_| saved.await.context("The settings were not saved")?)
        }
        SettingsTarget::Project(worktree_id) => {
            update_project_settings(worktree_id, project.clone(), change, cx)
        }
    }
}

fn update_project_settings(
    worktree_id: WorktreeId,
    project: Entity<Project>,
    change: impl FnOnce(&mut Servers) + 'static,
    cx: &mut App,
) -> Task<Result<()>> {
    let path: Arc<RelPath> = paths::local_settings_file_relative_path().into();
    cx.spawn(async move |cx| {
        let worktree = project
            .read_with(cx, |project, cx| project.worktree_for_id(worktree_id, cx))
            .context("The project was closed")?;
        let exists = worktree.read_with(cx, |worktree, _| worktree.entry_for_path(&path).is_some());
        if !exists {
            worktree
                .update(cx, |worktree, cx| {
                    worktree.create_entry(path.clone(), false, None, cx)
                })
                .await?;
        }
        let buffer = project
            .update(cx, |project, cx| {
                project.open_buffer(ProjectPath { worktree_id, path }, cx)
            })
            .await
            .context("Could not open the project settings")?;
        buffer.update(cx, |buffer, cx| {
            let text = cx
                .global::<SettingsStore>()
                .new_text_for_update(buffer.text(), |settings| {
                    change(&mut settings.project.context_servers)
                })
                .context("The project settings are not valid JSON")?;
            buffer.set_text(text, cx);
            anyhow::Ok(())
        })?;
        project
            .update(cx, |project, cx| project.save_buffer(buffer, cx))
            .await
            .context("Could not save the project settings")
    })
}

pub fn set_enabled(
    key: &ServerKey,
    is_enabled: bool,
    project: &Entity<Project>,
    cx: &mut App,
) -> Task<Result<()>> {
    let name = key.id.0.clone();
    update(
        key.target,
        project,
        move |servers| {
            if let Some(settings) = servers.get_mut(&name) {
                settings.set_enabled(is_enabled);
            }
        },
        cx,
    )
}

pub fn remove(key: &ServerKey, project: &Entity<Project>, cx: &mut App) -> Task<Result<()>> {
    let name = key.id.0.clone();
    update(
        key.target,
        project,
        move |servers| {
            servers.remove(&name);
        },
        cx,
    )
}

pub fn restart(id: &ContextServerId, store: &Entity<ContextServerStore>, cx: &mut App) {
    store.update(cx, |store, cx| {
        if let Some(server) = store.get_server(id) {
            store.start_server(server, cx);
        }
    });
}

pub fn sign_in(id: &ContextServerId, store: &Entity<ContextServerStore>, cx: &mut App) {
    store.update(cx, |store, cx| {
        store.authenticate_server(id, cx).log_err();
    });
}

pub fn sign_out(id: &ContextServerId, store: &Entity<ContextServerStore>, cx: &mut App) {
    store.update(cx, |store, cx| {
        store.logout_server(id, cx).log_err();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_keep_quoted_arguments() {
        let (program, args) =
            parse_command_line(r#"npx -y "@example/my server" --flag"#).expect("command");
        assert_eq!(program, "npx");
        assert_eq!(args, ["-y", "@example/my server", "--flag"]);
        assert_eq!(
            parse_command_line(&command_line(&program, &args)),
            Ok((program, args))
        );
        assert!(parse_command_line("  ").is_err());
        assert!(parse_command_line("a 'b").is_err());
    }

    #[test]
    fn urls_are_shown_without_secrets() {
        assert_eq!(
            display_url("https://user:pass@example.com/mcp?key=secret"),
            "https://example.com/mcp?…"
        );
        assert_eq!(display_url("not a url"), "not a url");
    }
}
