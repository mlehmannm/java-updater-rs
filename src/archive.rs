//! Extracts a vendor archive under a private staging directory.

use anyhow::{Context, Result, ensure};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};

/// Extracts an archive and returns the single top-level Java directory.
pub(crate) fn unpack(package: &Path, destination: &Path) -> Result<PathBuf> {
    let file = File::open(package)?;
    let root = extract(file, destination)?.context("archive has no installation directory")?;

    Ok(destination.join(root))
}

/// Validates an entry and records the installation directory shared by all entries.
fn check_path(path: &Path, root: &mut Option<OsString>) -> Result<()> {
    let mut components = path.components().filter(|component| *component != Component::CurDir);
    let Some(Component::Normal(first)) = components.next() else {
        anyhow::bail!("invalid archive entry {}", path.display());
    };
    ensure!(
        safe_name(first) && components.all(|component| matches!(component, Component::Normal(name) if safe_name(name))),
        "invalid archive entry {}",
        path.display()
    );

    match root {
        Some(root) => ensure!(root == first, "archive contains multiple top-level entries"),
        None => *root = Some(first.to_owned()),
    }

    Ok(())
}

/// Excludes control characters from ordinary Unix archive path components.
#[cfg(not(windows))]
fn safe_name(name: &OsStr) -> bool {
    !name.as_encoded_bytes().iter().any(u8::is_ascii_control)
}

/// Excludes Windows device names, alternate streams, and ambiguous components.
#[cfg(windows)]
pub(crate) fn safe_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let stem = name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    let device = matches!(stem.as_str(), "AUX" | "CON" | "CONIN$" | "CONOUT$" | "NUL" | "PRN")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|number| matches!(number, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));

    !device && !name.ends_with([' ', '.']) && !name.contains([':', '<', '>', '"', '|', '?', '*']) && !name.chars().any(char::is_control)
}

/// Extracts ZIP directories and regular files without following links.
#[cfg(windows)]
fn extract(file: File, destination: &Path) -> Result<Option<OsString>> {
    use std::io;
    use zip::ZipArchive;

    let mut archive = ZipArchive::new(file)?;
    let mut root = None;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let path = entry.enclosed_name().context("invalid ZIP entry path")?;
        check_path(&path, &mut root)?;
        ensure!(entry.is_file() || entry.is_dir(), "unsupported ZIP entry {}", path.display());

        let target = destination.join(path);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            fs::create_dir_all(target.parent().context("missing ZIP entry parent")?)?;
            io::copy(&mut entry, &mut File::create_new(&target)?)?;
        }
    }

    Ok(root)
}

/// A TAR link held back until all regular files have been written.
#[cfg(not(windows))]
struct ArchiveLink {
    /// Whether the source is relative to the archive root and must name a regular file.
    hard: bool,

    /// Link path relative to the staging directory.
    path: PathBuf,

    /// Target as specified by the archive.
    source: PathBuf,
}

/// Extracts TAR directories and files first, then creates the confined links.
#[cfg(not(windows))]
fn extract(file: File, destination: &Path) -> Result<Option<OsString>> {
    use flate2::read::GzDecoder;
    use tar::Archive;

    let mut archive = Archive::new(GzDecoder::new(file));
    let mut links = Vec::new();
    let mut root = None;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path.components().all(|component| component == Component::CurDir) && entry.header().entry_type().is_dir() {
            continue;
        }
        check_path(&path, &mut root)?;

        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(destination.join(&path))?;
        } else if kind.is_file() {
            ensure!(!destination.join(&path).try_exists()?, "duplicate TAR entry {}", path.display());
            ensure!(entry.unpack_in(destination)?, "invalid TAR entry {}", path.display());
        } else if kind.is_symlink() || kind.is_hard_link() {
            let source = entry.link_name()?.context("missing TAR link target")?.into_owned();
            links.push(ArchiveLink {
                hard: kind.is_hard_link(),
                path,
                source,
            });
        } else {
            anyhow::bail!("unsupported TAR entry {}", path.display());
        }
    }

    if let Some(root) = &root {
        extract_links(destination, root, &links)?;
    }

    Ok(root)
}

/// Creates links and verifies their resolved targets inside the extracted Java tree.
#[cfg(not(windows))]
fn extract_links(destination: &Path, root: &OsStr, links: &[ArchiveLink]) -> Result<()> {
    use std::os::unix::fs::symlink;

    let installation = destination.join(root).canonicalize()?;
    for link in links.iter().filter(|link| link.hard) {
        check_path(&link.source, &mut Some(root.to_owned()))?;
        let source = destination.join(&link.source);
        ensure!(fs::symlink_metadata(&source)?.is_file(), "TAR hard link must point to a regular file");
        let path = destination.join(&link.path);
        fs::create_dir_all(path.parent().context("missing TAR hard link parent")?)?;
        fs::hard_link(source, path)?;
    }

    // Create every link parent before creating any symlinks so no writes can follow archive links.
    for link in links.iter().filter(|link| !link.hard) {
        let path = destination.join(&link.path);
        fs::create_dir_all(path.parent().context("missing TAR symlink parent")?)?;
    }
    for link in links.iter().filter(|link| !link.hard) {
        ensure!(link.source.is_relative(), "TAR symlink must have a relative target");
        symlink(&link.source, destination.join(&link.path))?;
    }
    for link in links.iter().filter(|link| !link.hard) {
        let path = destination.join(&link.path);
        let mut prefix = path.parent().context("missing TAR symlink parent")?.to_path_buf();
        // Check each prefix so the link remains in the Java tree after the directory is moved.
        for component in link.source.components() {
            prefix.push(component.as_os_str());
            let target = prefix.canonicalize().context("invalid TAR symlink target")?;
            ensure!(target.starts_with(&installation), "TAR symlink points outside the installation");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rejects entries that break the single Java root invariant.
    #[test]
    fn archive_entries_must_share_one_root() {
        let mut root = None;
        check_path(Path::new("jdk/bin/java"), &mut root).unwrap();
        check_path(Path::new("jdk/lib/version"), &mut root).unwrap();
        assert!(check_path(Path::new("another-jdk/bin/java"), &mut root).is_err());
    }

    /// Accepts relative links that stay valid when the entire Java tree is moved.
    #[cfg(unix)]
    #[test]
    fn internal_tar_links_survive_moving_the_installation() {
        use std::os::unix::fs::symlink;
        use tempfile::tempdir;

        let temporary = tempdir().unwrap();
        let root = temporary.path().join("jdk");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir(root.join("lib")).unwrap();
        fs::write(root.join("lib/file"), b"link target").unwrap();
        let links = [
            ArchiveLink {
                hard: false,
                path: "jdk/bin/symlink".into(),
                source: "../lib/file".into(),
            },
            ArchiveLink {
                hard: true,
                path: "jdk/bin/hardlink".into(),
                source: "jdk/lib/file".into(),
            },
        ];
        extract_links(temporary.path(), OsStr::new("jdk"), &links).unwrap();
        let installed = temporary.path().join("installed");
        fs::rename(root, &installed).unwrap();
        assert_eq!(fs::read(installed.join("bin/symlink")).unwrap(), b"link target");
        assert_eq!(fs::read(installed.join("bin/hardlink")).unwrap(), b"link target");

        symlink("missing-file", installed.join("bin/dangling")).unwrap();
        let invalid = ArchiveLink {
            hard: false,
            path: "installed/bin/invalid".into(),
            source: "dangling".into(),
        };
        assert!(extract_links(temporary.path(), OsStr::new("installed"), &[invalid]).is_err());
    }
}
