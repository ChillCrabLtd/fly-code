use std::fs;

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "sqls";
const GITHUB_REPOSITORY: &str = "sqls-server/sqls";
const DIRECTORY_PREFIX: &str = "sqls-";

struct SqlExtension {
    cached_binary_path: Option<String>,
}

impl SqlExtension {
    fn downloaded_binary_path(&mut self, language_server_id: &LanguageServerId) -> Result<String> {
        if let Some(path) = &self.cached_binary_path
            && is_file(path)
        {
            return Ok(path.clone());
        }

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::CheckingForUpdate,
        );
        let release = zed::latest_github_release(
            GITHUB_REPOSITORY,
            zed::GithubReleaseOptions {
                require_assets: true,
                pre_release: false,
            },
        );
        let release = match release {
            Ok(release) => release,
            Err(error) => return installed_binary_path().ok_or(error),
        };
        let version = release.version.trim_start_matches('v');
        let (platform_name, executable_name) = match zed::current_platform().0 {
            zed::Os::Mac => ("darwin", "sqls"),
            zed::Os::Linux => ("linux", "sqls"),
            zed::Os::Windows => ("windows", "sqls.exe"),
        };
        let asset_name = format!("sqls-{platform_name}-{version}.zip");
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| format!("no sqls release asset named {asset_name}"))?;

        let directory = format!("{DIRECTORY_PREFIX}{version}");
        let binary_path = format!("{directory}/{executable_name}");
        if !is_file(&binary_path) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(
                &asset.download_url,
                &directory,
                zed::DownloadedFileType::Zip,
            )
            .map_err(|error| format!("failed to download sqls: {error}"))?;
            zed::make_file_executable(&binary_path)?;
            remove_other_versions(&directory);
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|stat| stat.is_file())
}

fn remove_other_versions(current_directory: &str) {
    let Ok(entries) = fs::read_dir(".") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(DIRECTORY_PREFIX) && name != current_directory {
            if let Err(error) = fs::remove_dir_all(entry.path()) {
                eprintln!("failed to remove the old server {name}: {error}");
            }
        }
    }
}

/// A server that was downloaded before, for when the latest version cannot be looked up.
fn installed_binary_path() -> Option<String> {
    fs::read_dir(".")
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter_map(|directory| {
            let _version = directory.strip_prefix(DIRECTORY_PREFIX)?;
            let executable_name = match zed::current_platform().0 {
                zed::Os::Windows => "sqls.exe",
                _ => SERVER_NAME,
            };
            Some(format!("{directory}/{executable_name}"))
        })
        .find(|path| fs::metadata(path).is_ok_and(|stat| stat.is_file()))
}

impl zed::Extension for SqlExtension {
    fn new() -> Self {
        Self {
            cached_binary_path: None,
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
            .unwrap_or_default();

        let command = match binary_settings
            .and_then(|binary| binary.path)
            .or_else(|| worktree.which(SERVER_NAME))
        {
            Some(path) => path,
            None => self.downloaded_binary_path(language_server_id)?,
        };

        Ok(zed::Command {
            command,
            args: arguments,
            env: worktree.shell_env(),
        })
    }

    fn language_server_initialization_options(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<zed::serde_json::Value>> {
        Ok(LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.initialization_options))
    }

    fn language_server_workspace_configuration(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<zed::serde_json::Value>> {
        Ok(LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.settings))
    }
}

zed::register_extension!(SqlExtension);
