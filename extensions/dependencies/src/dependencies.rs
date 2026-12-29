use std::{env, fs};

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "dependencies";
const SERVER_DIRECTORY: &str = "server";
const MAIN_FILE: &str = "server.mjs";

/// The language server. It is part of the extension, so nothing has to be downloaded.
const SERVER_FILES: &[(&str, &str)] = &[
    ("json.mjs", include_str!("../server/json.mjs")),
    ("manifests.mjs", include_str!("../server/manifests.mjs")),
    ("registries.mjs", include_str!("../server/registries.mjs")),
    (MAIN_FILE, include_str!("../server/server.mjs")),
    ("toml.mjs", include_str!("../server/toml.mjs")),
    ("versions.mjs", include_str!("../server/versions.mjs")),
];

/// Makes Node.js use the proxy of the environment, which it otherwise ignores.
const USE_PROXY: &str = "NODE_USE_ENV_PROXY";

struct DependenciesExtension;

/// Writes the server to the directory of the extension, and returns the path of its main file.
fn write_server() -> Result<String> {
    let directory = env::current_dir()
        .map_err(|error| format!("failed to read extension work directory: {error}"))?
        .join(SERVER_DIRECTORY);
    fs::create_dir_all(&directory)
        .map_err(|error| format!("failed to create {}: {error}", directory.display()))?;
    for (name, content) in SERVER_FILES {
        let path = directory.join(name);
        if fs::read_to_string(&path).is_ok_and(|current| current == *content) {
            continue;
        }
        fs::write(&path, content)
            .map_err(|error| format!("failed to write {}: {error}", path.display()))?;
    }
    Ok(directory.join(MAIN_FILE).to_string_lossy().into_owned())
}

impl zed::Extension for DependenciesExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary);
        let (path, arguments) = match binary {
            Some(binary) => (binary.path, binary.arguments),
            None => (None, None),
        };
        if let Some(command) = path {
            return Ok(zed::Command {
                command,
                args: arguments.unwrap_or_default(),
                env: worktree.shell_env(),
            });
        }

        let mut environment = worktree.shell_env();
        environment.push((USE_PROXY.into(), "1".into()));
        Ok(zed::Command {
            command: zed::node_binary_path()?,
            args: vec![write_server()?],
            env: environment,
        })
    }
}

zed::register_extension!(DependenciesExtension);
