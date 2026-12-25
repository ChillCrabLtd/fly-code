use std::fs;

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "rust-analyzer";
const GITHUB_REPOSITORY: &str = "rust-lang/rust-analyzer";

struct RustExtension {
    cached_binary_path: Option<String>,
}

impl RustExtension {
    fn binary_path_from_settings(worktree: &zed::Worktree) -> Option<String> {
        LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary)
            .and_then(|binary| binary.path)
    }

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

        let (os, architecture) = zed::current_platform();
        let architecture_name = match architecture {
            zed::Architecture::Aarch64 => "aarch64",
            zed::Architecture::X8664 => "x86_64",
            zed::Architecture::X86 => return Err("rust-analyzer has no 32-bit x86 build".into()),
        };
        let (target, file_type, executable_name) = match os {
            zed::Os::Mac => ("apple-darwin", zed::DownloadedFileType::Gzip, SERVER_NAME),
            zed::Os::Linux => (
                "unknown-linux-gnu",
                zed::DownloadedFileType::Gzip,
                SERVER_NAME,
            ),
            zed::Os::Windows => (
                "pc-windows-msvc",
                zed::DownloadedFileType::Zip,
                "rust-analyzer.exe",
            ),
        };
        let extension = match file_type {
            zed::DownloadedFileType::Zip => "zip",
            _ => "gz",
        };
        let asset_name = format!("{SERVER_NAME}-{architecture_name}-{target}.{extension}");
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| format!("no rust-analyzer release asset named {asset_name}"))?;

        let version_directory = format!("{SERVER_NAME}-{}", release.version);
        let binary_path = match file_type {
            zed::DownloadedFileType::Zip => format!("{version_directory}/{executable_name}"),
            _ => format!("{version_directory}/{SERVER_NAME}"),
        };

        if !fs::metadata(&binary_path).is_ok_and(|stat| stat.is_file()) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            let download_target = match file_type {
                zed::DownloadedFileType::Zip => version_directory.clone(),
                _ => {
                    fs::create_dir_all(&version_directory).map_err(|error| {
                        format!("failed to create {version_directory}: {error}")
                    })?;
                    binary_path.clone()
                }
            };
            zed::download_file(&asset.download_url, &download_target, file_type)
                .map_err(|error| format!("failed to download rust-analyzer: {error}"))?;
            zed::make_file_executable(&binary_path)?;

            remove_other_versions(&version_directory);
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

const CHECK_IN_DIRECTORY_SCRIPT: &str = r#"cd "$1" && exec "$2" --version"#;

/// The host runs commands in its own working directory, but rustup picks the toolchain from the
/// directory a proxy runs in, so the check has to run in the project like the server will.
fn binary_runs(path: &str, worktree: &zed::Worktree) -> bool {
    let (os, _) = zed::current_platform();
    let command = if os == zed::Os::Windows {
        zed::process::Command::new(path).arg("--version")
    } else {
        zed::process::Command::new("/bin/sh").args([
            "-c",
            CHECK_IN_DIRECTORY_SCRIPT,
            "rust-analyzer-check",
            &worktree.root_path(),
            path,
        ])
    };
    command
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
        if name.starts_with(SERVER_NAME) && name != current_version_directory {
            if let Err(error) = fs::remove_dir_all(entry.path()) {
                eprintln!("failed to remove old rust-analyzer {name}: {error}");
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
            let _version = directory.strip_prefix("rust-analyzer-")?;
            let executable_name = match zed::current_platform().0 {
                zed::Os::Windows => "rust-analyzer.exe",
                _ => SERVER_NAME,
            };
            Some(format!("{directory}/{executable_name}"))
        })
        .find(|path| fs::metadata(path).is_ok_and(|stat| stat.is_file()))
}

impl zed::Extension for RustExtension {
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
        let arguments = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary)
            .and_then(|binary| binary.arguments)
            .unwrap_or_default();

        let command = match Self::binary_path_from_settings(worktree).or_else(|| {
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

zed::register_extension!(RustExtension);
