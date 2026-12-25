//! Replaces files on disk so that nothing gets lost.
//!
//! Every file is compared with what it is expected to contain before anything changes, and what it
//! contains is copied to a folder of the app. A file is replaced in one step, so that it is always
//! either the old or the new one. If something fails, what was replaced already is put back.

use anyhow::{Context as _, Result, anyhow, ensure};
use std::{
    fs::{self, Metadata, OpenOptions},
    hash::{DefaultHasher, Hash as _, Hasher as _},
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime},
};
use util::ResultExt as _;

/// How long copies of replaced files are kept.
const KEEP_COPIES: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What a path contains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Content {
    File {
        bytes: Vec<u8>,
        is_executable: bool,
    },
    /// A symbolic link and where it leads. It is never followed.
    Link(PathBuf),
}

impl Content {
    /// Reads a path without following a link, or returns `None` if there is nothing.
    pub(crate) fn read(path: &Path) -> Result<Option<Self>> {
        let Some(metadata) = metadata(path)? else {
            return Ok(None);
        };
        if metadata.is_symlink() {
            return Ok(Some(Self::Link(fs::read_link(path)?)));
        }
        ensure!(metadata.is_file(), "{} is not a file", path.display());
        let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        Ok(Some(Self::File {
            bytes,
            is_executable: is_executable(&metadata),
        }))
    }
}

/// The metadata of a path itself, or `None` if there is nothing.
pub(crate) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("cannot look at {}", path.display())),
    }
}

/// Fails if a file could be reached through a link, or if there is a file where a folder has to
/// be. Folders that are missing are fine. `is_removed` tells which paths will be gone.
pub(crate) fn ensure_real_folders(
    root: &Path,
    path: &Path,
    is_removed: impl Fn(&Path) -> bool,
) -> Result<()> {
    for folder in path.ancestors().skip(1) {
        if folder == root || !folder.starts_with(root) {
            break;
        }
        if let Some(metadata) = metadata(folder)? {
            ensure!(
                metadata.is_dir() || is_removed(folder),
                "{} is not a real folder anymore",
                folder.display()
            );
        }
    }
    Ok(())
}

/// Tells whether a file is still the same one, without reading it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    modified: Option<SystemTime>,
    size: u64,
    file: u64,
}

impl Identity {
    pub(crate) fn of(path: &Path) -> Result<Option<Self>> {
        Ok(metadata(path)?.map(|metadata| Self {
            modified: metadata.modified().ok(),
            size: metadata.len(),
            file: file_number(&metadata),
        }))
    }
}

/// Identifies a file that has other hard links, which change together with it.
pub(crate) fn shared_file(path: &Path) -> Result<Option<u64>> {
    Ok(metadata(path)?
        .filter(|metadata| number_of_links(metadata) > 1)
        .map(|metadata| file_number(&metadata)))
}

/// A folder with copies of the files that one operation replaces.
#[derive(Clone, Debug)]
pub(crate) struct Copies {
    folder: PathBuf,
}

impl Copies {
    /// Where all copies are.
    pub(crate) fn parent() -> PathBuf {
        paths::data_dir().join("replaced-files")
    }

    pub(crate) fn new() -> Result<Self> {
        let parent = Self::parent();
        create_private_folder(&parent)?;
        Self::remove_old().log_err();
        let time = chrono::Local::now().format("%Y-%m-%d %H.%M.%S").to_string();
        for number in 1..1000 {
            let name = if number == 1 {
                time.clone()
            } else {
                format!("{time} ({number})")
            };
            let folder = parent.join(name);
            if metadata(&folder)?.is_none() {
                create_private_folder(&folder)?;
                return Ok(Self { folder });
            }
        }
        Err(anyhow!("there are too many copies of files"))
    }

    /// Removes the copies that were kept long enough.
    pub(crate) fn remove_old() -> Result<()> {
        let parent = Self::parent();
        if metadata(&parent)?.is_none() {
            return Ok(());
        }
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let is_old = entry
                .metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age > KEEP_COPIES);
            if is_old {
                fs::remove_dir_all(entry.path()).log_err();
            }
        }
        Ok(())
    }

    /// Where the copy of a file is. The name of its root is not enough to tell two roots apart.
    fn path_of(&self, root: &Path, path: &Path) -> Result<PathBuf> {
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        let mut name = root.file_name().unwrap_or("project".as_ref()).to_owned();
        name.push(format!("-{:08x}", hasher.finish() as u32));
        Ok(self.folder.join(name).join(path.strip_prefix(root)?))
    }

    /// Copies a file, or a link as such. Nothing happens if there is neither.
    pub(crate) fn add(&self, root: &Path, path: &Path) -> Result<()> {
        let copy = self.path_of(root, path)?;
        let result = (|| {
            let Some(metadata) = metadata(path)? else {
                return Ok(());
            };
            create_private_folder(copy.parent().context("the copy has no folder")?)?;
            if metadata.is_symlink() {
                create_link(&fs::read_link(path)?, &copy)
            } else {
                fs::copy(path, &copy)?;
                Ok(())
            }
        })();
        result.with_context(|| format!("cannot keep a copy of {}", path.display()))
    }

    /// Keeps text that was never saved.
    pub(crate) fn add_unsaved(&self, root: &Path, path: &Path, text: &str) -> Result<()> {
        let mut copy = self.path_of(root, path)?.into_os_string();
        copy.push(" (unsaved)");
        let copy = PathBuf::from(copy);
        create_private_folder(copy.parent().context("the copy has no folder")?)?;
        fs::write(&copy, text)
            .with_context(|| format!("cannot keep the unsaved text of {}", path.display()))
    }

    /// Puts a file back as it was when it was copied, or removes it if there was none. Nothing
    /// happens if it is like that already.
    pub(crate) fn put_back(&self, root: &Path, path: &Path) -> Result<()> {
        let copy = self.path_of(root, path)?;
        if Content::read(&copy)? == Content::read(path)? {
            return Ok(());
        }
        let Some(metadata) = metadata(&copy)? else {
            return remove(path);
        };
        let has_other_links = self::metadata(path)?.is_some_and(|file| number_of_links(&file) > 1);
        if has_other_links && let Some(content) = Content::read(&copy)? {
            return write(path, &content, None, false);
        }
        create_folders(path)?;
        let partial = partial_path(path)?;
        if metadata.is_symlink() {
            create_link(&fs::read_link(&copy)?, &partial)?;
        } else {
            fs::copy(&copy, &partial)?;
        }
        rename(&partial, path)
    }
}

/// Removes a file or a link.
pub(crate) fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Makes a path contain something in one step. An existing file keeps its permissions and other
/// attributes. `permissions` are for one that does not exist. A file with other hard links is
/// written in place, so that they stay the same file, unless `leaves_links` is set.
pub(crate) fn write(
    path: &Path,
    content: &Content,
    permissions: Option<u32>,
    leaves_links: bool,
) -> Result<()> {
    write_file(path, content, permissions, leaves_links)
        .with_context(|| format!("cannot write {}", path.display()))
}

fn write_file(
    path: &Path,
    content: &Content,
    permissions: Option<u32>,
    leaves_links: bool,
) -> Result<()> {
    let existing = metadata(path)?;
    if existing.as_ref().is_some_and(Metadata::is_dir) {
        remove_empty_folder(path)?;
    }
    create_folders(path)?;
    let (bytes, executable) = match content {
        Content::Link(target) => {
            let partial = partial_path(path)?;
            create_link(target, &partial)?;
            return rename(&partial, path);
        }
        Content::File {
            bytes,
            is_executable,
        } => (bytes, *is_executable),
    };
    let existing = existing.filter(Metadata::is_file);
    if existing
        .as_ref()
        .is_some_and(|file| number_of_links(file) > 1 && !leaves_links)
    {
        let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
        file.write_all(bytes)?;
        sync(&file)?;
        return set_executable(path, executable);
    }
    let partial = partial_path(path)?;
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true);
        if existing.is_some() {
            fs::copy(path, &partial)?;
            options.truncate(true);
        } else {
            options.create_new(true);
        }
        let mut file = options.open(&partial)?;
        file.write_all(bytes)?;
        sync(&file)?;
        drop(file);
        if existing.is_none()
            && let Some(permissions) = permissions
        {
            set_mode(&partial, permissions)?;
        }
        set_executable(&partial, executable)?;
        rename(&partial, path)
    })();
    if result.is_err() {
        remove(&partial).log_err();
    }
    result
}

/// Hands the content over to the disk. Waiting until it is stored for good would take very long
/// for many files on some systems, and there are copies.
#[cfg(target_os = "macos")]
fn sync(file: &fs::File) -> Result<()> {
    use std::os::fd::AsRawFd as _;
    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn sync(file: &fs::File) -> Result<()> {
    Ok(file.sync_all()?)
}

fn rename(partial: &Path, path: &Path) -> Result<()> {
    if let Err(error) = fs::rename(partial, path) {
        remove(partial).log_err();
        return Err(error.into());
    }
    Ok(())
}

/// A new path next to a file, which has a short name because names cannot be of any length.
fn partial_path(path: &Path) -> Result<PathBuf> {
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        ".flycode-{}-{}",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    );
    Ok(path.parent().context("the file has no folder")?.join(name))
}

fn create_folders(path: &Path) -> Result<()> {
    fs::create_dir_all(path.parent().context("the file has no folder")?)?;
    Ok(())
}

/// Removes a folder that contains nothing but empty folders.
fn remove_empty_folder(folder: &Path) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty_folder(&entry.path())?;
        }
    }
    fs::remove_dir(folder).with_context(|| format!("{} still has files in it", folder.display()))
}

/// Creates a folder that other users of the computer cannot look into.
fn create_private_folder(folder: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(folder)
        .with_context(|| format!("cannot create {}", folder.display()))
}

#[cfg(unix)]
fn create_link(target: &Path, path: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, path)?;
    Ok(())
}

#[cfg(windows)]
fn create_link(target: &Path, path: &Path) -> Result<()> {
    std::os::windows::fs::symlink_file(target, path)?;
    Ok(())
}

/// The permissions of a file if they are not the usual ones, which git does not know.
#[cfg(unix)]
pub(crate) fn unusual_mode(metadata: &Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = metadata.permissions().mode() & 0o777;
    (metadata.is_file() && !matches!(mode, 0o644 | 0o755)).then_some(mode)
}

#[cfg(not(unix))]
pub(crate) fn unusual_mode(_: &Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn set_mode(_: &Path, _: u32) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn is_executable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &Metadata) -> bool {
    false
}

/// Changes whether a file can be executed, by those who can read it.
#[cfg(unix)]
fn set_executable(path: &Path, executable: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let metadata = fs::metadata(path)?;
    if is_executable(&metadata) != executable {
        let mode = metadata.permissions().mode();
        let mode = if executable {
            mode | (mode & 0o444) >> 2
        } else {
            mode & !0o111
        };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_: &Path, _: bool) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn number_of_links(metadata: &Metadata) -> u64 {
    if metadata.is_file() {
        std::os::unix::fs::MetadataExt::nlink(metadata)
    } else {
        1
    }
}

#[cfg(not(unix))]
fn number_of_links(_: &Metadata) -> u64 {
    1
}

#[cfg(unix)]
fn file_number(metadata: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(metadata)
}

#[cfg(not(unix))]
fn file_number(_: &Metadata) -> u64 {
    0
}
