use std::fs;

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "tombi";
const GITHUB_REPOSITORY: &str = "tombi-toml/tombi";
const DIRECTORY_PREFIX: &str = "tombi-";

struct TomlExtension {
    cached_binary_path: Option<String>,
}

impl TomlExtension {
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
        let (os, architecture) = zed::current_platform();
        let architecture = match architecture {
            zed::Architecture::Aarch64 => "aarch64",
            zed::Architecture::X8664 => "x86_64",
            zed::Architecture::X86 => return Err("Tombi has no 32-bit x86 build".into()),
        };
        let (target, extension, file_type) = match os {
            zed::Os::Mac => ("apple-darwin", "tar.gz", zed::DownloadedFileType::GzipTar),
            zed::Os::Linux => (
                "unknown-linux-musl",
                "tar.gz",
                zed::DownloadedFileType::GzipTar,
            ),
            zed::Os::Windows => ("pc-windows-msvc", "zip", zed::DownloadedFileType::Zip),
        };
        let archive_name = format!("tombi-cli-{version}-{architecture}-{target}");
        let asset_name = format!("{archive_name}.{extension}");
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| format!("no Tombi release asset named {asset_name}"))?;

        let directory = format!("{DIRECTORY_PREFIX}{version}");
        let binary_path = match os {
            zed::Os::Windows => format!("{directory}/tombi.exe"),
            _ => format!("{directory}/{archive_name}/tombi"),
        };
        if !is_file(&binary_path) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(&asset.download_url, &directory, file_type)
                .map_err(|error| format!("failed to download Tombi: {error}"))?;
            zed::make_file_executable(&binary_path)?;
            remove_other_versions(&directory);
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// A server that was downloaded before, for when the latest version cannot be looked up.
fn installed_binary_path() -> Option<String> {
    let directories = directory_names(".")
        .into_iter()
        .filter(|name| name.starts_with(DIRECTORY_PREFIX));
    for directory in directories {
        let nested = directory_names(&directory)
            .into_iter()
            .map(|name| format!("{directory}/{name}/tombi"));
        let found = std::iter::once(format!("{directory}/tombi.exe"))
            .chain(nested)
            .find(|path| is_file(path));
        if found.is_some() {
            return found;
        }
    }
    None
}

fn directory_names(path: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

fn remove_other_versions(current_directory: &str) {
    for name in directory_names(".") {
        if name.starts_with(DIRECTORY_PREFIX)
            && name != current_directory
            && let Err(error) = fs::remove_dir_all(&name)
        {
            eprintln!("failed to remove old Tombi {name}: {error}");
        }
    }
}

impl zed::Extension for TomlExtension {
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
        let binary = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary);
        let (path, arguments) = match binary {
            Some(binary) => (binary.path, binary.arguments),
            None => (None, None),
        };
        let command = match path.or_else(|| worktree.which(SERVER_NAME)) {
            Some(path) => path,
            None => self.downloaded_binary_path(language_server_id)?,
        };

        Ok(zed::Command {
            command,
            args: arguments.unwrap_or_else(|| vec!["lsp".into()]),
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

zed::register_extension!(TomlExtension);
