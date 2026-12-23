//! Shows the panels that extensions contribute.
//!
//! An extension declares a panel in its manifest and ships the web page that the panel shows:
//!
//! ```toml
//! [panels.chat]
//! title = "Chat"
//! icon = "sparkle"
//! entry = "panel/index.html"
//! agents = ["my-agent"]
//! ```
//!
//! The page talks to the editor through `window.flycode`, which `page_api.js` defines and
//! [`agent_bridge`] answers.

mod agent_bridge;
mod session_snapshot;
mod web_panel;
mod web_view;

use collections::{BTreeMap, HashMap};
use extension::{ExtensionHostProxy, ExtensionPanelProxy};
use gpui::{Action, App, AppContext as _, Context, Entity, Global, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use settings::{RegisterSetting, Settings};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use ui::IconName;
use util::ResultExt as _;
use web_panel::WebPanel;
use workspace::Workspace;

/// Shows and focuses a panel of an extension, or leaves it if it is focused.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = extension_panel)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    /// The ID of the extension and the ID of the panel, joined by a slash. The first panel is
    /// used when this is left out.
    #[serde(default)]
    pub panel: Option<String>,
}

pub fn init(extension_host_proxy: Arc<ExtensionHostProxy>, cx: &mut App) {
    let registry = cx.new(|_| PanelRegistry::default());
    cx.set_global(GlobalPanelRegistry(registry));
    extension_host_proxy.register_panel_proxy(PanelProxy);

    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let registry = cx.global::<GlobalPanelRegistry>().0.clone();
        let panels = Rc::new(RefCell::new(WorkspacePanels::default()));
        sync_panels(workspace, &panels, &registry, window, cx);
        cx.observe_in(&registry, window, {
            let panels = panels.clone();
            move |workspace, registry, window, cx| {
                sync_panels(workspace, &panels, &registry, window, cx);
            }
        })
        .detach();
        workspace.register_action(move |workspace, action: &Toggle, window, cx| {
            let panel = {
                let panels = panels.borrow();
                match &action.panel {
                    Some(key) => panels.get(key.as_str()),
                    None => panels.values().next(),
                }
                .cloned()
            };
            if let Some(panel) = panel {
                workspace.toggle_panel_focus_by_id(panel.entity_id(), window, cx);
            }
        });
    })
    .detach();
}

type WorkspacePanels = BTreeMap<&'static str, Entity<WebPanel>>;

/// Gives a workspace the panels in the registry, and no others.
fn sync_panels(
    workspace: &mut Workspace,
    panels: &Rc<RefCell<WorkspacePanels>>,
    registry: &Entity<PanelRegistry>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let registered = registry.read(cx).panels.clone();
    let mut panels = panels.borrow_mut();

    panels.retain(|key, panel| {
        let is_registered = registered.contains_key(key);
        if !is_registered {
            workspace.remove_panel(panel, window, cx);
        }
        is_registered
    });

    for (key, contributed) in registered {
        if let Some(panel) = panels.get(key) {
            panel.update(cx, |panel, cx| {
                panel.set_contribution(contributed, window, cx)
            });
            continue;
        }
        let workspace_handle = cx.weak_entity();
        let project = workspace.project().clone();
        let panel = cx.new(|cx| WebPanel::new(contributed, workspace_handle, project, window, cx));
        workspace.add_panel(panel.clone(), window, cx);
        panels.insert(key, panel);
    }
}

struct GlobalPanelRegistry(Entity<PanelRegistry>);

impl Global for GlobalPanelRegistry {}

/// The panels of all loaded extensions.
#[derive(Default)]
struct PanelRegistry {
    panels: BTreeMap<&'static str, ContributedPanel>,
    /// Docks order their buttons by a number that no two panels may share, so a panel keeps its
    /// number for as long as the app runs. It also keeps its strings: docks expect names that
    /// live forever, and reloading an extension must not leak new ones each time.
    known: HashMap<String, (&'static str, u32)>,
    titles: HashMap<String, &'static str>,
    revision: usize,
}

#[derive(Clone)]
struct ContributedPanel {
    key: &'static str,
    title: &'static str,
    icon: IconName,
    activation_priority: u32,
    /// Tells a reloaded extension from the one it replaces.
    revision: usize,
    panel: extension::ExtensionPanel,
}

impl PanelRegistry {
    /// Higher than the priorities of all built-in panels.
    const FIRST_ACTIVATION_PRIORITY: u32 = 1000;

    fn register(&mut self, panel: extension::ExtensionPanel) {
        let id = panel_key(&panel.extension_id, &panel.panel_id);
        let next_priority = Self::FIRST_ACTIVATION_PRIORITY + self.known.len() as u32;
        let (key, activation_priority) = *self
            .known
            .entry(id)
            .or_insert_with_key(|id| (Box::leak(id.clone().into_boxed_str()), next_priority));
        let title = *self
            .titles
            .entry(panel.manifest.title.clone())
            .or_insert_with_key(|title| Box::leak(title.clone().into_boxed_str()));
        let icon = panel
            .manifest
            .icon
            .as_deref()
            .and_then(|name| {
                name.parse()
                    .map_err(|_| anyhow::anyhow!("panel `{key}` has an unknown icon `{name}`"))
                    .log_err()
            })
            .unwrap_or(IconName::Blocks);
        self.revision += 1;
        self.panels.insert(
            key,
            ContributedPanel {
                key,
                title,
                icon,
                activation_priority,
                revision: self.revision,
                panel,
            },
        );
    }

    fn unregister(&mut self, extension_id: &str, panel_id: &str) {
        self.panels
            .remove(panel_key(extension_id, panel_id).as_str());
    }
}

fn panel_key(extension_id: &str, panel_id: &str) -> String {
    format!("{extension_id}/{panel_id}")
}

struct PanelProxy;

impl ExtensionPanelProxy for PanelProxy {
    fn register_panel(&self, panel: extension::ExtensionPanel, cx: &mut App) {
        let registry = cx.global::<GlobalPanelRegistry>().0.clone();
        registry.update(cx, |registry, cx| {
            registry.register(panel);
            cx.notify();
        });
    }

    fn unregister_panel(&self, extension_id: &Arc<str>, panel_id: &Arc<str>, cx: &mut App) {
        let registry = cx.global::<GlobalPanelRegistry>().0.clone();
        registry.update(cx, |registry, cx| {
            registry.unregister(extension_id, panel_id);
            cx.notify();
        });
    }
}

/// What the user changed about the panels of extensions, by panel key.
#[derive(Clone, Debug, Default, PartialEq, RegisterSetting)]
struct ExtensionPanelsSettings(HashMap<String, PanelSettings>);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PanelSettings {
    button: Option<bool>,
}

impl ExtensionPanelsSettings {
    fn panel(key: &str, cx: &App) -> PanelSettings {
        Self::get_global(cx).0.get(key).copied().unwrap_or_default()
    }
}

impl Settings for ExtensionPanelsSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self(
            content
                .extension_panels
                .iter()
                .flatten()
                .map(|(key, panel)| {
                    let settings = PanelSettings {
                        button: panel.button,
                    };
                    (key.clone(), settings)
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests;
