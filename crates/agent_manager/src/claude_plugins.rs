//! Finds the skills directories of the plugins that are switched on in Claude Code.

use crate::{Scope, skills::Roots};
use collections::HashMap;
use fs::Fs;
use serde::{Deserialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// A plugin with skills. Claude puts its name before the names of its skills.
pub struct Plugin {
    pub scope: Scope,
    pub name: String,
    /// The name together with the marketplace, as in `name@marketplace`.
    pub id: String,
    pub skills: PathBuf,
}

#[derive(Default, Deserialize)]
struct Installed {
    #[serde(default)]
    plugins: HashMap<String, Vec<Installation>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    install_path: PathBuf,
    /// The only project that the plugin is for.
    project_path: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    enabled_plugins: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Manifest {
    name: String,
}

pub async fn find(fs: &dyn Fs, roots: &Roots) -> Vec<Plugin> {
    let Some(home) = &roots.home else {
        return Vec::new();
    };
    let claude = home.join(".claude");
    let Some(installed) =
        load::<Installed>(fs, &claude.join("plugins/installed_plugins.json")).await
    else {
        return Vec::new();
    };
    let project_settings = roots.project.iter().flat_map(|root| {
        ["settings.json", "settings.local.json"].map(|name| root.join(".claude").join(name))
    });
    let mut enabled = HashMap::default();
    for path in std::iter::once(claude.join("settings.json")).chain(project_settings) {
        let settings = load::<Settings>(fs, &path).await.unwrap_or_default();
        enabled.extend(settings.enabled_plugins);
    }

    let mut plugins = Vec::new();
    for (id, installations) in installed.plugins {
        if enabled.get(&id).and_then(serde_json::Value::as_bool) != Some(true) {
            continue;
        }
        let installation = installations.into_iter().find(|installation| {
            installation
                .project_path
                .as_ref()
                .is_none_or(|path| roots.project.contains(path))
        });
        let Some(installation) = installation else {
            continue;
        };
        let skills = installation.install_path.join("skills");
        if !fs.is_dir(&skills).await {
            continue;
        }
        let manifest = installation.install_path.join(".claude-plugin/plugin.json");
        let name = match load::<Manifest>(fs, &manifest).await {
            Some(manifest) => manifest.name,
            None => id.split('@').next().unwrap_or_default().to_string(),
        };
        plugins.push(Plugin {
            scope: match installation.project_path {
                Some(_) => Scope::Project,
                None => Scope::Global,
            },
            name,
            id,
            skills,
        });
    }
    plugins.sort_by(|a, b| a.id.cmp(&b.id));
    plugins
}

async fn load<T: DeserializeOwned>(fs: &dyn Fs, path: &Path) -> Option<T> {
    if !fs.is_file(path).await {
        return None;
    }
    serde_json::from_str(&fs.load(path).await.ok()?).ok()
}
