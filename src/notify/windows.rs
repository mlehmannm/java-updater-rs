//! Per-user notification identity for the portable Windows executable.

use anyhow::Result as AnyResult;
use anyhow::{Context, anyhow};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri_winrt_notification::{Duration, Toast};

const APP_ID: &str = "mlehmannm.JavaUpdater";
const DISPLAY_NAME: &str = "Java Updater";
const ICON: &[u8] = include_bytes!("../../res/exe.ico");

// Installations run on several threads. Publish the icon and registration once,
// before any thread sends a notification. A failed attempt is retried next run.
static REGISTRATION: OnceLock<Result<(), String>> = OnceLock::new();

/// Registers the portable identity and displays a Windows toast under that identity.
pub(super) fn show_notification(summary: &str, body: &str) -> AnyResult<()> {
    REGISTRATION
        .get_or_init(|| register_identity().map_err(|error| format!("{error:#}")))
        .as_ref()
        .map_err(|error| anyhow!("failed to register Windows notification identity: {error}"))?;
    // Use the same WinRT implementation and defaults as the previous notify-rust adapter.
    Toast::new(APP_ID)
        .duration(Duration::Short)
        .sound(None)
        .text1("")
        .text2(body)
        .title(summary)
        .show()?;

    Ok(())
}

/// Registers the application name and icon for the current Windows user.
fn register_identity() -> AnyResult<()> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
    let directory = PathBuf::from(local_app_data).join("JavaUpdater");
    anyhow::ensure!(directory.is_absolute(), "LOCALAPPDATA must be an absolute path");
    let icon = ensure_icon(&directory)?;
    let key = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
        .context("failed to create per-user application identity")?;
    key.set_string("DisplayName", DISPLAY_NAME)?;
    key.set_string("IconBackgroundColor", "0")?;

    // Preserve non-ASCII Windows profile paths without lossy conversion.
    key.set_hstring("IconUri", &icon.as_path().into())?;

    Ok(())
}

/// Creates or repairs the embedded notification icon on disk.
fn ensure_icon(directory: &Path) -> AnyResult<PathBuf> {
    fs::create_dir_all(directory).context("failed to create notification icon directory")?;
    let icon = directory.join("notification-icon.ico");
    if fs::read(&icon).is_ok_and(|bytes| bytes == ICON) {
        return Ok(icon);
    }

    // Publish a complete file so parallel updater processes cannot see a
    // partially written icon. Each process has its own temporary filename.
    let temporary = directory.join(format!("notification-icon-{}.tmp", std::process::id()));
    fs::write(&temporary, ICON).context("failed to write embedded notification icon")?;
    if let Err(error) = fs::rename(&temporary, &icon) {
        let _ = fs::remove_file(&temporary);

        return Err(error).context("failed to publish notification icon");
    }

    Ok(icon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    /// Creates the embedded icon, reuses matching content, and repairs damaged content.
    #[test]
    fn embedded_icon_is_created_reused_and_repaired() {
        let temporary = tempdir().unwrap();
        let directory = temporary.path().join("profile with spaces").join("JavaUpdater");
        let icon = ensure_icon(&directory).unwrap();
        assert_eq!(fs::read(&icon).unwrap(), ICON);
        assert_eq!(ensure_icon(&directory).unwrap(), icon);
        fs::write(&icon, b"incomplete icon").unwrap();
        assert_eq!(ensure_icon(&directory).unwrap(), icon);
        assert_eq!(fs::read(&icon).unwrap(), ICON);
    }
}
