use std::fs;

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "clangd";
const GITHUB_REPOSITORY: &str = "clangd/clangd";

struct CCppExtension {
    cached_binary_path: Option<String>,
}

impl CCppExtension {
    fn downloaded_binary_path(&mut self, language_server_id: &LanguageServerId) -> Result<String> {
        if let Some(path) = &self.cached_binary_path
            && fs::metadata(path).is_ok_and(|stat| stat.is_file())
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

        let (os, _architecture) = zed::current_platform();
        let platform_name = match os {
            zed::Os::Mac => "mac",
            zed::Os::Linux => "linux",
            zed::Os::Windows => "windows",
        };
        let asset_name = format!("clangd-{platform_name}-{}.zip", release.version);
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| format!("no clangd release asset named {asset_name}"))?;

        let version_directory = format!("clangd-{}", release.version);
        let executable_name = match os {
            zed::Os::Windows => "clangd.exe",
            _ => "clangd",
        };
        let binary_path = format!(
            "{version_directory}/clangd_{}/bin/{executable_name}",
            release.version
        );

        if !fs::metadata(&binary_path).is_ok_and(|stat| stat.is_file()) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(
                &asset.download_url,
                &version_directory,
                zed::DownloadedFileType::Zip,
            )
            .map_err(|error| format!("failed to download clangd: {error}"))?;
            zed::make_file_executable(&binary_path)?;
            remove_other_versions(&version_directory);
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

/// On macOS `/usr/bin/clangd` can be a shim that only offers to install the developer
/// tools, so a clangd on PATH is only used if it actually runs.
fn binary_runs(path: &str, worktree: &zed::Worktree) -> bool {
    zed::process::Command::new(path)
        .arg("--version")
        .envs(worktree.shell_env())
        .output()
        .is_ok_and(|output| output.status == Some(0))
}

fn remove_other_versions(current_version_directory: &str) {
    let Ok(entries) = fs::read_dir(".") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("clangd-") && name != current_version_directory {
            if let Err(error) = fs::remove_dir_all(entry.path()) {
                eprintln!("failed to remove old clangd {name}: {error}");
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
            let version = directory.strip_prefix("clangd-")?;
            let executable_name = match zed::current_platform().0 {
                zed::Os::Windows => "clangd.exe",
                _ => "clangd",
            };
            Some(format!(
                "{directory}/clangd_{version}/bin/{executable_name}"
            ))
        })
        .find(|path| fs::metadata(path).is_ok_and(|stat| stat.is_file()))
}

impl zed::Extension for CCppExtension {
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

        let command = match binary_settings.and_then(|binary| binary.path).or_else(|| {
            worktree
                .which(SERVER_NAME)
                .filter(|path| binary_runs(path, worktree))
        }) {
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

zed::register_extension!(CCppExtension);
