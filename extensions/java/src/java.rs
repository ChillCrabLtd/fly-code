use std::{
    env, fs,
    hash::{DefaultHasher, Hash as _, Hasher as _},
};

use zed_extension_api::{
    self as zed, LanguageServerId, Result,
    http_client::{HttpMethod, HttpRequest},
    settings::LspSettings,
};

const SERVER_NAME: &str = "jdtls";
const DOWNLOAD_URL: &str = "https://download.eclipse.org/jdtls/snapshots";
const DIRECTORY_PREFIX: &str = "jdtls-";
const LAUNCHER_PREFIX: &str = "org.eclipse.equinox.launcher_";

struct JavaExtension {
    cached_directory: Option<String>,
}

impl JavaExtension {
    /// The directory of the downloaded server, relative to the working directory.
    fn server_directory(&mut self, language_server_id: &LanguageServerId) -> Result<String> {
        if let Some(directory) = &self.cached_directory
            && launcher_path(directory).is_some()
        {
            return Ok(directory.clone());
        }

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::CheckingForUpdate,
        );
        let archive = match latest_archive_name() {
            Ok(archive) => archive,
            Err(error) => {
                let directory = installed_directory().ok_or(error)?;
                self.cached_directory = Some(directory.clone());
                return Ok(directory);
            }
        };
        let version = archive
            .trim_start_matches("jdt-language-server-")
            .trim_end_matches(".tar.gz");
        let directory = format!("{DIRECTORY_PREFIX}{version}");
        if launcher_path(&directory).is_none() {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(
                &format!("{DOWNLOAD_URL}/{archive}"),
                &directory,
                zed::DownloadedFileType::GzipTar,
            )
            .map_err(|error| format!("failed to download jdtls: {error}"))?;
            remove_other_versions(&directory);
        }

        self.cached_directory = Some(directory.clone());
        Ok(directory)
    }
}

/// The name of the latest archive, such as `jdt-language-server-1.0.0-202601010000.tar.gz`.
fn latest_archive_name() -> Result<String> {
    let response = HttpRequest::builder()
        .method(HttpMethod::Get)
        .url(format!("{DOWNLOAD_URL}/latest.txt"))
        .build()?
        .fetch()?;
    let name = String::from_utf8_lossy(&response.body).trim().to_string();
    if name.starts_with("jdt-language-server-")
        && name.ends_with(".tar.gz")
        && !name.contains(['/', '\\'])
    {
        Ok(name)
    } else {
        Err("the latest version of jdtls could not be determined".to_string())
    }
}

/// A server that was downloaded before, for when the latest version cannot be looked up.
fn installed_directory() -> Option<String> {
    fs::read_dir(".")
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .find(|name| name.starts_with(DIRECTORY_PREFIX) && launcher_path(name).is_some())
}

/// The program that starts the server. Its name contains a version.
fn launcher_path(directory: &str) -> Option<String> {
    let plugins = format!("{directory}/plugins");
    fs::read_dir(&plugins)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .find(|name| name.starts_with(LAUNCHER_PREFIX) && name.ends_with(".jar"))
        .map(|name| format!("{plugins}/{name}"))
}

/// The Java runtime of `JAVA_HOME` or else on PATH. On macOS, `/usr/bin/java` exists even
/// without a runtime, so it is only used if it actually runs.
fn java_path(worktree: &zed::Worktree) -> Result<String> {
    let shell_env = worktree.shell_env();
    let executable_name = match zed::current_platform().0 {
        zed::Os::Windows => "java.exe",
        _ => "java",
    };
    shell_env
        .iter()
        .find(|(name, _)| name == "JAVA_HOME")
        .map(|(_, home)| format!("{home}/bin/{executable_name}"))
        .into_iter()
        .chain(worktree.which("java"))
        .find(|path| {
            zed::process::Command::new(path)
                .arg("-version")
                .envs(shell_env.clone())
                .output()
                .is_ok_and(|output| output.status == Some(0))
        })
        .ok_or_else(|| {
            "No Java runtime was found. The Java language server needs a JDK, version 21 or \
             later: install one and set JAVA_HOME or add it to your PATH."
                .to_string()
        })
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

impl zed::Extension for JavaExtension {
    fn new() -> Self {
        Self {
            cached_directory: None,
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
        let extra_arguments = binary_settings
            .as_ref()
            .and_then(|binary| binary.arguments.clone())
            .unwrap_or_default();

        if let Some(path) = binary_settings
            .and_then(|binary| binary.path)
            .or_else(|| worktree.which(SERVER_NAME))
        {
            return Ok(zed::Command {
                command: path,
                args: extra_arguments,
                env: worktree.shell_env(),
            });
        }

        let java = java_path(worktree)?;
        let directory = self.server_directory(language_server_id)?;
        let launcher = launcher_path(&directory)
            .ok_or_else(|| "the jdtls download does not contain its launcher".to_string())?;
        let configuration = match zed::current_platform() {
            (zed::Os::Mac, zed::Architecture::Aarch64) => "config_mac_arm",
            (zed::Os::Mac, _) => "config_mac",
            (zed::Os::Linux, zed::Architecture::Aarch64) => "config_linux_arm",
            (zed::Os::Linux, _) => "config_linux",
            (zed::Os::Windows, _) => "config_win",
        };
        let mut hasher = DefaultHasher::new();
        worktree.root_path().hash(&mut hasher);
        let project = hasher.finish();

        let working_directory = env::current_dir()
            .map_err(|error| format!("failed to read extension work directory: {error}"))?;
        let absolute = |path: String| working_directory.join(path).to_string_lossy().to_string();

        let mut arguments = [
            "-Declipse.application=org.eclipse.jdt.ls.core.id1",
            "-Dosgi.bundles.defaultStartLevel=4",
            "-Declipse.product=org.eclipse.jdt.ls.core.product",
            "-Dosgi.checkConfiguration=true",
            "-Dosgi.configuration.cascaded=true",
            "-Xms256m",
            "-Xmx2G",
            "--add-modules=ALL-SYSTEM",
            "--add-opens",
            "java.base/java.util=ALL-UNNAMED",
            "--add-opens",
            "java.base/java.lang=ALL-UNNAMED",
        ]
        .map(str::to_string)
        .to_vec();
        arguments.extend([
            format!(
                "-Dosgi.sharedConfiguration.area={}",
                absolute(format!("{directory}/{configuration}"))
            ),
            "-Dosgi.sharedConfiguration.area.readOnly=true".to_string(),
            "-jar".to_string(),
            absolute(launcher),
            "-configuration".to_string(),
            absolute(format!("configurations/{project:016x}")),
            "-data".to_string(),
            absolute(format!("workspaces/{project:016x}")),
        ]);
        arguments.extend(extra_arguments);

        Ok(zed::Command {
            command: java,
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

zed::register_extension!(JavaExtension);
