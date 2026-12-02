//! Exercises the exit status of the compiled updater.

use std::fs;
use std::process::Command;
use tempfile::tempdir;

/// A real installation failure reaches the process exit code and leaves the target intact.
#[cfg(any(feature = "azul", feature = "eclipse"))]
#[test]
fn rejected_installation_returns_failure() {
    let directory = tempdir().unwrap();
    let target = directory.path().join("java");
    fs::create_dir(&target).unwrap();
    let marker = target.join("keep.txt");
    fs::write(&marker, b"unmanaged file").unwrap();
    let config = directory.path().join("test.yml");
    let vendor = if cfg!(feature = "azul") { "azul" } else { "eclipse" };
    fs::write(
        &config,
        format!("installations:\n  - vendor: {vendor}\n    directory: java\n    type: jdk\n    version: 21\n"),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_java-updater")).arg("--config").arg(config).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("refusing to replace nonempty unmanaged directory"));
    assert_eq!(fs::read(&marker).unwrap(), b"unmanaged file");
}
