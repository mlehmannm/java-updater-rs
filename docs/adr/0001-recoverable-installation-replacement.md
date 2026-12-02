# 0001 - Recoverable Java installation replacement

- Status: Proposed
- Created: 2026-11-30

## Context

The updater replaces Java under paths used by scripts, schedulers, and `JAVA_HOME`. A failure while deleting or moving individual entries can leave both the executable and the updater metadata inconsistent. Concurrent runs can also attempt to replace the same installation.

## Decision

Use a workspace beside each target, on the same filesystem. Hold an OS file lock during an update and prepare the verified Java tree and its metadata together. Rename the current installation to a backup, then rename the prepared tree to the configured path. Restore the backup if publication fails. On the next run, recover an interrupted switch before checking for updates.

Require an absent or empty target or a directory with valid updater metadata. Preserve the existing metadata location and format for installations managed by earlier versions.

## Alternatives considered

- Moving individual files in place makes recovery depend on tracking each partial change.
- Switching a symlink or junction to a versioned directory changes the directory contract and requires platform-specific link handling.

## Consequences

The configured Java path briefly disappears between renames. The staged and previous trees need space on the same filesystem. A running Java process can prevent a rename on Windows. The backup remains available when immediate recovery is blocked.

## Open questions

None.

## References

- [Installation targets and recovery](../../README.md#installation-targets)
- [Installation switch](../../src/target.rs)
