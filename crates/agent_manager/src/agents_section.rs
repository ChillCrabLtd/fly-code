//! The page with the installed agents and the registry to install more from.

use crate::{AgentManager, RowId, agent_form::AgentForm, servers};
use agent_servers::default_registry_agent_settings;
use anyhow::{Context as _, Result};
use collections::HashMap;
use flycode_actions::agent_manager::{Edit, Remove, Section};
use fs::{Fs, RemoveOptions};
use futures::StreamExt as _;
use gpui::{Context, Entity, ReadGlobal as _, Task, Window};
use project::{
    AgentId, RegistryAgent,
    agent_server_store::{AllAgentServersSettings, CustomAgentServerSettings},
};
use settings::{Settings as _, SettingsFile, SettingsStore};
use std::path::{Path, PathBuf};
use ui::{ContextMenu, Tooltip, prelude::*};
use util::paths::PathExt as _;

/// The download of a registry agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Running,
    Failed(SharedString),
}

#[derive(Clone)]
pub(crate) struct InstalledAgent {
    id: AgentId,
    name: SharedString,
    icon: Option<SharedString>,
    detail: SharedString,
    is_registry: bool,
    /// The registry installs it as an npm package instead of an archive.
    is_npm: bool,
    /// The newest version of the registry.
    version: Option<SharedString>,
    problem: Option<SharedString>,
}

impl AgentManager {
    fn registry_agents<'a>(&'a self, cx: &'a App) -> &'a [RegistryAgent] {
        self.registry
            .as_ref()
            .map(|registry| registry.read(cx).agents())
            .unwrap_or_default()
    }

    pub(crate) fn installed_agents(&self, cx: &App) -> Vec<InstalledAgent> {
        let registry = self.registry_agents(cx);
        let is_fetching = self
            .registry
            .as_ref()
            .is_some_and(|registry| registry.read(cx).is_fetching());
        let mut agents = AllAgentServersSettings::get_global(cx)
            .iter()
            .map(|(id, settings)| {
                let id = AgentId::new(id.clone());
                match settings {
                    CustomAgentServerSettings::Custom { command, .. } => InstalledAgent {
                        name: id.0.clone(),
                        icon: None,
                        detail: servers::shown_command(&command.path, &command.args),
                        is_registry: false,
                        is_npm: false,
                        version: None,
                        problem: None,
                        id,
                    },
                    CustomAgentServerSettings::Registry { .. } => {
                        let listed = registry.iter().find(|agent| *agent.id() == id);
                        InstalledAgent {
                            name: listed
                                .map(|agent| agent.name().clone())
                                .unwrap_or_else(|| id.0.clone()),
                            icon: listed.and_then(|agent| agent.icon_path().cloned()),
                            detail: listed
                                .map(|agent| agent.description().clone())
                                .unwrap_or_default(),
                            is_registry: true,
                            is_npm: matches!(listed, Some(RegistryAgent::Npx(_))),
                            version: listed.map(|agent| agent.version().clone()),
                            problem: match listed {
                                None if is_fetching => None,
                                None => Some("The registry does not list this agent.".into()),
                                Some(agent) if !agent.supports_current_platform() => {
                                    Some("It does not support this computer.".into())
                                }
                                Some(_) => None,
                            },
                            id,
                        }
                    }
                }
            })
            .collect::<Vec<_>>();
        agents.sort_by_cached_key(|agent| agent.name.to_lowercase());
        agents
    }

    fn visible_installed_agents(&self, cx: &App) -> Vec<InstalledAgent> {
        self.installed_agents(cx)
            .into_iter()
            .filter(|agent| self.matches(&[&agent.name, agent.id.as_ref(), &agent.detail], cx))
            .collect()
    }

    /// The agents that can be installed. The ones for other platforms come last.
    fn visible_registry_agents(&self, cx: &App) -> Vec<RegistryAgent> {
        let installed = AllAgentServersSettings::get_global(cx);
        let mut agents = self
            .registry_agents(cx)
            .iter()
            .filter(|agent| {
                !installed.contains_key(agent.id().as_ref())
                    && self.matches(
                        &[agent.name(), agent.id().as_ref(), agent.description()],
                        cx,
                    )
            })
            .cloned()
            .collect::<Vec<_>>();
        agents.sort_by_cached_key(|agent| {
            (
                !agent.supports_current_platform(),
                agent.name().to_lowercase(),
            )
        });
        agents
    }

    pub(crate) fn agent_row_ids(&self, cx: &App) -> Vec<RowId> {
        let installed = self
            .visible_installed_agents(cx)
            .into_iter()
            .map(|agent| RowId::Agent(agent.id));
        let available = self
            .visible_registry_agents(cx)
            .into_iter()
            .map(|agent| RowId::Registry(agent.id().clone()));
        installed.chain(available).collect()
    }

    pub(crate) fn render_agents(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        let installed = self.visible_installed_agents(cx);
        let mut rows = installed
            .iter()
            .map(|agent| self.render_installed_agent(agent, window, cx))
            .collect::<Vec<_>>();
        if rows.is_empty() && !self.is_searching(cx) {
            rows.push(self.render_empty_row(
                "No agents yet. Install one from the registry below, or add your own.",
                None,
            ));
        }
        if !rows.is_empty() {
            elements.push(
                self.render_group("Installed", None, rows, cx)
                    .into_any_element(),
            );
        }

        let Some(registry) = self.registry.clone() else {
            return elements;
        };
        let (is_fetching, error) = {
            let registry = registry.read(cx);
            (registry.is_fetching(), registry.fetch_error())
        };
        let has_agents = !self.registry_agents(cx).is_empty();
        let mut rows = self
            .visible_registry_agents(cx)
            .iter()
            .map(|agent| self.render_registry_agent(agent, window, cx))
            .collect::<Vec<_>>();
        let has_failed = error.is_some();
        if let Some(error) = error {
            let cause = error.rsplit(": ").next().unwrap_or(&error);
            let text = if has_agents {
                format!("The list may be out of date, because it could not be loaded: {cause}")
            } else {
                format!("The registry could not be loaded: {cause}")
            };
            rows.insert(0, self.render_warning_row(text));
        } else if rows.is_empty() && !self.is_searching(cx) {
            rows.push(self.render_empty_row(
                if is_fetching {
                    "Loading the registry…"
                } else {
                    "Every agent of the registry is installed."
                },
                None,
            ));
        }
        if !rows.is_empty() {
            let label = if has_failed {
                "Try Again"
            } else {
                "Check for Updates"
            };
            let refresh = Button::new("refresh-registry", label)
                .label_size(LabelSize::Small)
                .color(Color::Muted)
                .size(ButtonSize::Compact)
                .loading(is_fetching)
                .disabled(is_fetching)
                .tooltip(Tooltip::text("Load the Newest List and Versions"))
                .on_click(cx.listener(|this, _, _, cx| this.refresh_registry(cx)));
            elements.push(
                self.render_group("Registry", Some(refresh.into_any_element()), rows, cx)
                    .into_any_element(),
            );
        }
        elements
    }

    fn refresh_registry(&mut self, cx: &mut Context<Self>) {
        if let Some(registry) = &self.registry {
            registry.update(cx, |registry, cx| registry.refresh(cx));
        }
    }

    fn render_agent_icon(&self, icon: Option<&SharedString>) -> Icon {
        match icon {
            Some(path) => Icon::from_external_svg(path.clone()),
            None => Icon::new(IconName::Sparkle),
        }
        .size(IconSize::Small)
        .color(Color::Muted)
    }

    fn render_agent_title(
        &self,
        row: &RowId,
        name: &SharedString,
        version: Option<SharedString>,
    ) -> impl IntoElement + use<> {
        h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(self.render_name(row, name.clone(), Color::Default))
            .children(version.map(|version| {
                Label::new(version)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .single_line()
                    .flex_none()
            }))
    }

    fn render_agent_subtitle(
        &self,
        detail: &SharedString,
        progress: Option<&Progress>,
        problem: Option<&SharedString>,
        is_command: bool,
        cx: &App,
    ) -> AnyElement {
        let detail = (!detail.is_empty()).then(|| {
            Label::new(detail.clone())
                .size(if is_command {
                    LabelSize::XSmall
                } else {
                    LabelSize::Small
                })
                .color(Color::Muted)
                .map(|this| {
                    if is_command {
                        this.buffer_font(cx).truncate()
                    } else {
                        this.line_clamp(2)
                    }
                })
        });
        let failure = match progress {
            Some(Progress::Failed(error)) => Some(format!("The download failed: {error}").into()),
            _ => problem.cloned(),
        };
        v_flex()
            .w_full()
            .min_w_0()
            .children(detail)
            .children(failure.map(|text: SharedString| {
                Label::new(text)
                    .size(LabelSize::Small)
                    .color(Color::Warning)
                    .line_clamp(4)
            }))
            .into_any_element()
    }

    /// The version on the disk and, if the registry has another one, that one.
    fn update_for(&self, agent: &InstalledAgent) -> Option<(SharedString, SharedString)> {
        let installed = self.installed_versions.get(&agent.id)?.clone();
        let newest = agent.version.clone()?;
        (installed != newest).then_some((installed, newest))
    }

    fn render_installed_agent(
        &self,
        agent: &InstalledAgent,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = RowId::Agent(agent.id.clone());
        let progress = self.progress.get(&agent.id);
        let update = self.update_for(agent);
        let version = match &update {
            Some((installed, newest)) => Some(format!("{installed} → {newest}").into()),
            None => agent.version.clone(),
        };
        let content = self.render_title(
            self.render_agent_icon(agent.icon.as_ref()),
            self.render_agent_title(&row, &agent.name, version),
            Some(self.render_agent_subtitle(
                &agent.detail,
                progress,
                agent.problem.as_ref(),
                !agent.is_registry,
                cx,
            )),
        );
        let is_downloading = progress == Some(&Progress::Running);
        let has_failed = matches!(progress, Some(Progress::Failed(_)));
        let action = if is_downloading {
            Some(
                self.render_download_button(&row, "Downloading…")
                    .disabled(true)
                    .loading(true),
            )
        } else if has_failed || update.is_some() {
            let label = if has_failed { "Try Again" } else { "Update" };
            Some(
                self.render_download_button(&row, label)
                    .tooltip(Tooltip::text(
                        "Download Now. Otherwise It Happens at the Next Start.",
                    ))
                    .on_click(cx.listener({
                        let id = agent.id.clone();
                        move |this, _, _, cx| this.download_agent(id.clone(), cx)
                    })),
            )
        } else {
            None
        };
        let controls = h_flex()
            .gap_1p5()
            .children(action)
            .child(self.render_menu_button(&row, cx));
        self.render_row(row, content, controls, None, window, cx)
    }

    fn render_download_button(&self, row: &RowId, label: &'static str) -> Button {
        Button::new(row.element_id("download"), label)
            .label_size(LabelSize::Small)
            .style(ButtonStyle::Outlined)
    }

    fn render_registry_agent(
        &self,
        agent: &RegistryAgent,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = RowId::Registry(agent.id().clone());
        let is_supported = agent.supports_current_platform();
        let problem = (!is_supported).then(|| "It does not support this computer.".into());
        let content = self.render_title(
            self.render_agent_icon(agent.icon_path()),
            self.render_agent_title(&row, agent.name(), Some(agent.version().clone())),
            Some(self.render_agent_subtitle(
                agent.description(),
                None,
                problem.as_ref(),
                false,
                cx,
            )),
        );
        let controls = h_flex()
            .gap_1p5()
            .when(is_supported, |this| {
                this.child(
                    self.render_download_button(&row, "Install")
                        .aria_label(format!("Install {}", agent.name()))
                        .tooltip(Tooltip::text("Add to the Agent Panel and Download"))
                        .on_click(cx.listener({
                            let id = agent.id().clone();
                            move |this, _, _, cx| this.install_agent(id.clone(), cx)
                        })),
                )
            })
            .child(self.render_menu_button(&row, cx));
        self.render_row(row, content, controls, None, window, cx)
    }

    fn with_links(menu: ContextMenu, agent: Option<&RegistryAgent>) -> ContextMenu {
        let links = agent
            .into_iter()
            .flat_map(|agent| {
                [
                    ("Website", agent.website()),
                    ("Source Code", agent.repository()),
                    ("License", agent.license_url()),
                ]
            })
            .filter_map(|(label, url)| Some((label, url?.clone())))
            .collect::<Vec<_>>();
        links.into_iter().fold(menu, |menu, (label, url)| {
            menu.item(
                ui::ContextMenuEntry::new(label)
                    .icon(IconName::ArrowUpRight)
                    .icon_position(IconPosition::End)
                    .icon_color(Color::Muted)
                    .handler(move |_, cx| cx.open_url(&url)),
            )
        })
    }

    pub(crate) fn agent_menu(
        &self,
        id: &AgentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let row = RowId::Agent(id.clone());
        let listed = self
            .registry_agents(cx)
            .iter()
            .find(|agent| agent.id() == id)
            .filter(|_| {
                matches!(
                    AllAgentServersSettings::get_global(cx).get(id.as_ref()),
                    Some(CustomAgentServerSettings::Registry { .. })
                )
            })
            .cloned();
        let edit = self.menu_handler(&row, cx, |this, window, cx| this.edit(&Edit, window, cx));
        let remove = self.menu_handler(&row, cx, |this, window, cx| {
            this.remove(&Remove, window, cx)
        });
        let open_settings = self.menu_handler(&row, cx, |this, window, cx| {
            this.open_settings(crate::SettingsTarget::User, window, cx)
        });
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let menu = menu
                .context(focus_handle)
                .entry("Edit…", Some(Box::new(Edit)), edit)
                .entry("Open Settings File", None, open_settings);
            let menu = if listed.is_some() {
                Self::with_links(menu.separator(), listed.as_ref())
            } else {
                menu
            };
            menu.separator()
                .entry("Remove…", Some(Box::new(Remove)), remove)
        }))
    }

    pub(crate) fn registry_menu(
        &self,
        id: &AgentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let agent = self
            .registry_agents(cx)
            .iter()
            .find(|agent| agent.id() == id)?
            .clone();
        let install = self.menu_handler(&RowId::Registry(id.clone()), cx, {
            let id = id.clone();
            move |this, _, cx| this.install_agent(id.clone(), cx)
        });
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let menu = menu
                .context(focus_handle)
                .when(agent.supports_current_platform(), |menu| {
                    menu.entry("Install", Some(Box::new(menu::Confirm)), install)
                        .separator()
                });
            Self::with_links(menu, Some(&agent))
        }))
    }

    pub(crate) fn edit_agent(&mut self, id: AgentId, window: &mut Window, cx: &mut Context<Self>) {
        let settings = SettingsStore::global(cx)
            .get_content_for_file(SettingsFile::User)
            .and_then(|content| content.agent_servers.as_ref()?.get(id.as_ref()).cloned());
        let Some(settings) = settings else {
            return;
        };
        let name = self
            .registry_agents(cx)
            .iter()
            .find(|agent| *agent.id() == id)
            .map(|agent| agent.name().clone());
        let form = cx.new(|cx| AgentForm::new(Some((id, settings)), name, window, cx));
        self.show_form(form, window, cx);
    }

    /// Adds the agent to the settings, then downloads it so that its first session starts fast.
    pub(crate) fn install_agent(&mut self, id: AgentId, cx: &mut Context<Self>) {
        let is_supported = self
            .registry_agents(cx)
            .iter()
            .any(|agent| *agent.id() == id && agent.supports_current_platform());
        if !is_supported {
            return;
        }
        let saved = settings::update_settings_file_with_completion(<dyn Fs>::global(cx), cx, {
            let id = id.to_string();
            move |settings, _| {
                settings
                    .agent_servers
                    .get_or_insert_default()
                    .entry(id)
                    .or_insert_with(default_registry_agent_settings);
            }
        });
        let saved =
            cx.background_spawn(async move { saved.await.context("The settings were not saved")? });
        self.run(saved, cx, move |this, cx| {
            this.selected = Some(RowId::Agent(id.clone()));
            this.reveals_selection = true;
            this.download_agent(id, cx);
        });
    }

    /// Downloads the version that the registry lists now. Without this, it happens when the
    /// agent starts.
    fn download_agent(&mut self, id: AgentId, cx: &mut Context<Self>) {
        if self.progress.get(&id) == Some(&Progress::Running) {
            return;
        }
        let store = self.project.read(cx).agent_server_store().clone();
        let command = store.update(cx, |store, cx| {
            let agent = store.get_external_agent(&id)?;
            Some(agent.get_command(Vec::new(), HashMap::default(), &mut cx.to_async()))
        });
        let Some(command) = command else {
            return;
        };
        self.progress.insert(id.clone(), Progress::Running);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = command.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.progress.remove(&id);
                        if this.update_is_available(&id, cx) {
                            this.needs_new_session.insert(Section::Agents);
                        }
                    }
                    Err(error) => {
                        let error = Progress::Failed(format!("{error:#}").into());
                        this.progress.insert(id, error);
                    }
                }
                this.find_installed_versions(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn update_is_available(&self, id: &AgentId, cx: &App) -> bool {
        self.installed_agents(cx)
            .iter()
            .any(|agent| agent.id == *id && self.update_for(agent).is_some())
    }

    pub(crate) fn remove_agent(
        &mut self,
        id: AgentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self
            .installed_agents(cx)
            .into_iter()
            .find(|agent| agent.id == id)
        else {
            return;
        };
        let file = paths::settings_file().compact();
        let mut detail = format!(
            "It is removed from your settings in {}, and its open sessions end.",
            file.display()
        );
        let download = download_directory(&id, agent.is_npm)
            .filter(|_| agent.is_registry && self.installed_versions.contains_key(&id));
        if let Some(download) = &download {
            detail.push_str(&format!(
                " Its download in {} is deleted.",
                download.compact().display()
            ));
        }
        self.confirm_removal(
            format!("Remove the agent “{}”?", agent.name),
            detail,
            "Remove",
            window,
            cx,
            move |this, _, cx| {
                let fs = <dyn Fs>::global(cx);
                let saved = settings::update_settings_file_with_completion(fs.clone(), cx, {
                    let id = id.to_string();
                    move |settings, _| {
                        if let Some(agents) = settings.agent_servers.as_mut() {
                            agents.remove(&id);
                        }
                    }
                });
                let removed = cx.background_spawn(async move {
                    saved.await.context("The settings were not saved")??;
                    if let Some(download) = download {
                        let options = RemoveOptions {
                            recursive: true,
                            ignore_if_not_exists: true,
                        };
                        fs.remove_dir(&download, options)
                            .await
                            .with_context(|| format!("Could not delete {}", download.display()))?;
                    }
                    Ok(())
                });
                this.run(removed, cx, move |this, cx| {
                    this.progress.remove(&id);
                    this.installed_versions.remove(&id);
                    this.selected = None;
                    cx.notify();
                });
            },
        );
    }

    /// Looks up which versions of the registry agents are on the disk.
    pub(crate) fn find_installed_versions(&mut self, cx: &mut Context<Self>) {
        let settings = AllAgentServersSettings::get_global(cx);
        let agents = self
            .registry_agents(cx)
            .iter()
            .filter(|agent| {
                matches!(
                    settings.get(agent.id().as_ref()),
                    Some(CustomAgentServerSettings::Registry { .. })
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        let fs = self.project.read(cx).fs().clone();
        let versions: Task<HashMap<AgentId, SharedString>> = cx.background_spawn(async move {
            let root = paths::external_agents_dir().join("registry");
            let mut versions = HashMap::default();
            for agent in agents {
                if let Ok(Some(version)) = installed_version(fs.as_ref(), &root, &agent).await {
                    versions.insert(agent.id().clone(), version);
                }
            }
            versions
        });
        self._versions_task = cx.spawn(async move |this, cx| {
            let versions = versions.await;
            this.update(cx, |this, cx| {
                this.installed_versions = versions;
                cx.notify();
            })
            .ok();
        });
    }
}

/// Where the files of a registry agent are. Returns `None` for an ID that is not the name of
/// a directory of its own.
fn download_directory(id: &AgentId, is_npm: bool) -> Option<PathBuf> {
    let name = id.as_ref();
    let is_plain_name = !name.is_empty()
        && !name.starts_with('.')
        && !matches!(name, "npx" | "icons" | "registry.json")
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character));
    let root = paths::external_agents_dir().join("registry");
    let root = if is_npm { root.join("npx") } else { root };
    is_plain_name.then(|| root.join(name))
}

async fn installed_version(
    fs: &dyn Fs,
    root: &Path,
    agent: &RegistryAgent,
) -> Result<Option<SharedString>> {
    match agent {
        RegistryAgent::Binary(agent) => {
            let directory = root.join(agent.metadata.id.as_ref());
            if !fs.is_dir(&directory).await {
                return Ok(None);
            }
            let mut entries = fs.read_dir(&directory).await?;
            let mut newest: Option<(fs::MTime, SharedString)> = None;
            while let Some(entry) = entries.next().await {
                let path = entry?;
                let Some(version) = version_of_directory(&path) else {
                    continue;
                };
                let Some(metadata) = fs.metadata(&path).await?.filter(|entry| entry.is_dir) else {
                    continue;
                };
                if newest
                    .as_ref()
                    .is_none_or(|(mtime, _)| metadata.mtime.bad_is_greater_than(*mtime))
                {
                    newest = Some((metadata.mtime, version.into()));
                }
            }
            Ok(newest.map(|(_, version)| version))
        }
        RegistryAgent::Npx(agent) => {
            let manifest: PathBuf = root
                .join("npx")
                .join(agent.metadata.id.as_ref())
                .join("node_modules")
                .join(package_name(&agent.package))
                .join("package.json");
            if !fs.is_file(&manifest).await {
                return Ok(None);
            }
            let manifest: serde_json::Value = serde_json::from_str(&fs.load(&manifest).await?)?;
            Ok(manifest["version"]
                .as_str()
                .map(|version| version.to_string().into()))
        }
    }
}

/// Reads the version from `v_<version>_<hash>_<hash>`.
fn version_of_directory(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.strip_prefix("v_")?;
    if name.ends_with(".lease") {
        return None;
    }
    let mut parts = name.rsplitn(3, '_');
    let (_, _, version) = (parts.next()?, parts.next()?, parts.next()?);
    Some(version.to_string())
}

/// Removes the version from `name@version`, where the name can start with a scope.
fn package_name(package: &str) -> &str {
    match package.rfind('@') {
        Some(index) if index > 0 => &package[..index],
        _ => package,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions_and_package_names() {
        let version = |name: &str| version_of_directory(Path::new(name));
        assert_eq!(version("/a/v_1.2.0_0123_4567").as_deref(), Some("1.2.0"));
        assert_eq!(version("/a/v_1.2.0_0123_4567.lease"), None);
        assert_eq!(version("/a/retired_v_1.2.0_0123_4567"), None);
        for id in ["", "..", "a/b", "npx", "icons", "registry.json"] {
            assert_eq!(download_directory(&AgentId::new(id), false), None, "{id:?}");
        }
        assert_eq!(package_name("@scope/agent@1.2.0"), "@scope/agent");
        assert_eq!(package_name("agent@1.2.0"), "agent");
        assert_eq!(package_name("@scope/agent"), "@scope/agent");
    }
}
