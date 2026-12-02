# Java Updater

[![CI](https://github.com/mlehmannm/java-updater-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/mlehmannm/java-updater-rs/actions/workflows/ci.yml)

## Motivation

I have a bunch of computers (mostly Windows) with a couple of different Java versions to maintain. It is cumbersome to download all new versions on all computers, unpack und replace that Java versions.

## Configuration

_TBW_: describe yaml

### Available variables

Java Updater variables can be referenced as `${NAME}`.

- `JU_CONFIG_ARCH`
- `JU_CONFIG_DIRECTORY`
- `JU_CONFIG_TYPE`
- `JU_CONFIG_VENDOR`
- `JU_CONFIG_VERSION`
- `JU_ARCH`
- `JU_FAMILY`
- `JU_OS`

Operating system environment variables can be referenced as `${env.NAME}`.

### Installation targets

Use a dedicated directory for each Java installation. The updater accepts
missing or empty targets and existing targets with valid Java Updater metadata.
Enabled entries must use distinct, non-nested targets. Run the updater with an
account that controls the target directories and their parents.

The updater stages a verified archive beside the target, under
`.java-updater-work/<target-name>`. The current tree is available for recovery
until the staged tree and its metadata are in place. The configured path can
briefly be unavailable during the switch. An interrupted switch is recovered
on the next normal run. Keep the workspace if a failed update reports that
the previous installation could not be restored.

An enabled installation that fails causes a nonzero process exit code. The
updater finishes the other prepared installations before exiting.
See the [installation replacement decision](docs/adr/0001-recoverable-installation-replacement.md).

## Scheduling (Linux)

_TBW_: cron/systemd

## Scheduling (Windows)

Run as Administrator

```shell
schtasks /create /tn "Update Java Installations" /tr "<path/to/java-updater.exe> --config <path/to/config>" /sc onlogon
```

This will run the Java Updater each time the user logs on.

## Notification

Notification hooks select a backend per entry with `kind: command` or
`kind: native`. Both can be used in the same hook list. Existing entries without
`kind` are treated as commands and produce a deprecation warning identifying the
installation and hook index. Explicit `kind` will become mandatory in a future
release.

External commands are available with the default `notify` feature. On Windows,
this feature also includes native desktop notifications using WinRT, so
`cargo build --release` supports both backends out of the box. On other platforms,
native notifications require the opt-in `native-notify` feature:

```shell
cargo build --release --features native-notify
```

```yaml
on-update:
  - kind: native
    summary: "Java updated"
    body: "${JU_VENDOR_NAME}: ${JU_OLD_VERSION:-n/a} -> ${JU_NEW_VERSION}"
on-success:
  - kind: command
    path: post-update-hook
    args: ["${JU_DIRECTORY}"]
```

Native entries require `summary` and `body`; both support the variables below.
Command entries require `path` and accept optional `args` and `directory`.
Fields from the other backend are rejected. Selecting `native` without compiled
support is a configuration error. On Windows, build with
`--no-default-features --features azul,eclipse` to omit notification support.
Native notifications are sent only for configured `kind: native` hooks.

See `tests/java-updater-linux.yml` and `tests/java-updater-windows.yml` for external
commands, and `tests/java-updater-native.yml` for a runnable native notification example. YAML
anchors can share notification definitions between installations.

Delivery errors are logged and do not change the installation outcome. Native
notifications require access to the user's desktop notification service (a session
bus and notification daemon on Linux). Headless or scheduled execution may not
have that access, and desktop settings can suppress notifications. On Windows, the first native notification in each run automatically registers
`mlehmannm.JavaUpdater` under
`HKEY_CURRENT_USER\Software\Classes\AppUserModelId` with the display name
**Java Updater**. Its embedded icon is saved to
`%LOCALAPPDATA%\JavaUpdater\notification-icon.ico`. This needs no installer,
PowerShell, Start Menu shortcut, or administrator rights; only the executable
needs to be distributed. Runs without native notifications do not register it.
The registration and icon persist after exit so Windows can display notification
history, and are refreshed as needed on later runs. Moving the executable does
not invalidate the icon path. To remove this data permanently, delete the
`mlehmannm.JavaUpdater` registry subkey and the icon file manually.
Registration failures are logged as notification errors; installation processing
continues. Notification clicks do not launch Java Updater.

An update invokes both `on-update` and `on-success`; configure one of them for a
single desktop notification. Successful dry runs do not invoke these hooks;
failure hooks retain their existing behavior, including failures during dry runs.

### Common variables

Java Updater variables can be referenced as `${NAME}` in notify command configuration. Operating system environment variables can be referenced as `${env.NAME}`.

All common variables will also be made available to the executed program via its environment.

- `JU_ARCH`
- `JU_CONFIG_ARCH`
- `JU_CONFIG_DIRECTORY`
- `JU_CONFIG_TYPE`
- `JU_CONFIG_VENDOR`
- `JU_CONFIG_VERSION`
- `JU_DIRECTORY`
- `JU_FAMILY`
- `JU_OS`
- `JU_TYPE`
- `JU_VENDOR_ID`
- `JU_VENDOR_NAME`

### on-failure

Additionally to the common variables, the following variables will be made available as well:

- `JU_ERROR`
- `JU_OLD_VERSION` (only set, when available)

### on-success (runs always even if no update happened)

Additionally to the common variables, the following variables will be made available as well:

- `JU_NEW_VERSION`
- `JU_OLD_VERSION` (only set, when available)

### on-update (runs only when an update happened)

Additionally to the common variables, the following variables will be made available as well:

- `JU_NEW_VERSION`
- `JU_OLD_VERSION` (only set, when available)
