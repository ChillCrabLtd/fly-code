//! Writes and reads the `.tar.gz` archives that extensions are distributed in.
//!
//! An archive may come from anywhere, so reading treats it as hostile: it can only create plain
//! files and folders, only below the folder that it is unpacked to, and only up to fixed limits.

use anyhow::{Context as _, Result, bail, ensure};
use async_compression::{
    Level,
    futures::bufread::{GzipDecoder, GzipEncoder},
};
use async_tar::{Archive, Builder, EntryType, Header};
use futures::{AsyncRead, AsyncReadExt as _, StreamExt as _, io::BufReader, ready};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    pin::Pin,
    task::Poll,
};

/// The largest archive that is accepted, far above what a language needs.
pub const MAX_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;

/// How much an archive may unpack to. Compressed zeros would otherwise fill the disk.
const MAX_CONTENT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_PATH_BYTES: usize = 240;

/// The files that name an extension, the current one and the one of old extensions.
const MANIFEST_NAMES: [&str; 2] = ["extension.toml", "extension.json"];

/// Packs the files of a folder so that equal files always give equal bytes, on every computer
/// and at any time.
pub async fn pack(directory: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    list_files(directory, &mut files)?;
    let mut files = files
        .into_iter()
        .map(|file| Ok((archive_path(file.strip_prefix(directory)?)?, file)))
        .collect::<Result<Vec<_>>>()?;
    files.sort();

    let mut builder = Builder::new(Vec::new());
    for (path, file) in files {
        let content = fs::read(&file).with_context(|| format!("reading {file:?}"))?;
        let mut header = Header::new_ustar();
        header.set_entry_type(EntryType::Regular);
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        builder
            .append_data(&mut header, &path, content.as_slice())
            .await
            .with_context(|| format!("packing {path}"))?;
    }
    let tar = builder.into_inner().await?;

    let mut compressed = Vec::new();
    GzipEncoder::with_quality(tar.as_slice(), Level::Best)
        .read_to_end(&mut compressed)
        .await?;
    Ok(compressed)
}

/// Unpacks an archive into an empty folder and returns the folder of the extension in it.
pub async fn unpack(archive: &[u8], directory: &Path) -> Result<PathBuf> {
    ensure!(
        archive.starts_with(&[0x1f, 0x8b]),
        "This is not a .tar.gz archive."
    );
    let content = LimitedReader {
        inner: GzipDecoder::new(BufReader::new(archive)),
        remaining: MAX_CONTENT_BYTES,
    };
    let mut entries = Archive::new(content).entries()?;
    let mut count = 0;
    while let Some(entry) = entries.next().await {
        let mut entry = entry.map_err(describe_read_error)?;
        count += 1;
        ensure!(
            count <= MAX_ENTRIES,
            "The archive has more than {MAX_ENTRIES} files."
        );

        let name = entry.path_bytes().into_owned();
        let kind = entry.header().entry_type();
        let Some(path) = safe_path(&name)? else {
            ensure!(kind.is_dir(), "The archive has a file without a name.");
            continue;
        };
        let target = directory.join(&path);
        if kind.is_dir() {
            fs::create_dir_all(&target)
                .with_context(|| format!("The archive uses {path:?} for two different things."))?;
        } else if kind.is_file() {
            let parent = target.parent().unwrap_or(directory);
            fs::create_dir_all(parent)
                .with_context(|| format!("The archive uses {path:?} for two different things."))?;
            let file = match fs::File::create_new(&target) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    bail!("The archive has two files with the name {path:?}.")
                }
                file => file.with_context(|| format!("creating {target:?}"))?,
            };
            futures::io::copy(&mut entry, &mut futures::io::AllowStdIo::new(file))
                .await
                .map_err(describe_read_error)?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            bail!("The archive has the link {path:?}. Extensions can only have files and folders.");
        } else {
            bail!("The archive has {path:?}, which is neither a file nor a folder.");
        }
    }
    extension_directory(directory)
}

/// Finds the extension in an unpacked archive: at the top, or in the only folder there.
fn extension_directory(directory: &Path) -> Result<PathBuf> {
    let has_manifest = |directory: &Path| {
        MANIFEST_NAMES
            .iter()
            .any(|name| directory.join(name).is_file())
    };
    if has_manifest(directory) {
        return Ok(directory.to_path_buf());
    }
    let folders = fs::read_dir(directory)?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    match folders.as_slice() {
        [folder] if has_manifest(folder) => Ok(folder.clone()),
        _ => bail!("This is not an extension: it has no extension.toml."),
    }
}

/// Checks the path of an entry. Returns `None` for the folder that everything is unpacked to.
fn safe_path(name: &[u8]) -> Result<Option<PathBuf>> {
    let shown = String::from_utf8_lossy(name);
    let name = std::str::from_utf8(name)
        .ok()
        .filter(|name| !name.contains(|c: char| c.is_control() || matches!(c, '\\' | ':')))
        .with_context(|| format!("The archive has a file with the unusable name {shown:?}."))?;
    ensure!(
        name.len() <= MAX_PATH_BYTES,
        "The archive has a file with a name that is too long: {name:?}."
    );
    let mut path = PathBuf::new();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("The archive wants to write outside of its folder: {name:?}.")
            }
        }
    }
    Ok((!path.as_os_str().is_empty()).then_some(path))
}

fn describe_read_error(error: io::Error) -> anyhow::Error {
    if error
        .get_ref()
        .is_some_and(|error| error.is::<ContentTooLarge>())
    {
        anyhow::Error::new(ContentTooLarge)
    } else if error.kind() == io::ErrorKind::StorageFull {
        anyhow::Error::new(error).context("The disk is full.")
    } else {
        anyhow::Error::new(error).context("The archive is damaged.")
    }
}

fn list_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory).with_context(|| format!("reading {directory:?}"))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if entry.file_name() == ".DS_Store" {
            continue;
        } else if kind.is_dir() {
            list_files(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        } else {
            bail!("{:?} is neither a file nor a folder", entry.path());
        }
    }
    Ok(())
}

/// The path of a file in an archive, which has forward slashes on every system.
fn archive_path(path: &Path) -> Result<String> {
    let parts = path
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()
        .with_context(|| format!("{path:?} is not valid Unicode"))?;
    let path = parts.join("/");
    ensure!(
        safe_path(path.as_bytes())?.is_some(),
        "{path:?} cannot be packed"
    );
    Ok(path)
}

#[derive(Debug, thiserror::Error)]
#[error("The archive unpacks to more than {} MB.", MAX_CONTENT_BYTES / 1024 / 1024)]
struct ContentTooLarge;

/// Fails once more than `remaining` bytes were read.
struct LimitedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: AsyncRead + Unpin> AsyncRead for LimitedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let read = ready!(Pin::new(&mut self.inner).poll_read(cx, buffer))?;
        match self.remaining.checked_sub(read as u64) {
            Some(remaining) => {
                self.remaining = remaining;
                Poll::Ready(Ok(read))
            }
            None => Poll::Ready(Err(io::Error::other(ContentTooLarge))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    const MANIFEST: (&str, &[u8]) = ("extension.toml", b"id = \"test\"");

    async fn gzip(content: &[u8]) -> Vec<u8> {
        let mut compressed = Vec::new();
        GzipEncoder::new(content)
            .read_to_end(&mut compressed)
            .await
            .unwrap();
        compressed
    }

    /// Writes the name into the header as it is, because the library refuses unsafe ones.
    fn raw_header(name: &str, kind: EntryType, size: u64) -> Header {
        let mut header = Header::new_ustar();
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(0o755);
        header.set_cksum();
        header
    }

    async fn archive_of(entries: &[(&str, EntryType, &[u8])]) -> Vec<u8> {
        let mut builder = Builder::new(Vec::new());
        for (name, kind, content) in entries {
            let header = raw_header(name, *kind, content.len() as u64);
            builder.append(&header, *content).await.unwrap();
        }
        gzip(&builder.into_inner().await.unwrap()).await
    }

    fn unpack_error(archive: &[u8]) -> String {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        fs::create_dir(&target).unwrap();
        let error = block_on(unpack(archive, &target)).unwrap_err();
        let outside = fs::read_dir(directory.path()).unwrap().count();
        assert_eq!(outside, 1, "something was written outside of the folder");
        format!("{error:#}")
    }

    #[test]
    fn test_packing_is_reproducible_and_can_be_unpacked() {
        block_on(async {
            let write = |names: &[&str]| {
                let directory = tempfile::tempdir().unwrap();
                for name in names {
                    let path = directory.path().join(name);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, name).unwrap();
                }
                directory
            };
            let first = write(&["extension.toml", "languages/b/config.toml", "a.txt"]);
            let second = write(&["a.txt", "languages/b/config.toml", "extension.toml"]);
            fs::write(second.path().join(".DS_Store"), "ignored").unwrap();
            let archive = pack(first.path()).await.unwrap();
            assert_eq!(archive, pack(second.path()).await.unwrap());

            let target = tempfile::tempdir().unwrap();
            let root = unpack(&archive, target.path()).await.unwrap();
            assert_eq!(root, target.path());
            assert_eq!(
                fs::read_to_string(root.join("languages/b/config.toml")).unwrap(),
                "languages/b/config.toml"
            );
        });
    }

    #[test]
    fn test_extension_may_be_in_the_only_folder() {
        block_on(async {
            let archive = archive_of(&[
                ("test-main/", EntryType::Directory, b""),
                ("test-main/extension.toml", EntryType::Regular, MANIFEST.1),
            ])
            .await;
            let target = tempfile::tempdir().unwrap();
            assert_eq!(
                unpack(&archive, target.path()).await.unwrap(),
                target.path().join("test-main")
            );
        });
        let two_folders = block_on(archive_of(&[
            ("a/extension.toml", EntryType::Regular, MANIFEST.1),
            ("b/extension.toml", EntryType::Regular, MANIFEST.1),
        ]));
        assert!(unpack_error(&two_folders).contains("no extension.toml"));
    }

    #[test]
    fn test_paths_outside_of_the_folder_are_refused() {
        for name in [
            "../evil",
            "/evil",
            "languages/../../evil",
            "a/..",
            "..",
            "..\\evil",
            "C:evil",
            "new\nline",
        ] {
            let archive = block_on(archive_of(&[(name, EntryType::Regular, b"evil")]));
            let error = unpack_error(&archive);
            assert!(
                error.contains("outside of its folder") || error.contains("unusable name"),
                "{name:?}: {error}"
            );
        }
        let long = block_on(async {
            let mut builder = Builder::new(Vec::new());
            let mut header = Header::new_gnu();
            header.set_size(0);
            let name = format!("{}/x", "a".repeat(MAX_PATH_BYTES));
            builder
                .append_data(&mut header, name, &b""[..])
                .await
                .unwrap();
            gzip(&builder.into_inner().await.unwrap()).await
        });
        assert!(unpack_error(&long).contains("too long"));
    }

    #[test]
    fn test_links_and_devices_are_refused() {
        for (kind, expected) in [
            (EntryType::Symlink, "link"),
            (EntryType::Link, "link"),
            (EntryType::Fifo, "neither a file nor a folder"),
            (EntryType::Char, "neither a file nor a folder"),
            (EntryType::Block, "neither a file nor a folder"),
        ] {
            let archive = block_on(archive_of(&[
                (MANIFEST.0, EntryType::Regular, MANIFEST.1),
                ("languages", kind, b""),
                ("languages/evil", EntryType::Regular, b"evil"),
            ]));
            let error = unpack_error(&archive);
            assert!(error.contains(expected), "{kind:?}: {error}");
        }
    }

    #[test]
    fn test_ambiguous_files_are_refused() {
        let twice = block_on(archive_of(&[
            (MANIFEST.0, EntryType::Regular, MANIFEST.1),
            (MANIFEST.0, EntryType::Regular, b"other"),
        ]));
        assert!(unpack_error(&twice).contains("two files"));
        let file_as_folder = block_on(archive_of(&[
            ("a", EntryType::Regular, b""),
            ("a/b", EntryType::Regular, b""),
        ]));
        assert!(unpack_error(&file_as_folder).contains("two different things"));
    }

    #[test]
    fn test_limits() {
        let entries = vec![("a/", EntryType::Directory, &b""[..]); MAX_ENTRIES + 1];
        assert!(unpack_error(&block_on(archive_of(&entries))).contains("more than"));

        let bomb = block_on(async {
            let size = MAX_CONTENT_BYTES + 1;
            let mut compressed = Vec::new();
            let header = raw_header("zeros", EntryType::Regular, size);
            let content = futures::io::Cursor::new(header.as_bytes().to_vec())
                .chain(futures::io::repeat(0).take(size));
            GzipEncoder::new(BufReader::new(content))
                .read_to_end(&mut compressed)
                .await
                .unwrap();
            compressed
        });
        assert!((bomb.len() as u64) < MAX_ARCHIVE_BYTES);
        assert!(unpack_error(&bomb).contains("unpacks to more than"));
    }

    #[test]
    fn test_damaged_archives_are_refused() {
        assert!(unpack_error(b"<!doctype html>").contains("not a .tar.gz"));
        let content = (0..200_000_u32)
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let archive = block_on(archive_of(&[
            (MANIFEST.0, EntryType::Regular, MANIFEST.1),
            ("large", EntryType::Regular, &content),
        ]));
        let error = unpack_error(&archive[..archive.len() / 2]);
        assert!(error.contains("damaged"), "{error}");
        assert!(unpack_error(&block_on(gzip(b""))).contains("no extension.toml"));
    }
}
