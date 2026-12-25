use std::{env, fs};

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "yaml-language-server";
const PACKAGE_NAME: &str = "yaml-language-server";
const SERVER_PATH: &str = "node_modules/yaml-language-server/bin/yaml-language-server";
const BINARY_NAME: &str = "yaml-language-server";

struct YamlExtension {
    did_find_server: bool,
}

impl YamlExtension {
    fn server_exists() -> bool {
        fs::metadata(SERVER_PATH).is_ok_and(|stat| stat.is_file())
    }

    fn server_script_path(&mut self, language_server_id: &LanguageServerId) -> Result<String> {
        let server_exists = Self::server_exists();
        if self.did_find_server && server_exists {
            return Ok(SERVER_PATH.to_string());
        }

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::CheckingForUpdate,
        );
        let version = match zed::npm_package_latest_version(PACKAGE_NAME) {
            Ok(version) => version,
            Err(_) if server_exists => return Ok(SERVER_PATH.to_string()),
            Err(error) => return Err(error),
        };

        if !server_exists
            || zed::npm_package_installed_version(PACKAGE_NAME)?.as_ref() != Some(&version)
        {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            if let Err(error) = zed::npm_install_package(PACKAGE_NAME, &version) {
                if !Self::server_exists() {
                    return Err(error);
                }
            }
            if !Self::server_exists() {
                return Err(format!(
                    "installed package '{PACKAGE_NAME}' did not contain expected path '{SERVER_PATH}'"
                ));
            }
        }

        self.did_find_server = true;
        Ok(SERVER_PATH.to_string())
    }
}

impl zed::Extension for YamlExtension {
    fn new() -> Self {
        Self {
            did_find_server: false,
        }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary_settings = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary);
        let arguments = binary_settings
            .as_ref()
            .and_then(|binary| binary.arguments.clone())
            .unwrap_or_else(|| vec!["--stdio".to_string()]);

        if let Some(path) = binary_settings
            .and_then(|binary| binary.path)
            .or_else(|| worktree.which(BINARY_NAME))
        {
            return Ok(zed::Command {
                command: path,
                args: arguments,
                env: worktree.shell_env(),
            });
        }

        let server_path = self.server_script_path(language_server_id)?;
        let server_path = env::current_dir()
            .map_err(|error| format!("failed to read extension work directory: {error}"))?
            .join(server_path)
            .to_string_lossy()
            .to_string();

        let mut node_arguments = vec![server_path];
        node_arguments.extend(arguments);
        Ok(zed::Command {
            command: zed::node_binary_path()?,
            args: node_arguments,
            env: Default::default(),
        })
    }

    fn language_server_initialization_options(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<zed::serde_json::Value>> {
        let user_options = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.initialization_options);
        Ok(user_options)
    }

    fn language_server_workspace_configuration(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<zed::serde_json::Value>> {
        let user_settings = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.settings);
        Ok(user_settings.or(Some(zed::serde_json::json!({"yaml": {"keyOrdering": false}, "redhat": {"telemetry": {"enabled": false}}}))))
    }
}

zed::register_extension!(YamlExtension);
