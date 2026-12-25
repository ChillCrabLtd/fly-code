use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER_NAME: &str = "sourcekit-lsp";

struct SwiftExtension;

/// The SourceKit-LSP of the selected Swift toolchain on macOS, which is not on PATH.
fn toolchain_server(worktree: &zed::Worktree) -> Option<String> {
    let output = zed::process::Command::new("/usr/bin/xcrun")
        .arg("--find")
        .arg(SERVER_NAME)
        .envs(worktree.shell_env())
        .output()
        .ok()?;
    if output.status != Some(0) {
        return None;
    }
    let path = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!path.is_empty()).then_some(path)
}

impl zed::Extension for SwiftExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary_settings = LspSettings::for_worktree(SERVER_NAME, worktree)
            .ok()
            .and_then(|settings| settings.binary);
        let arguments = binary_settings
            .as_ref()
            .and_then(|binary| binary.arguments.clone())
            .unwrap_or_default();

        let (os, _) = zed::current_platform();
        let command = binary_settings
            .and_then(|binary| binary.path)
            .or_else(|| match os {
                zed::Os::Mac => toolchain_server(worktree),
                _ => None,
            })
            .or_else(|| worktree.which(SERVER_NAME))
            .ok_or_else(|| {
                "sourcekit-lsp was not found. It comes with the Swift toolchain: install it from \
                 https://www.swift.org/install and make sure that it is on your PATH."
                    .to_string()
            })?;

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

zed::register_extension!(SwiftExtension);
