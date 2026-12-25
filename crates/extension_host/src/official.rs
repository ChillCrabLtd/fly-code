//! Installs and updates the official extensions.

use anyhow::{Context as _, Result, anyhow, ensure};
use futures::{
    FutureExt as _,
    future::{Shared, join_all},
};
use gpui::{AppContext as _, AsyncApp, Context, SharedString, Task, WeakEntity};
use release_channel::{AppVersion, ReleaseChannel};
use semver::Version;
use settings::Settings as _;
use sha2::{Digest as _, Sha256};
use std::{path::PathBuf, sync::Arc, time::Duration};
use util::ResultExt as _;

use crate::{
    Event, ExtensionSettings, ExtensionSource, ExtensionStore,
    archive::MAX_ARCHIVE_BYTES,
    catalog::{self, Catalog, CatalogExtension, CatalogVersion, Server, StoredCatalog},
    download::Downloader,
    staging::StagedExtension,
};

/// How often it is checked whether another look at the catalog is due.
const CHECK_TIMER: Duration = Duration::from_secs(60 * 60);
/// How long a catalog is new enough for somebody who looks at it.
const FRESH_CATALOG_AGE: Duration = Duration::from_secs(5 * 60);
/// How often an update looks whether the user has answered.
const ANSWER_TIMER: Duration = Duration::from_secs(1);

/// What is known about the official extensions.
#[derive(Default)]
pub(crate) struct Official {
    stored: Option<StoredCatalog>,
    refresh: Option<Shared<Task<()>>>,
    error: Option<SharedString>,
}

/// Holds updates back for as long as it exists, which is while the user is asked something.
#[must_use]
pub struct UpdatePause(#[allow(dead_code)] Arc<()>);

impl ExtensionStore {
    /// The last good catalog, which may be from an earlier day.
    pub fn catalog(&self) -> Option<&Catalog> {
        Some(self.official.stored.as_ref()?.catalog.as_ref())
    }

    pub fn is_refreshing_catalog(&self) -> bool {
        self.official.refresh.is_some()
    }

    /// Why the last look at the catalog failed.
    pub fn catalog_error(&self) -> Option<&SharedString> {
        self.official.error.as_ref()
    }

    /// The icon of an official extension, if it is on the disk.
    pub fn catalog_icon(&self, extension: &CatalogExtension) -> Option<PathBuf> {
        catalog::icon_path(&self.catalog_dir, extension).filter(|path| path.is_file())
    }

    /// The newest version of an official extension that this version of Fly Code can use.
    pub fn newest_version<'a>(
        extension: &'a CatalogExtension,
        cx: &gpui::App,
    ) -> Option<&'a CatalogVersion> {
        extension.newest_version(&AppVersion::global(cx))
    }

    /// The version that an installed official extension could be updated to.
    pub fn available_update(&self, extension_id: &str, cx: &gpui::App) -> Option<Version> {
        let installed = self.extension_index.extensions.get(extension_id)?;
        if installed.source != ExtensionSource::Official {
            return None;
        }
        let newest = Self::newest_version(self.catalog()?.extension(extension_id)?, cx)?;
        let installed_version = Version::parse(&installed.manifest.version).ok()?;
        newest
            .version
            .cmp_precedence(&installed_version)
            .is_gt()
            .then(|| newest.version.clone())
    }

    pub fn pause_updates(&self) -> UpdatePause {
        UpdatePause(self.update_pauses.clone())
    }

    fn downloader(&self, cx: &gpui::App) -> Downloader {
        Downloader {
            http_client: self.http_client.clone(),
            executor: cx.background_executor().clone(),
        }
    }

    /// Looks at the catalog now and then once a day, and keeps the installed official extensions
    /// up to date.
    pub(crate) fn keep_official_extensions_current(&mut self, cx: &mut Context<Self>) {
        let index_load = self.initial_index_load.clone();
        let fs = self.fs.clone();
        let directory = self.catalog_dir.clone();
        self.tasks.push(cx.spawn(async move |this, cx| {
            if let Some(server) = Server::from_environment().log_err() {
                let stored = StoredCatalog::load(&directory, &server, fs.as_ref()).await;
                this.update(cx, |this, cx| {
                    if this.official.stored.is_none() {
                        this.official.stored = stored;
                        cx.emit(Event::CatalogUpdated);
                        cx.notify();
                    }
                })
                .ok();
            }
            index_load.await;

            let mut has_auto_installed = false;
            loop {
                let refresh = this.update(cx, |this, cx| {
                    let stored = this.official.stored.as_ref();
                    stored
                        .is_none_or(StoredCatalog::is_due)
                        .then(|| this.refresh_catalog(cx))
                });
                let Ok(refresh) = refresh else {
                    return;
                };
                if let Some(refresh) = refresh {
                    refresh.await;
                }
                if !has_auto_installed {
                    let installations = this.update(cx, |this, cx| {
                        has_auto_installed = this.catalog().is_some();
                        this.auto_install_extensions(cx)
                    });
                    if let Ok(installations) = installations {
                        join_all(installations).await;
                    }
                }
                Self::update_official_extensions(&this, cx).await;
                cx.background_executor().timer(CHECK_TIMER).await;
            }
        }));
    }

    /// Asks the server for the newest catalog, unless that has just happened.
    pub fn refresh_catalog_if_stale(&mut self, cx: &mut Context<Self>) {
        let is_stale = self
            .official
            .stored
            .as_ref()
            .is_none_or(|stored| stored.is_older_than(FRESH_CATALOG_AGE));
        if is_stale {
            drop(self.refresh_catalog(cx));
        }
    }

    pub fn refresh_catalog(&mut self, cx: &mut Context<Self>) -> Shared<Task<()>> {
        if let Some(refresh) = &self.official.refresh {
            return refresh.clone();
        }
        let previous = self.official.stored.clone();
        let directory = self.catalog_dir.clone();
        let downloader = Arc::new(self.downloader(cx));
        let fs = self.fs.clone();
        let refresh = cx
            .spawn(async move |this, cx| {
                let result = cx
                    .background_spawn({
                        let (directory, downloader, fs) =
                            (directory.clone(), downloader.clone(), fs.clone());
                        async move {
                            let server = Server::from_environment()?;
                            let stored = StoredCatalog::refresh(
                                previous,
                                &directory,
                                &server,
                                &downloader,
                                fs.as_ref(),
                            )
                            .await?;
                            anyhow::Ok((server, stored))
                        }
                    })
                    .await;
                let current = result
                    .as_ref()
                    .ok()
                    .map(|(server, stored)| (server.clone(), stored.catalog.clone()));
                this.update(cx, |this, cx| {
                    this.official.refresh = None;
                    match result {
                        Ok((_, stored)) => {
                            this.official.error = None;
                            this.official.stored = Some(stored);
                        }
                        Err(error) => {
                            log::warn!("could not load the catalog of extensions: {error:#}");
                            this.official.error = Some(error.to_string().into());
                        }
                    }
                    cx.emit(Event::CatalogUpdated);
                    cx.notify();
                })
                .ok();

                let Some((server, catalog)) = current else {
                    return;
                };
                cx.spawn(async move |cx| {
                    cx.background_spawn(async move {
                        catalog::download_icons(
                            &catalog,
                            &directory,
                            &server,
                            &downloader,
                            fs.as_ref(),
                        )
                        .await;
                    })
                    .await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            })
            .shared();
        self.official.refresh = Some(refresh.clone());
        cx.notify();
        refresh
    }

    /// Installs the official extensions that the settings ask for.
    fn auto_install_extensions(&mut self, cx: &mut Context<Self>) -> Vec<Task<()>> {
        let Some(catalog) = self.catalog() else {
            return Vec::new();
        };
        let extension_ids = ExtensionSettings::get_global(cx)
            .auto_install_extensions
            .iter()
            .filter(|(id, is_wanted)| {
                **is_wanted && !self.extension_index.extensions.contains_key(id.as_ref())
            })
            .map(|(id, _)| id.clone())
            .filter(|id| {
                let is_official = catalog.extension(id).is_some();
                if !is_official {
                    log::warn!("cannot install {id}, because it is not an official extension");
                }
                is_official
            })
            .collect::<Vec<_>>();
        extension_ids
            .into_iter()
            .map(|id| {
                let installation = self.install_official_extension(id, cx);
                cx.background_spawn(async move {
                    installation.await.ok();
                })
            })
            .collect()
    }

    /// Updates the installed official extensions one after the other, but not while the user is
    /// asked something.
    async fn update_official_extensions(this: &WeakEntity<Self>, cx: &mut AsyncApp) {
        let Ok(extension_ids) = this.update(cx, |this, cx| {
            let settings = ExtensionSettings::get_global(cx);
            this.extension_index
                .extensions
                .keys()
                .filter(|id| {
                    settings.should_auto_update(id) && this.available_update(id, cx).is_some()
                })
                .cloned()
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        for extension_id in extension_ids {
            while this
                .read_with(cx, |this, _| Arc::strong_count(&this.update_pauses) > 1)
                .unwrap_or(false)
            {
                cx.background_executor().timer(ANSWER_TIMER).await;
            }
            let update = this.update(cx, |this, cx| {
                this.available_update(&extension_id, cx)
                    .map(|_| this.install_official_extension(extension_id.clone(), cx))
            });
            if let Ok(Some(update)) = update
                && update.await.is_err()
            {
                this.update(cx, |this, _| this.failures.remove(&extension_id))
                    .ok();
            }
        }
    }

    /// Installs the newest version of an official extension, or updates it to that version.
    pub fn install_official_extension(
        &mut self,
        extension_id: Arc<str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.run_installation(
            extension_id.clone(),
            async move |this, cx| Self::download_official_extension(&this, &extension_id, cx).await,
            cx,
        )
    }

    async fn download_official_extension(
        this: &WeakEntity<Self>,
        extension_id: &Arc<str>,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let refresh = this.update(cx, |this, cx| {
            let is_listed = this
                .catalog()
                .is_some_and(|catalog| catalog.extension(extension_id).is_some());
            (!is_listed).then(|| this.refresh_catalog(cx))
        })?;
        if let Some(refresh) = refresh {
            refresh.await;
        }
        let (entry, downloader, staging_dir, installed_dir, work_dir, fs, release_channel) = this
            .update(cx, |this, cx| {
                let Some(catalog) = this.catalog() else {
                    let error = this.catalog_error().cloned().unwrap_or_default();
                    return Err(anyhow!("{error}"));
                };
                let extension = catalog
                    .extension(extension_id)
                    .with_context(|| format!("{extension_id} is not an official extension."))?;
                let entry = Self::newest_version(extension, cx).with_context(|| {
                    format!("{} needs a newer version of Fly Code.", extension.name)
                })?;
                Ok((
                    entry.clone(),
                    this.downloader(cx),
                    this.staging_dir.clone(),
                    this.installed_dir.clone(),
                    this.wasm_host.work_dir.clone(),
                    this.fs.clone(),
                    ReleaseChannel::global(cx),
                ))
            })??;
        log::info!("installing {extension_id} {}", entry.version);

        cx.background_spawn({
            let extension_id = extension_id.clone();
            async move {
                let archive = download_archive(&entry, &downloader).await?;
                let staged =
                    StagedExtension::unpack(&archive, &staging_dir, fs.clone(), release_channel)
                        .await?;
                let manifest = &staged.package.manifest;
                ensure!(
                    manifest.id == extension_id && *manifest.version == *entry.version.to_string(),
                    "The server sent another extension, so nothing was installed."
                );
                staged
                    .install(ExtensionSource::Official, &installed_dir, &work_dir, fs)
                    .await
            }
        })
        .await
    }
}

/// Downloads an archive and makes sure that it is the one that the catalog describes.
async fn download_archive(entry: &CatalogVersion, downloader: &Downloader) -> Result<Vec<u8>> {
    ensure!(
        entry.size <= MAX_ARCHIVE_BYTES,
        "The extension is too large to be installed."
    );
    let url = Server::from_environment()?.resolve(&entry.archive)?;
    let archive = downloader.get(&url, MAX_ARCHIVE_BYTES).await?;
    verify_archive(&archive, entry)?;
    Ok(archive)
}

fn verify_archive(archive: &[u8], entry: &CatalogVersion) -> Result<()> {
    ensure!(
        archive.len() as u64 == entry.size,
        "The download is not complete, so nothing was installed."
    );
    ensure!(
        format!("{:x}", Sha256::digest(archive)) == entry.sha256,
        "The download is not the file that was published, so nothing was installed."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::FakeHttpClient;

    fn entry(archive: &[u8]) -> CatalogVersion {
        CatalogVersion {
            version: Version::new(1, 0, 0),
            min_app_version: Version::new(1, 0, 0),
            archive: "archives/test/test-1.0.0.tar.gz".into(),
            size: archive.len() as u64,
            sha256: format!("{:x}", Sha256::digest(archive)),
        }
    }

    #[test]
    fn test_only_the_published_archive_is_accepted() {
        let published = entry(b"archive");
        verify_archive(b"archive", &published).unwrap();
        for (archive, expected) in [
            (&b"archivf"[..], "not the file that was published"),
            (&b"archiv"[..], "not complete"),
            (&b"archive."[..], "not complete"),
            (&b""[..], "not complete"),
        ] {
            let error = verify_archive(archive, &published).unwrap_err().to_string();
            assert!(error.contains(expected), "{archive:?}: {error}");
        }
    }

    #[gpui::test]
    async fn test_archives_that_are_too_large_are_not_downloaded(cx: &mut gpui::TestAppContext) {
        let downloader = Downloader {
            http_client: FakeHttpClient::create(|_| async { panic!("nothing is requested") }),
            executor: cx.executor(),
        };
        let entry = CatalogVersion {
            size: MAX_ARCHIVE_BYTES + 1,
            ..entry(b"archive")
        };
        let error = download_archive(&entry, &downloader).await.unwrap_err();
        assert!(error.to_string().contains("too large"));
    }
}
