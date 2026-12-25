//! Remembers where an installed extension comes from.

use anyhow::{Context as _, Result};
use fs::{Fs, RemoveOptions};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Lies in the folder of the extension, so that both are always replaced and removed together.
const SOURCE_FILE: &str = ".flycode-source.json";

/// Where an installed extension comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtensionSource {
    /// The server of the project, which also provides its updates.
    Official,
    /// An archive on this computer. The hash tells whether it has changed since.
    File { path: PathBuf, sha256: String },
    /// An archive on a server.
    Address { address: String, sha256: String },
    /// A folder that the extension is built and used in.
    Folder { path: PathBuf },
    /// It was installed before sources were remembered.
    #[default]
    Unknown,
}

impl ExtensionSource {
    /// Whether both are from the same place, whatever version was there.
    fn is_same_place(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Official, Self::Official) => true,
            (Self::File { path, .. }, Self::File { path: other, .. })
            | (Self::Folder { path }, Self::Folder { path: other }) => path == other,
            (Self::Address { address, .. }, Self::Address { address: other, .. }) => {
                address == other
            }
            _ => false,
        }
    }

    /// Removes the programs that another extension with the same id has downloaded. The one that
    /// is installed now would run them as its own.
    pub(crate) async fn remove_foreign_downloads(
        &self,
        extension_dir: &Path,
        work_dir: &Path,
        fs: &dyn Fs,
    ) -> Result<()> {
        if self.is_same_place(&Self::load(extension_dir, fs).await) {
            return Ok(());
        }
        let options = RemoveOptions {
            recursive: true,
            ignore_if_not_exists: true,
        };
        fs.remove_dir(work_dir, options)
            .await
            .with_context(|| format!("removing {work_dir:?}"))
    }

    /// Finds the source of the extension that is installed in the given folder.
    pub(crate) async fn load(extension_dir: &Path, fs: &dyn Fs) -> Self {
        if let Ok(path) = fs.read_link(extension_dir).await {
            return Self::Folder { path };
        }
        let Ok(content) = fs.load(&extension_dir.join(SOURCE_FILE)).await else {
            return Self::Unknown;
        };
        serde_json::from_str(&content).unwrap_or_default()
    }

    /// Stores the source in a folder that is about to be installed. This replaces what an
    /// archive may claim about itself.
    pub(crate) async fn save(&self, extension_dir: &Path, fs: &dyn Fs) -> Result<()> {
        let path = extension_dir.join(SOURCE_FILE);
        fs.write(&path, serde_json::to_string(self)?.as_bytes())
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_places() {
        let file = |path: &str, sha256: &str| ExtensionSource::File {
            path: path.into(),
            sha256: sha256.into(),
        };
        assert!(file("/a", "1").is_same_place(&file("/a", "2")));
        assert!(!file("/a", "1").is_same_place(&file("/b", "1")));
        assert!(ExtensionSource::Official.is_same_place(&ExtensionSource::Official));
        assert!(!ExtensionSource::Official.is_same_place(&file("/a", "1")));
        assert!(!ExtensionSource::Unknown.is_same_place(&ExtensionSource::Unknown));
    }
}
