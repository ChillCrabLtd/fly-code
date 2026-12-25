//! The official extensions, as the server of the project lists them.

use anyhow::{Context as _, Result, bail, ensure};
use collections::HashSet;
use fs::Fs;
use gpui::SharedString;
use http_client::Url;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    download::{Download, Downloader, ensure_safe_address},
    package::is_valid_extension_id,
};

/// Where the catalog is. Everything it refers to is below this address.
const SERVER_ADDRESS: &str = "https://flycode.chillcrab.com/api/v1/";
/// Replaces [`SERVER_ADDRESS`] to test another server.
const SERVER_ADDRESS_VARIABLE: &str = "FLYCODE_EXTENSION_SERVER";
const CATALOG_FILE: &str = "extensions.json";
/// The only format of the catalog that this version of Fly Code can read.
const FORMAT: u64 = 1;

const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ICON_BYTES: u64 = 64 * 1024;

/// How often the catalog is looked at without a reason.
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub extensions: Vec<CatalogExtension>,
}

/// An official extension.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogExtension {
    pub id: Arc<str>,
    pub name: SharedString,
    pub description: SharedString,
    pub languages: Vec<SharedString>,
    /// Suffixes of file names, without a leading dot.
    pub suffixes: Vec<SharedString>,
    pub icon: Option<String>,
    pub versions: Vec<CatalogVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogVersion {
    pub version: Version,
    /// The oldest version of Fly Code that this version of the extension works with.
    pub min_app_version: Version,
    pub archive: String,
    pub size: u64,
    pub sha256: String,
}

impl Catalog {
    /// Reads the catalog. An entry that cannot be read is left out, so that one mistake on the
    /// server does not take all the other extensions away.
    pub fn parse(content: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Header {
            format: u64,
        }
        #[derive(Deserialize)]
        struct Entries {
            extensions: Vec<serde_json::Value>,
        }
        let header = serde_json::from_slice::<Header>(content)
            .context("The server sent something that is not a catalog.")?;
        ensure!(
            header.format == FORMAT,
            "This version of Fly Code is too old for the list of extensions. Update Fly Code to \
             install or update languages."
        );
        let entries = serde_json::from_slice::<Entries>(content)
            .context("The server sent a damaged catalog.")?;
        let mut seen = HashSet::default();
        let mut extensions = Vec::with_capacity(entries.extensions.len());
        for entry in entries.extensions {
            match CatalogExtension::parse(entry) {
                Ok(extension) => {
                    if is_valid_extension_id(&extension.id) && seen.insert(extension.id.clone()) {
                        extensions.push(extension);
                    }
                }
                Err(error) => log::warn!("left out an extension of the catalog: {error:#}"),
            }
        }
        Ok(Self { extensions })
    }

    pub fn extension(&self, id: &str) -> Option<&CatalogExtension> {
        self.extensions
            .iter()
            .find(|extension| extension.id.as_ref() == id)
    }

    /// Finds the extension for a file by the longest suffix of its name that one has.
    pub fn extension_for_file_name(&self, file_name: &str) -> Option<&CatalogExtension> {
        std::iter::successors(Some(file_name), |suffix| {
            suffix.split_once('.').map(|(_, rest)| rest)
        })
        .find_map(|suffix| {
            self.extensions.iter().find(|extension| {
                extension
                    .suffixes
                    .iter()
                    .any(|candidate| candidate.as_ref() == suffix)
            })
        })
    }
}

impl CatalogExtension {
    /// Reads an entry of the catalog without the versions that cannot be read. Fails if none of
    /// its versions can.
    fn parse(mut entry: serde_json::Value) -> Result<Self> {
        let versions = entry
            .get_mut("versions")
            .and_then(|versions| versions.as_array_mut())
            .context("it has no list of versions")?;
        let listed = versions.len();
        versions.retain(|version| {
            CatalogVersion::deserialize(version)
                .inspect_err(|error| log::warn!("left out a version in the catalog: {error}"))
                .is_ok()
        });
        ensure!(
            listed == 0 || !versions.is_empty(),
            "none of its versions can be read"
        );
        Ok(serde_json::from_value(entry)?)
    }

    /// The newest version that works with the given version of Fly Code.
    pub fn newest_version(&self, app_version: &Version) -> Option<&CatalogVersion> {
        self.versions
            .iter()
            .filter(|entry| entry.min_app_version.cmp_precedence(app_version).is_le())
            .max_by(|a, b| a.version.cmp_precedence(&b.version))
    }
}

/// The server that the catalog and the archives come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Server {
    address: Url,
}

impl Server {
    pub fn from_environment() -> Result<Self> {
        match std::env::var(SERVER_ADDRESS_VARIABLE) {
            Ok(address) if !address.is_empty() => Self::new(&address)
                .with_context(|| format!("{SERVER_ADDRESS_VARIABLE} cannot be used.")),
            _ => Self::new(SERVER_ADDRESS),
        }
    }

    fn new(address: &str) -> Result<Self> {
        let mut address = Url::parse(address)?;
        ensure_safe_address(&address)?;
        address.set_query(None);
        address.set_fragment(None);
        if !address.path().ends_with('/') {
            address.set_path(&format!("{}/", address.path()));
        }
        Ok(Self { address })
    }

    /// The address of a file that the catalog names. It has to be on this server.
    pub fn resolve(&self, path: &str) -> Result<Url> {
        let url = self.address.join(path)?;
        ensure!(
            url.as_str().starts_with(self.address.as_str()),
            "The catalog refers to another server."
        );
        Ok(url)
    }
}

/// The last good catalog, as it is kept on the disk.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredCatalog {
    /// The server that it is from. The catalog of another one is not used.
    address: String,
    etag: Option<String>,
    /// In seconds since 1970.
    checked_at: u64,
    pub catalog: Arc<Catalog>,
}

impl StoredCatalog {
    pub async fn load(directory: &Path, server: &Server, fs: &dyn Fs) -> Option<Self> {
        let content = fs.load(&directory.join(CATALOG_FILE)).await.ok()?;
        let stored = serde_json::from_str::<Self>(&content).ok()?;
        (stored.address == server.address.as_str()).then_some(stored)
    }

    async fn save(&self, directory: &Path, fs: &dyn Fs) -> Result<()> {
        fs.create_dir(directory).await?;
        fs.atomic_write(directory.join(CATALOG_FILE), serde_json::to_string(self)?)
            .await
    }

    pub fn is_older_than(&self, age: Duration) -> bool {
        let checked_at = UNIX_EPOCH + Duration::from_secs(self.checked_at);
        SystemTime::now()
            .duration_since(checked_at)
            .map_or(true, |elapsed| elapsed >= age)
    }

    pub fn is_due(&self) -> bool {
        self.is_older_than(CHECK_INTERVAL)
    }

    /// Asks the server for a newer catalog and stores the answer.
    pub async fn refresh(
        previous: Option<Self>,
        directory: &Path,
        server: &Server,
        downloader: &Downloader,
        fs: &dyn Fs,
    ) -> Result<Self> {
        let etag = previous.as_ref().and_then(|stored| stored.etag.clone());
        let download = downloader
            .get_if_changed(
                &server.resolve(CATALOG_FILE)?,
                MAX_CATALOG_BYTES,
                etag.as_deref(),
            )
            .await?;
        let checked_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let stored = match (download, previous) {
            (Download::NotModified, Some(previous)) => Self {
                checked_at,
                ..previous
            },
            (Download::NotModified, None) => bail!("The server sent an unexpected answer."),
            (Download::File { content, etag }, _) => Self {
                address: server.address.to_string(),
                etag,
                checked_at,
                catalog: Arc::new(Catalog::parse(&content)?),
            },
        };
        stored.save(directory, fs).await?;
        Ok(stored)
    }
}

/// Where the icon of an extension is kept. A new version may have a new icon.
pub(crate) fn icon_path(directory: &Path, extension: &CatalogExtension) -> Option<PathBuf> {
    extension.icon.as_ref()?;
    let version = &extension.versions.first()?.version;
    Some(directory.join(format!("icons/{}-{version}.svg", extension.id)))
}

/// Downloads the icons that are not on the disk yet. An extension without its icon is fine, so
/// this does not fail.
pub(crate) async fn download_icons(
    catalog: &Catalog,
    directory: &Path,
    server: &Server,
    downloader: &Downloader,
    fs: &dyn Fs,
) {
    for extension in &catalog.extensions {
        let (Some(path), Some(icon)) = (icon_path(directory, extension), &extension.icon) else {
            continue;
        };
        if fs.is_file(&path).await {
            continue;
        }
        let download = async {
            let content = downloader
                .get(&server.resolve(icon)?, MAX_ICON_BYTES)
                .await?;
            ensure!(
                std::str::from_utf8(&content).is_ok_and(|content| content.contains("<svg")),
                "it is not an SVG file"
            );
            fs.create_dir(&directory.join("icons")).await?;
            fs.write(&path, &content).await
        };
        if let Err(error) = download.await {
            log::warn!("could not load the icon of {}: {error:#}", extension.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog(extensions: serde_json::Value) -> Catalog {
        Catalog::parse(
            json!({ "format": 1, "extensions": extensions })
                .to_string()
                .as_bytes(),
        )
        .unwrap()
    }

    fn extension(id: &str, suffixes: &[&str], versions: &[(&str, &str)]) -> serde_json::Value {
        json!({
            "id": id,
            "name": id,
            "description": "A language",
            "languages": [id],
            "suffixes": suffixes,
            "icon": null,
            "versions": versions.iter().map(|(version, min_app_version)| json!({
                "version": version,
                "min_app_version": min_app_version,
                "archive": format!("archives/{id}/{id}-{version}.tar.gz"),
                "size": 1,
                "sha256": "0".repeat(64),
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn test_other_formats_are_refused() {
        let error = Catalog::parse(br#"{ "format": 2, "languages": {} }"#).unwrap_err();
        assert!(error.to_string().contains("too old"), "{error}");
        assert!(Catalog::parse(b"<!doctype html>").is_err());
        assert!(Catalog::parse(br#"{ "format": 1 }"#).is_err());
    }

    #[test]
    fn test_extensions_with_unusable_ids_are_left_out() {
        let catalog = catalog(json!([
            extension("../swift", &[], &[]),
            extension("swift", &[], &[]),
            extension("swift", &["swift"], &[]),
        ]));
        assert_eq!(catalog.extensions.len(), 1);
        assert!(catalog.extensions[0].suffixes.is_empty());
    }

    #[test]
    fn test_damaged_entries_do_not_affect_the_others() {
        let mut nameless = extension("kotlin", &["kt"], &[("0.1.0", "0.1.0")]);
        nameless.as_object_mut().unwrap().remove("name");
        let mut with_new_field = extension("go", &["go"], &[("0.1.0", "0.1.0")]);
        with_new_field["added_later"] = json!({ "a": 1 });

        let catalog = catalog(json!([
            extension("swift", &["swift"], &[("0.2", "0.1.0"), ("0.1.0", "0.1.0")]),
            extension("java", &["java"], &[("latest", "0.1.0")]),
            nameless,
            "rust",
            with_new_field,
        ]));

        let ids = catalog
            .extensions
            .iter()
            .map(|extension| extension.id.as_ref());
        assert_eq!(ids.collect::<Vec<_>>(), ["swift", "go"]);
        let versions = &catalog.extension("swift").unwrap().versions;
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version, Version::new(0, 1, 0));
    }

    #[test]
    fn test_newest_version_fits_the_app() {
        let catalog = catalog(json!([extension(
            "swift",
            &[],
            &[("0.10.0", "2.0.0"), ("0.9.0", "1.35.0"), ("0.2.0", "1.0.0")],
        )]));
        let newest = |app_version: &str| {
            catalog.extensions[0]
                .newest_version(&Version::parse(app_version).unwrap())
                .map(|entry| entry.version.to_string())
        };
        assert_eq!(newest("2.0.0").as_deref(), Some("0.10.0"));
        assert_eq!(newest("1.35.0+dev.abc").as_deref(), Some("0.9.0"));
        assert_eq!(newest("1.34.9").as_deref(), Some("0.2.0"));
        assert_eq!(newest("0.9.0"), None);
    }

    #[test]
    fn test_extension_for_file_name() {
        let catalog = catalog(json!([
            extension("go", &["go", "mod"], &[]),
            extension("yaml", &["yaml", "pixi.lock"], &[]),
            extension("bash", &["env", "PKGBUILD"], &[]),
        ]));
        let find = |name: &str| {
            catalog
                .extension_for_file_name(name)
                .map(|extension| extension.id.to_string())
        };
        assert_eq!(find("main.go").as_deref(), Some("go"));
        assert_eq!(find("a.test.yaml").as_deref(), Some("yaml"));
        assert_eq!(find("pixi.lock").as_deref(), Some("yaml"));
        assert_eq!(find(".env").as_deref(), Some("bash"));
        assert_eq!(find("PKGBUILD").as_deref(), Some("bash"));
        assert_eq!(find("Cargo.lock"), None);
        assert_eq!(find("go.txt"), None);
    }

    #[test]
    fn test_catalog_cannot_refer_to_other_servers() {
        let server = Server::new("https://example.com/api/v1").unwrap();
        assert_eq!(
            server.resolve("archives/a.tar.gz").unwrap().as_str(),
            "https://example.com/api/v1/archives/a.tar.gz"
        );
        for path in [
            "https://evil.example/a.tar.gz",
            "//evil.example/a.tar.gz",
            "/a.tar.gz",
            "../v2/a.tar.gz",
            "%2e%2e/a.tar.gz",
            "file:///a.tar.gz",
        ] {
            assert!(server.resolve(path).is_err(), "{path}");
        }
        assert!(Server::new("http://example.com/").is_err());
        assert!(Server::new("http://127.0.0.1:8787/api/v1/").is_ok());
    }

    #[test]
    fn test_age_of_stored_catalog() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let is_due = |checked_at| {
            StoredCatalog {
                checked_at,
                ..Default::default()
            }
            .is_due()
        };
        assert!(!is_due(now - 60));
        assert!(is_due(now - 25 * 60 * 60));
        assert!(is_due(now + 60 * 60), "the clock was wrong");
    }
}
