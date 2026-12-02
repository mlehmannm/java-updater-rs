//! Owns the workspace, lock, and recoverable switch for an installation directory.

use crate::archive;
use crate::checksum::is_sha256;
use crate::meta::{METADATA_DIR, METADATA_FILE, Metadata};
use crate::vendor::Vendor;
use anyhow::{Context, Result, ensure};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata as FileMetadata, OpenOptions};
use std::io::{ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};
use tracing::warn;

/// Identifies incomplete files left by an interrupted download.
pub(crate) const DOWNLOAD_TEMP_PREFIX: &str = ".download-";

const WORK_DIRECTORY: &str = ".java-updater-work";

/// A target held exclusively for recovery, download, and publication.
pub(crate) struct Target {
    /// Keeps the operating-system lock held while this value is live.
    _lock: File,

    /// Absolute location of the installation used by clients.
    path: PathBuf,

    /// Private updater state beside the installation, on the same filesystem.
    pub(crate) workspace: PathBuf,
}

impl Target {
    /// Opens the workspace and recovers any interrupted publication.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let parent = path.parent().context("missing installation parent")?;
        fs::create_dir_all(parent)?;
        let work_root = parent.join(WORK_DIRECTORY);
        create_directory(&work_root)?;
        let workspace = work_root.join(path.file_name().context("missing installation name")?);
        create_directory(&workspace)?;
        let lock_path = workspace.join("lock");
        if let Some(metadata) = inspect(&lock_path)? {
            ensure!(metadata.is_file() && !is_link(&metadata), "installation lock is not a regular file");
        } else {
            ensure!(
                fs::read_dir(&workspace)?.next().is_none() || inspect(&lock_path)?.is_some(),
                "installation workspace is already in use"
            );
        }

        // Keep the lock file in place so competing processes always open the same inode.
        let lock = OpenOptions::new().create(true).read(true).truncate(false).write(true).open(&lock_path)?;
        lock.try_lock().with_context(|| format!("could not lock installation at {}", path.display()))?;
        let target = Self {
            _lock: lock,
            path: path.to_path_buf(),
            workspace,
        };
        target.recover()?;

        Ok(target)
    }

    /// Extracts the candidate and persists its metadata before changing the live installation.
    pub(crate) fn install(&self, package: &Path, metadata: &Metadata) -> Result<()> {
        let staging = self.workspace.join("staging");
        remove_directory(&staging)?;
        fs::create_dir(&staging)?;
        let extraction = staging.join("archive");
        fs::create_dir(&extraction)?;

        let installation = archive::unpack(package, &extraction).context("could not extract Java archive")?;
        verify_java(&installation).context("could not verify the staged Java installation")?;
        let metadata_dir = installation.join(METADATA_DIR);
        fs::create_dir(&metadata_dir)?;
        metadata.save(metadata_dir.join(METADATA_FILE))?;
        let prepared = self.prepared();
        fs::rename(installation, &prepared)?;

        self.publish(&prepared, &|from, to| fs::rename(from, to))?;
        self.clean_up(&staging);

        Ok(())
    }

    /// Returns the prepared tree's location used to distinguish pending and completed switches.
    fn prepared(&self) -> PathBuf {
        self.workspace.join("staging").join("ready")
    }

    /// Publishes a prepared tree, restoring the previous tree if the second rename fails.
    fn publish(&self, prepared: &Path, rename: &dyn Fn(&Path, &Path) -> IoResult<()>) -> Result<()> {
        let backup = self.workspace.join("previous");
        // Recheck ownership immediately before renaming any existing installation.
        read_metadata(&self.path)?;
        let had_installation = directory_exists(&self.path)?;
        if had_installation {
            ensure!(!directory_exists(&backup)?, "previous installation already exists");
            rename(&self.path, &backup).context("could not move the current installation to its backup")?;
        }
        if let Err(error) = rename(prepared, &self.path) {
            if had_installation && let Err(restore_error) = rename(&backup, &self.path) {
                return Err(anyhow::anyhow!(
                    "could not publish installation: {error}; could not restore backup at {}: {restore_error}",
                    backup.display()
                ));
            }

            return Err(error).context("could not publish the prepared installation");
        }

        if had_installation {
            self.retire_backup(&backup);
        }

        Ok(())
    }

    /// Restores an interrupted switch or retires the backup of a finished switch.
    fn recover(&self) -> Result<()> {
        self.clean_up(&self.workspace.join("retired"));
        let backup = self.workspace.join("previous");
        let staging = self.workspace.join("staging");
        if directory_exists(&backup)? {
            if directory_exists(&self.path)? {
                ensure!(
                    !directory_exists(&staging)? || !directory_exists(&self.prepared())?,
                    "installation and backup both exist during an incomplete switch"
                );
                ensure!(read_metadata(&self.path)?.is_some(), "cannot verify installation before retiring its backup");
                verify_java(&self.path)?;
                self.retire_backup(&backup);
            } else {
                fs::rename(&backup, &self.path).context("could not restore the previous Java installation")?;
            }
        }
        self.clean_up(&staging);

        // A terminated process cannot run the temporary file's destructor.
        for entry in self.workspace.read_dir()? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| name.starts_with(DOWNLOAD_TEMP_PREFIX))
                && entry.file_type()?.is_file()
                && let Err(error) = fs::remove_file(entry.path())
            {
                warn!(%error, path = %entry.path().display(), "could not clean up incomplete archive");
            }
        }

        Ok(())
    }

    /// Retires a committed backup before recursive cleanup can make it incomplete.
    fn retire_backup(&self, backup: &Path) {
        let retired = self.workspace.join("retired");
        self.clean_up(&retired);

        match fs::rename(backup, &retired) {
            Ok(()) => self.clean_up(&retired),
            Err(error) => warn!(%error, path = %backup.display(), "could not retire previous installation"),
        }
    }

    /// Removes workspace data after publication, leaving failed cleanup for a later run.
    fn clean_up(&self, path: &Path) {
        debug_assert_eq!(path.parent(), Some(self.workspace.as_path()));
        if let Err(error) = remove_directory(path) {
            warn!(%error, path = %path.display(), "could not clean up installation workspace");
        }
    }
}

/// Resolves parent aliases so equivalent configuration paths share a lock.
pub(crate) fn resolve(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("installation must name a directory below the filesystem root")?;
    #[cfg(windows)]
    ensure!(archive::safe_name(name), "invalid installation directory name");
    let parent = canonicalize_missing(path.parent().context("missing installation parent")?)?;
    let path = parent.join(name);
    let path = if directory_exists(&path)? { path.canonicalize()? } else { path };
    ensure!(
        !path
            .ancestors()
            .filter_map(Path::file_name)
            .any(|name| names_eq(name, OsStr::new(WORK_DIRECTORY)) || names_eq(name, OsStr::new(METADATA_DIR))),
        "installation cannot be inside updater data"
    );
    ensure!(
        !path
            .ancestors()
            .skip(1)
            .any(|ancestor| ancestor.join(METADATA_DIR).join(METADATA_FILE).is_file()),
        "installation cannot be inside another managed installation"
    );

    Ok(path)
}

/// Reports aliases and nesting in the active configuration before any writes occur.
pub(crate) fn paths_overlap(first: &Path, second: &Path) -> bool {
    first
        .components()
        .zip(second.components())
        .all(|(left, right)| names_eq(left.as_os_str(), right.as_os_str()))
}

/// Reads the ownership marker of a managed installation, allowing a new or empty target.
pub(crate) fn read_metadata(path: &Path) -> Result<Option<Metadata>> {
    if !directory_exists(path)? || fs::read_dir(path)?.next().transpose()?.is_none() {
        return Ok(None);
    }
    let metadata_path = path.join(METADATA_DIR);
    let unmanaged = || format!("refusing to replace nonempty unmanaged directory {}", path.display());
    ensure!(directory_exists(&metadata_path)?, "{}", unmanaged());
    let file = metadata_path.join(METADATA_FILE);
    let file_metadata = inspect(&file)?.with_context(unmanaged)?;
    ensure!(
        file_metadata.is_file() && !is_link(&file_metadata),
        "invalid installation metadata file at {}",
        file.display()
    );

    let metadata = Metadata::load(&file).with_context(|| format!("could not read installation metadata at {}", file.display()))?;
    ensure!(
        Vendor::is_known_id(&metadata.vendor) && is_sha256(&metadata.checksum),
        "invalid installation ownership metadata at {}",
        file.display()
    );

    Ok(Some(metadata))
}

/// Checks that the staged or installed tree has a usable in-tree Java launcher.
pub(crate) fn verify_java(path: &Path) -> Result<()> {
    let launcher = if cfg!(windows) { "java.exe" } else { "java" };
    let root = path.canonicalize()?;
    let java = path.join("bin").join(launcher).canonicalize().context("Java launcher is missing")?;
    let metadata = fs::metadata(&java)?;
    ensure!(
        java.starts_with(root) && metadata.is_file(),
        "Java launcher must be a regular file inside the installation"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(metadata.permissions().mode() & 0o111 != 0, "Java launcher is not executable");
    }

    Ok(())
}

/// Resolves existing parent components and retains missing directories for new installations.
fn canonicalize_missing(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let name = path.file_name().context("cannot resolve installation parent")?;
            let parent = path.parent().context("cannot resolve installation parent")?;

            Ok(canonicalize_missing(parent)?.join(name))
        }
        Err(error) => Err(error).with_context(|| format!("cannot resolve installation parent {}", path.display())),
    }
}

/// Compares filesystem names, including case aliases on Windows.
fn names_eq(left: &OsStr, right: &OsStr) -> bool {
    #[cfg(windows)]
    return left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase();
    #[cfg(not(windows))]
    return left == right;
}

/// Inspects a path without following its final component.
fn inspect(path: &Path) -> IoResult<Option<FileMetadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Includes Windows junctions and other reparse points in link checks.
pub(crate) fn is_link(metadata: &FileMetadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

/// Accepts ordinary directories and treats missing paths as absent.
fn directory_exists(path: &Path) -> Result<bool> {
    let Some(metadata) = inspect(path)? else {
        return Ok(false);
    };
    ensure!(metadata.is_dir() && !is_link(&metadata), "expected a regular directory at {}", path.display());

    Ok(true)
}

/// Creates or validates a workspace directory even if another updater creates it first.
fn create_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists && directory_exists(path)? => Ok(()),
        Err(error) => Err(error).with_context(|| format!("could not create workspace directory {}", path.display())),
    }
}

/// Removes only an ordinary directory within the updater workspace.
fn remove_directory(path: &Path) -> Result<()> {
    if directory_exists(path)? {
        fs::remove_dir_all(path)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;
    use tempfile::tempdir;

    /// Writes a small vendor-style ZIP with a regular file under a single root.
    #[cfg(windows)]
    fn write_archive(path: &Path, name: &str, content: &[u8]) {
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let mut archive = ZipWriter::new(File::create(path).unwrap());
        archive.start_file(name, SimpleFileOptions::default()).unwrap();
        archive.write_all(content).unwrap();
        archive.finish().unwrap();
    }

    /// Writes a small vendor-style TAR archive with an executable regular file.
    #[cfg(not(windows))]
    fn write_archive(path: &Path, name: &str, content: &[u8]) {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use tar::{Builder, Header};

        let mut archive = Builder::new(GzEncoder::new(File::create(path).unwrap(), Compression::default()));
        let mut header = Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(content.len() as u64);
        archive.append_data(&mut header, name, content).unwrap();
        archive.into_inner().unwrap().finish().unwrap();
    }

    /// Creates realistic version metadata for an archive fixture.
    fn metadata(minor: u64) -> Metadata {
        Metadata::new("eclipse", Version::new(21, 0, minor), "ab".repeat(32))
    }

    /// Publishes an installation and asserts that its launcher and metadata agree after each switch.
    #[test]
    fn install_switches_complete_trees() {
        let directory = tempdir().unwrap();
        let path = resolve(&directory.path().join("java")).unwrap();
        let target = Target::open(&path).unwrap();
        let package = directory.path().join("package");
        let launcher = if cfg!(windows) { "java.exe" } else { "java" };
        let name = format!("vendor-jdk/bin/{launcher}");

        let previous = metadata(1);
        write_archive(&package, &name, b"old launcher");
        target.install(&package, &previous).unwrap();
        assert_eq!(fs::read(path.join("bin").join(launcher)).unwrap(), b"old launcher");
        assert_eq!(read_metadata(&path).unwrap(), Some(previous));

        let next = metadata(2);
        write_archive(&package, "vendor-jdk/release", b"incomplete installation");
        assert!(target.install(&package, &next).unwrap_err().to_string().contains("verify the staged"));
        assert_eq!(fs::read(path.join("bin").join(launcher)).unwrap(), b"old launcher");
        assert_eq!(read_metadata(&path).unwrap(), Some(metadata(1)));

        write_archive(&package, &name, b"new launcher");
        target.install(&package, &next).unwrap();
        assert_eq!(fs::read(path.join("bin").join(launcher)).unwrap(), b"new launcher");
        assert_eq!(read_metadata(&path).unwrap(), Some(next));
        assert!(!target.workspace.join("previous").exists());
    }

    /// Restores Java and metadata immediately if the prepared tree cannot be published.
    #[test]
    fn failed_publication_restores_previous_installation() {
        let directory = tempdir().unwrap();
        let path = resolve(&directory.path().join("java")).unwrap();
        let target = Target::open(&path).unwrap();
        let package = directory.path().join("package");
        let launcher = if cfg!(windows) { "java.exe" } else { "java" };
        write_archive(&package, &format!("vendor-jdk/bin/{launcher}"), b"old launcher");
        target.install(&package, &metadata(1)).unwrap();

        let prepared = target.prepared();
        fs::create_dir_all(&prepared).unwrap();
        let error = target
            .publish(&prepared, &|from, to| {
                if from == prepared {
                    return Err(std::io::Error::other("simulated publication failure"));
                }

                fs::rename(from, to)
            })
            .unwrap_err();

        assert!(format!("{error:#}").contains("simulated publication failure"));
        assert_eq!(fs::read(path.join("bin").join(launcher)).unwrap(), b"old launcher");
        assert_eq!(read_metadata(&path).unwrap(), Some(metadata(1)));
        assert!(!target.workspace.join("previous").exists());
    }

    /// A second worker is excluded, even when the active directory has been moved to backup.
    #[test]
    fn lock_excludes_other_workers_and_recovery_restores_backup() {
        let directory = tempdir().unwrap();
        let path = resolve(&directory.path().join("java")).unwrap();
        let target = Target::open(&path).unwrap();
        let package = directory.path().join("package");
        let launcher = if cfg!(windows) { "java.exe" } else { "java" };
        write_archive(&package, &format!("vendor-jdk/bin/{launcher}"), b"old launcher");
        target.install(&package, &metadata(1)).unwrap();

        let unfinished = target.workspace.join(format!("{DOWNLOAD_TEMP_PREFIX}interrupted"));
        fs::write(&unfinished, b"partial archive").unwrap();
        fs::rename(&path, target.workspace.join("previous")).unwrap();
        assert!(matches!(Target::open(&path), Err(error) if error.to_string().contains("could not lock installation")));
        assert!(!path.exists());
        drop(target);

        let recovered = Target::open(&path).unwrap();
        assert!(!recovered.workspace.join("previous").exists());
        assert!(!unfinished.exists());
        assert_eq!(fs::read(path.join("bin").join(launcher)).unwrap(), b"old launcher");
        assert_eq!(read_metadata(&path).unwrap(), Some(metadata(1)));
    }
}
