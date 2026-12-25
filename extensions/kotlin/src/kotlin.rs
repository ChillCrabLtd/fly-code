use std::fs;

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "kotlin-lsp";
const GITHUB_REPOSITORY: &str = "Kotlin/kotlin-lsp";
const DOWNLOAD_URL: &str = "https://download.jetbrains.com/language-server/kotlin-server";
const DIRECTORY_PREFIX: &str = "kotlin-lsp-";

struct KotlinExtension {
    cached_binary_path: Option<String>,
}

impl KotlinExtension {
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
                require_assets: false,
                pre_release: false,
            },
        );
        let release = match release {
            Ok(release) => release,
            Err(error) => return installed_binary_path().ok_or(error),
        };
        let version = release
            .version
            .rsplit_once("/v")
            .map_or(release.version.as_str(), |(_, version)| version);

        let (os, architecture) = zed::current_platform();
        let architecture_suffix = match architecture {
            zed::Architecture::Aarch64 => "-aarch64",
            zed::Architecture::X8664 => "",
            zed::Architecture::X86 => {
                return Err("Kotlin LSP does not support 32-bit systems".to_string());
            }
        };
        let (extension, file_type) = match os {
            zed::Os::Mac => ("sit", zed::DownloadedFileType::Zip),
            zed::Os::Linux => ("tar.gz", zed::DownloadedFileType::GzipTar),
            zed::Os::Windows => ("win.zip", zed::DownloadedFileType::Zip),
        };
        let url = format!(
            "{DOWNLOAD_URL}/{version}/kotlin-server-{version}{architecture_suffix}.{extension}"
        );

        let directory = format!("{DIRECTORY_PREFIX}{version}");
        let binary_path = binary_path_in(&directory);
        if !is_file(&binary_path) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(&url, &directory, file_type)
                .map_err(|error| format!("failed to download Kotlin LSP: {error}"))?;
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

/// Where the server is in the directory of a download. Only the Windows archive has no folder
/// around its content.
fn binary_path_in(directory: &str) -> String {
    match zed::current_platform().0 {
        zed::Os::Windows => format!("{directory}/bin/intellij-server.exe"),
        _ => {
            let version = directory.trim_start_matches(DIRECTORY_PREFIX);
            format!("{directory}/kotlin-server-{version}/bin/intellij-server")
        }
    }
}

/// A server that was downloaded before, for when the latest version cannot be looked up.
fn installed_binary_path() -> Option<String> {
    fs::read_dir(".")
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(DIRECTORY_PREFIX))
        .map(|directory| binary_path_in(&directory))
        .find(|path| is_file(path))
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

impl zed::Extension for KotlinExtension {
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
            .unwrap_or_else(|| vec!["--stdio".to_string()]);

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

zed::register_extension!(KotlinExtension);
