//! Prepares extensions in a separate folder, so that nothing incomplete is ever installed.

use anyhow::{Context as _, Result};
use fs::{Fs, RemoveOptions, RenameOptions};
use release_channel::ReleaseChannel;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;

use crate::{ExtensionSource, archive, package::Package};

/// An extension that was unpacked and checked. It is removed unless it is installed.
pub(crate) struct StagedExtension {
    pub package: Package,
    /// The folder of the extension, inside of `_directory`.
    root: PathBuf,
    _directory: TempDir,
}

impl StagedExtension {
    pub async fn unpack(
        archive: &[u8],
        staging_dir: &Path,
        fs: Arc<dyn Fs>,
        release_channel: ReleaseChannel,
    ) -> Result<Self> {
        fs.create_dir(staging_dir)
            .await
            .context("The folder for extensions cannot be used.")?;
        let directory = tempfile::tempdir_in(staging_dir)
            .context("The folder for extensions cannot be used.")?;
        let root = archive::unpack(archive, directory.path()).await?;
        let package = Package::load_built(&root, fs, release_channel).await?;
        Ok(Self {
            package,
            root,
            _directory: directory,
        })
    }

    /// Moves the extension to where it is loaded from, in place of any other one with its id.
    pub async fn install(
        self,
        source: ExtensionSource,
        installed_dir: &Path,
        work_dir: &Path,
        fs: Arc<dyn Fs>,
    ) -> Result<()> {
        source.save(&self.root, fs.as_ref()).await?;
        let id = self.package.manifest.id.as_ref();
        let extension_dir = installed_dir.join(id);
        source
            .remove_foreign_downloads(&extension_dir, &work_dir.join(id), fs.as_ref())
            .await?;
        remove_installed(&extension_dir, fs.as_ref()).await?;
        fs.rename(
            &self.root,
            &extension_dir,
            RenameOptions {
                overwrite: true,
                ignore_if_exists: true,
                create_parents: true,
            },
        )
        .await
        .context("The extension could not be moved to its place.")
    }
}

/// Removes an installed extension. Of an extension that is used in its own folder, only the
/// link to that folder is removed.
pub(crate) async fn remove_installed(extension_dir: &Path, fs: &dyn Fs) -> Result<()> {
    let is_link = fs
        .metadata(extension_dir)
        .await?
        .is_some_and(|metadata| metadata.is_symlink);
    if is_link {
        let options = RemoveOptions {
            recursive: false,
            ignore_if_not_exists: true,
        };
        fs.remove_file(extension_dir, options).await
    } else {
        let options = RemoveOptions {
            recursive: true,
            ignore_if_not_exists: true,
        };
        fs.remove_dir(extension_dir, options).await
    }
    .with_context(|| format!("removing {extension_dir:?}"))
}
