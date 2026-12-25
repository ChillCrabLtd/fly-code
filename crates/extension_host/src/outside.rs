//! Installs extensions that are not official: from an archive, a folder or an address.
//!
//! This takes two steps. The first one reads the extension without running anything of it, so
//! that the user can be told what it is. Only the second one installs it.

use anyhow::{Context as _, Result, anyhow, ensure};
use extension::{
    ExtensionManifest,
    extension_builder::{CompileExtensionOptions, ExtensionBuilder},
};
use fs::Fs;
use gpui::{AppContext as _, Context, Task};
use http_client::Url;
use release_channel::ReleaseChannel;
use sha2::{Digest as _, Sha256};
use std::{path::Path, path::PathBuf, sync::Arc};

use crate::{
    ExtensionSource, ExtensionStore, ProvidedLanguages,
    archive::MAX_ARCHIVE_BYTES,
    download::{Downloader, ensure_safe_address},
    package::Package,
    staging::{StagedExtension, remove_installed},
};

/// An extension that was read, but is not installed yet.
pub struct PreparedExtension {
    source: ExtensionSource,
    content: Content,
}

enum Content {
    Archive(StagedExtension),
    Folder(Package),
}

impl PreparedExtension {
    fn package(&self) -> &Package {
        match &self.content {
            Content::Archive(staged) => &staged.package,
            Content::Folder(package) => package,
        }
    }

    pub fn manifest(&self) -> &ExtensionManifest {
        &self.package().manifest
    }

    pub fn languages(&self) -> &ProvidedLanguages {
        &self.package().languages
    }

    pub fn source(&self) -> &ExtensionSource {
        &self.source
    }

    /// Whether installing it compiles it, which runs programs that come with it.
    pub fn is_built_here(&self) -> bool {
        matches!(self.content, Content::Folder(_))
    }
}

/// Checks an address that somebody typed.
pub fn parse_archive_address(address: &str) -> Result<Url> {
    let url = Url::parse(address.trim())
        .ok()
        .filter(|url| url.has_host())
        .context("This is not an address. It has to start with https://.")?;
    ensure_safe_address(&url)?;
    Ok(url)
}

impl ExtensionStore {
    /// Reads the extension in a folder or in an archive on this computer.
    pub fn prepare_extension_from_path(
        &self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<PreparedExtension>> {
        let fs = self.fs.clone();
        let staging_dir = self.staging_dir.clone();
        let release_channel = ReleaseChannel::global(cx);
        cx.background_spawn(async move {
            let metadata = fs
                .metadata(&path)
                .await?
                .with_context(|| format!("{} does not exist.", path.display()))?;
            if metadata.is_dir {
                let path = fs.canonicalize(&path).await?;
                let package = Package::load(&path, fs).await?;
                return Ok(PreparedExtension {
                    source: ExtensionSource::Folder { path },
                    content: Content::Folder(package),
                });
            }
            ensure!(
                metadata.len <= MAX_ARCHIVE_BYTES,
                "The file is larger than {} MB.",
                MAX_ARCHIVE_BYTES / 1024 / 1024
            );
            let archive = fs.load_bytes(&path).await?;
            let source = ExtensionSource::File {
                path,
                sha256: format!("{:x}", Sha256::digest(&archive)),
            };
            let staged = StagedExtension::unpack(&archive, &staging_dir, fs, release_channel);
            Ok(PreparedExtension {
                source,
                content: Content::Archive(staged.await?),
            })
        })
    }

    /// Downloads and reads the archive at an address.
    pub fn prepare_extension_from_address(
        &self,
        address: Url,
        cx: &mut Context<Self>,
    ) -> Task<Result<PreparedExtension>> {
        let fs = self.fs.clone();
        let staging_dir = self.staging_dir.clone();
        let release_channel = ReleaseChannel::global(cx);
        let downloader = Downloader {
            http_client: self.http_client.clone(),
            executor: cx.background_executor().clone(),
        };
        cx.background_spawn(async move {
            let archive = downloader.get(&address, MAX_ARCHIVE_BYTES).await?;
            let source = ExtensionSource::Address {
                address: address.to_string(),
                sha256: format!("{:x}", Sha256::digest(&archive)),
            };
            let staged = StagedExtension::unpack(&archive, &staging_dir, fs, release_channel);
            Ok(PreparedExtension {
                source,
                content: Content::Archive(staged.await?),
            })
        })
    }

    /// Reads an installed extension again from where it came from. Returns `None` if nothing
    /// has changed there.
    pub fn prepare_extension_update(
        &mut self,
        extension_id: &Arc<str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<PreparedExtension>>> {
        let source = self
            .extension_index
            .extensions
            .get(extension_id)
            .map(|extension| extension.source.clone());
        let preparation = match &source {
            Some(ExtensionSource::File { path, .. }) => {
                self.prepare_extension_from_path(path.clone(), cx)
            }
            Some(ExtensionSource::Address { address, .. }) => {
                match parse_archive_address(address) {
                    Ok(address) => self.prepare_extension_from_address(address, cx),
                    Err(error) => return Task::ready(Err(error)),
                }
            }
            _ => return Task::ready(Err(anyhow!("There is no place to update it from."))),
        };
        let extension_id = extension_id.clone();
        cx.background_spawn(async move {
            let prepared = preparation.await?;
            let id = &prepared.manifest().id;
            ensure!(
                *id == extension_id,
                "Another extension is there now, with the id {id}. Add it as a new one."
            );
            Ok((Some(prepared.source()) != source.as_ref()).then_some(prepared))
        })
    }

    /// Installs an extension that the user has agreed to, in place of any other one with its id.
    pub fn install_prepared_extension(
        &mut self,
        prepared: PreparedExtension,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let extension_id = prepared.manifest().id.clone();
        let PreparedExtension { source, content } = prepared;
        let installed_dir = self.installed_dir.clone();
        let work_dir = self.wasm_host.work_dir.clone();
        let fs = self.fs.clone();
        let builder = self.builder.clone();
        self.run_installation(
            extension_id.clone(),
            async move |_, cx| {
                cx.background_spawn(async move {
                    match content {
                        Content::Archive(staged) => {
                            staged.install(source, &installed_dir, &work_dir, fs).await
                        }
                        Content::Folder(_) => {
                            let ExtensionSource::Folder { path } = &source else {
                                return Err(anyhow!("The folder of the extension is not known."));
                            };
                            build_folder(&builder, path, &extension_id, fs.clone()).await?;
                            let extension_dir = installed_dir.join(extension_id.as_ref());
                            let work_dir = work_dir.join(extension_id.as_ref());
                            source
                                .remove_foreign_downloads(&extension_dir, &work_dir, fs.as_ref())
                                .await?;
                            remove_installed(&extension_dir, fs.as_ref()).await?;
                            fs.create_symlink(&extension_dir, path.clone()).await
                        }
                    }
                })
                .await
            },
            cx,
        )
    }

    /// Builds and installs the extension in a folder without asking.
    pub fn install_dev_extension(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let preparation = self.prepare_extension_from_path(path, cx);
        cx.spawn(async move |this, cx| {
            let prepared = preparation.await?;
            this.update(cx, |this, cx| this.install_prepared_extension(prepared, cx))?
                .await
        })
    }

    /// Builds an extension again that is used in its own folder.
    pub fn rebuild_dev_extension(
        &mut self,
        extension_id: Arc<str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let path = self.installed_dir.join(extension_id.as_ref());
        let builder = self.builder.clone();
        let fs = self.fs.clone();
        self.run_installation(
            extension_id.clone(),
            async move |_, cx| {
                cx.background_spawn(async move {
                    build_folder(&builder, &path, &extension_id, fs).await
                })
                .await
            },
            cx,
        )
    }
}

async fn build_folder(
    builder: &ExtensionBuilder,
    path: &Path,
    extension_id: &Arc<str>,
    fs: Arc<dyn Fs>,
) -> Result<()> {
    let mut package = Package::load(path, fs.clone()).await?;
    ensure!(
        package.manifest.id == *extension_id,
        "The id in extension.toml has changed to {}. Add the folder again.",
        package.manifest.id
    );
    builder
        .compile_extension(
            path,
            &mut package.manifest,
            CompileExtensionOptions::dev(),
            fs,
        )
        .await
        .map_err(|error| {
            let summary = summarize_build_error(&error);
            error.context(summary)
        })
}

/// Picks out of the output of the compilers what helps to understand the problem.
fn summarize_build_error(error: &anyhow::Error) -> String {
    let is_missing_program = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|cause| cause.kind() == std::io::ErrorKind::NotFound)
    });
    let output = format!("{error:#}");
    let first_error = output
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("error"));
    match first_error {
        Some(line) => format!("It could not be built: {line}"),
        None if is_missing_program => {
            "It could not be built, because Rust or another program that is needed for it is not \
             installed."
                .to_string()
        }
        None => format!("It could not be built: {}", error.root_cause()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_errors_are_summarized() {
        let output = "failed to build extension    Compiling a\nerror[E0425]: not found\n --> x";
        let error = anyhow!("{output}").context("compiling Rust extension");
        assert_eq!(
            summarize_build_error(&error),
            "It could not be built: error[E0425]: not found"
        );
        let missing = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::NotFound))
            .context("running `cargo`");
        assert!(summarize_build_error(&missing).contains("not installed"));
        let other = anyhow!("no space").context("compiling");
        assert!(summarize_build_error(&other).ends_with(": no space"));
    }

    #[test]
    fn test_typed_addresses() {
        assert!(parse_archive_address(" https://example.com/a.tar.gz\n").is_ok());
        for address in [
            "",
            "a.tar.gz",
            "example.com/a.tar.gz",
            "/tmp/a.tar.gz",
            "http://a.b/c",
        ] {
            assert!(parse_archive_address(address).is_err(), "{address:?}");
        }
    }
}
