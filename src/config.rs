//! Configuration.
//!
//! This module contains the configuration read from a YAML file.

use crate::vars::*;
use anyhow::Result as AnyResult;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::env;
use std::fmt;
use std::fmt::Debug;
use std::fs::File;
use std::marker::PhantomData;
use std::path::Path;
use std::rc::Rc;
#[cfg(feature = "notify")]
use yaml_serde::Mapping;
use yaml_serde::{Deserializer as YamlDeserializer, Value as YamlValue};

/// Name of the default configuration file.
pub(crate) const CONFIG_FILENAME: &str = "java-updater.yml";

/// The struct that holds the configuration loaded from a YAML file.
#[derive(Debug, Deserialize)]
pub(crate) struct Config {
    /// List with installation configurations.
    #[serde(default)]
    pub(crate) installations: Vec<InstallationConfig>,
}

impl Config {
    /// Locations of command hooks using the deprecated implicit kind.
    #[cfg(feature = "notify")]
    fn legacy_notification_locations(&self) -> Vec<String> {
        let mut locations = Vec::new();
        for (installation_index, installation) in self.installations.iter().enumerate() {
            for (hook, entries) in [
                ("on-failure", &installation.on_failure),
                ("on-success", &installation.on_success),
                ("on-update", &installation.on_update),
            ] {
                for (entry_index, entry) in entries.iter().enumerate() {
                    if matches!(entry, NotificationConfig::Command { implicit_kind: true, .. }) {
                        locations.push(format!("installations[{installation_index}].{hook}[{entry_index}]"));
                    }
                }
            }
        }

        locations
    }

    /// Loads the configuration from the given filename.
    #[tracing::instrument(err, level = "trace")]
    pub(crate) fn load_from_file<P>(filename: P) -> AnyResult<Self>
    where
        P: AsRef<Path> + Debug,
    {
        let config_file = File::open(filename)?;

        let de = YamlDeserializer::from_reader(config_file);
        let value = YamlValue::deserialize(de)?;
        let config: Config = yaml_serde::from_value(value)?;

        #[cfg(feature = "notify")]
        for location in config.legacy_notification_locations() {
            tracing::warn!(%location, "missing notification kind; assuming command. Explicit kind will become mandatory in a future release; add kind: command");
        }

        Ok(config)
    }
}

/// The configuration for an installation.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstallationConfig {
    /// The architecture of the installation.
    #[serde(default = "installation_architecture_default")]
    pub(crate) architecture: String,

    /// The directory of the installation.
    pub(crate) directory: String,

    /// Whether the installation is enabled.
    #[serde(default = "installation_enabled_default")]
    pub(crate) enabled: bool,

    /// The notifications delivered on failure.
    #[cfg(feature = "notify")]
    #[serde(default, rename = "on-failure")]
    pub(crate) on_failure: Vec<NotificationConfig>,

    /// The notifications delivered on success.
    #[cfg(feature = "notify")]
    #[serde(default, rename = "on-success")]
    pub(crate) on_success: Vec<NotificationConfig>,

    /// The notifications delivered on update.
    #[cfg(feature = "notify")]
    #[serde(default, rename = "on-update")]
    pub(crate) on_update: Vec<NotificationConfig>,

    /// The package type of the installation (JDK or JRE).
    #[serde(rename = "type")]
    pub(crate) package_type: String,

    /// The vendor of the installation (Azul, Eclipse, etc.)
    pub(crate) vendor: String,

    /// The major version of the installation (17, 21, etc.)
    #[serde(deserialize_with = "installation_version_deser")]
    pub(crate) version: String,
}

// Returns the default value for [InstallationConfig::architecture].
#[doc(hidden)]
#[inline]
fn installation_architecture_default() -> String {
    env::consts::ARCH.to_string()
}

// Returns the default value for [InstallationConfig::enabled].
#[doc(hidden)]
#[inline]
fn installation_enabled_default() -> bool {
    true
}

// Deserializes the field [InstallationConfig::version] from either unsigned integer or string.
// see https://serde.rs/string-or-struct.html
#[doc(hidden)]
fn installation_version_deser<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    /// Visitor accepting either a numeric or textual Java version.
    struct UintOrString(
        /// Marks the string value produced by this visitor.
        PhantomData<fn() -> String>,
    );

    impl Visitor<'_> for UintOrString {
        type Value = String;

        /// Describes the accepted Java version representations.
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("unsigned integer or string")
        }

        /// Accepts a Java version supplied as a string.
        fn visit_str<E>(self, value: &str) -> Result<String, E>
        where
            E: de::Error,
        {
            Ok(value.to_string())
        }

        /// Converts a numeric Java version into a string.
        fn visit_u64<E>(self, value: u64) -> Result<String, E>
        where
            E: de::Error,
        {
            Ok(value.to_string())
        }
    }

    deserializer.deserialize_any(UintOrString(PhantomData))
}

impl InstallationConfig {
    /// Returns [`Installation::directory`] where all known variables are expanded.
    pub(crate) fn expand_directory(config: &Rc<Self>) -> String {
        // setup variable resolver(s) and expander
        let env_var_resolver = PrefixedVarResolver::new("env.", Rc::new(OsEnvVarResolver));
        let var_resolvers: Vec<Rc<dyn VarResolver>> = vec![config.clone(), Rc::new(env_var_resolver), Rc::new(RustEnvVarResolver), Rc::new(AsIsVarResolver)];
        let var_expander = VarExpander::new(var_resolvers);

        // expand all known variables and leave unknown variables as-is
        let directory = &config.directory;

        var_expander.expand(directory).unwrap_or(Cow::Borrowed(directory)).to_string()
    }
}

impl VarResolver for InstallationConfig {
    /// Resolves a variable name through this resolver.
    fn resolve_var(&self, var_name: &str) -> Result<String, VarError> {
        let value = match var_name {
            "JU_CONFIG_ARCH" => &self.architecture,
            "JU_CONFIG_DIRECTORY" => &self.directory,
            "JU_CONFIG_TYPE" => &self.package_type,
            "JU_CONFIG_VENDOR" => &self.vendor,
            "JU_CONFIG_VERSION" => &self.version,
            _ => return Err(VarError::NotPresent(var_name.to_owned())),
        };

        Ok(value.clone())
    }
}

/// A command hook or native desktop notification.
#[cfg(feature = "notify")]
#[derive(Clone, Debug)]
pub(crate) enum NotificationConfig {
    /// Starts an external hook command.
    Command {
        /// Configuration used to perform this operation.
        config: NotifyCommandConfig,

        /// Whether a legacy hook omitted its notification kind.
        implicit_kind: bool,
    },
    #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
    /// Delivers a notification through the native desktop backend.
    Native(
        /// Desktop notification text before variable expansion.
        NativeNotificationConfig,
    ),
}

#[cfg(feature = "notify")]
impl<'de> Deserialize<'de> for NotificationConfig {
    /// Parses a notification and dispatches by its declared kind.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut fields = Mapping::deserialize(deserializer)?;
        let kind = fields.remove(YamlValue::String("kind".into()));
        let implicit_kind = kind.is_none();
        let kind = match kind {
            None => "command".to_owned(),
            Some(YamlValue::String(kind)) => kind,
            Some(_) => return Err(de::Error::custom("notification kind must be a string")),
        };
        let value = YamlValue::Mapping(fields);

        match kind.as_str() {
            "command" => Ok(Self::Command {
                config: yaml_serde::from_value(value).map_err(de::Error::custom)?,
                implicit_kind,
            }),
            #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
            "native" => yaml_serde::from_value(value).map(Self::Native).map_err(de::Error::custom),
            #[cfg(not(any(target_os = "windows", feature = "native-notify")))]
            "native" => Err(de::Error::custom("native notifications require the native-notify Cargo feature")),
            _ => Err(de::Error::custom(format!("unknown notification kind '{kind}'; expected command or native"))),
        }
    }
}

/// Text for a native desktop notification, expanded before delivery.
#[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeNotificationConfig {
    /// Notification message.
    pub(crate) body: String,

    /// Single-line notification title.
    pub(crate) summary: String,
}

/// The configuration for a notify command.
#[cfg(feature = "notify")]
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotifyCommandConfig {
    /// The arguments for the executable.
    #[serde(default)]
    pub(crate) args: Vec<String>,

    /// The optional working directory for the executable.
    pub(crate) directory: Option<String>,

    /// The path to the executable.
    pub(crate) path: String,
}

#[cfg(test)]
mod tests {

    use super::*;
    use std::borrow::Cow;
    use std::env;
    use std::fs;
    #[cfg(feature = "notify")]
    use std::path::Path;
    use std::rc::Rc;
    use tempfile::tempdir;
    use test_log::test;

    /// Rejects misspelled installation fields through the file-loading path.
    #[test]
    fn load_rejects_unknown_installation_fields() {
        let directory = tempdir().unwrap();
        let filename = directory.path().join(CONFIG_FILENAME);
        fs::write(
            &filename,
            "installations:\n  - vendor: azul\n    directory: tmp/java\n    type: jdk\n    version: 21\n    architectures: x64\n",
        )
        .unwrap();

        let error = Config::load_from_file(&filename).unwrap_err();

        assert!(error.to_string().contains("unknown field"));
    }

    /// Accepts explicit command hooks and locates legacy hooks without a kind.
    #[cfg(feature = "notify")]
    #[test]
    fn notification_commands_and_legacy_locations() {
        let yaml = r#"
installations:
  - vendor: azul
    directory: tmp/java
    type: jdk
    version: 21
    on-failure:
      - path: legacy-tool
    on-success:
      - kind: command
        path: explicit-tool
        args: ["${JU_DIRECTORY}"]
        directory: "${env.windir}"
"#;
        let config: Config = yaml_serde::from_str(yaml).unwrap();
        assert_eq!(config.legacy_notification_locations(), ["installations[0].on-failure[0]"]);
        let (command, implicit_kind) = match &config.installations[0].on_success[0] {
            NotificationConfig::Command { config, implicit_kind } => (config, implicit_kind),
            #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
            NotificationConfig::Native(_) => panic!("expected command"),
        };
        assert!(!implicit_kind);
        assert_eq!(command.path, "explicit-tool");
        assert_eq!(command.args, ["${JU_DIRECTORY}"]);
        assert_eq!(command.directory.as_deref(), Some("${env.windir}"));
    }

    /// Rejects invalid notification kinds and incompatible hook fields.
    #[cfg(feature = "notify")]
    #[test]
    fn notification_rejects_invalid_entries() {
        for yaml in [
            "kind: unknown\npath: tool",
            "kind: null\npath: tool",
            "kind: 42\npath: tool",
            "kind: command\nsummary: invalid",
            "kind: command\npath: tool\nbody: invalid",
            "path: tool\nargs: invalid",
            "kind: command\nargs: []",
            "kind: native\nsummary: title\nbody: text\npath: tool",
        ] {
            assert!(yaml_serde::from_str::<NotificationConfig>(yaml).is_err(), "accepted {yaml}");
        }
    }

    /// Explains the feature required to enable native notifications.
    #[cfg(all(feature = "notify", not(any(target_os = "windows", feature = "native-notify"))))]
    #[test]
    fn native_notification_requires_feature() {
        let error = yaml_serde::from_str::<NotificationConfig>("kind: native\nsummary: title\nbody: text").unwrap_err();
        assert!(error.to_string().contains("native-notify Cargo feature"));
    }

    /// Resolves aliased native hooks and rejects incomplete notification text.
    #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
    #[test]
    fn native_fixture_supports_aliases() {
        let filename = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/java-updater-native.yml");
        let config = Config::load_from_file(filename).unwrap();
        assert_eq!(config.legacy_notification_locations(), [] as [String; 0]);
        let installation = &config.installations[0];
        assert!(matches!(&installation.on_failure[0], NotificationConfig::Native(_)));
        let NotificationConfig::Native(native) = &installation.on_update[0] else {
            panic!("expected native");
        };
        assert_eq!(native.summary, "Java updated");
        assert!(native.body.contains("${JU_NEW_VERSION}"));
        assert_eq!(installation.on_update.len(), 1);
        assert_eq!(installation.on_success.len(), 1);
        let NotificationConfig::Native(success) = &installation.on_success[0] else {
            panic!("expected native success notification");
        };
        assert_eq!(success.summary, "Java check completed");
        assert!(success.body.contains("${JU_NEW_VERSION}"));
        for yaml in [
            "kind: native\nsummary: title",
            "kind: native\nbody: text",
            "kind: native\nsummary: title\nbody: text\nargs: []",
        ] {
            assert!(yaml_serde::from_str::<NotificationConfig>(yaml).is_err());
        }
    }

    /// Preserves the order of native notifications and command hooks.
    #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
    #[test]
    fn mixed_notification_hooks() {
        let yaml = r#"
vendor: eclipse
directory: tmp/java
type: jdk
version: 21
on-update:
  - kind: native
    summary: Java updated
    body: "${JU_NEW_VERSION}"
  - kind: command
    path: post-update-hook
    args: ["${JU_DIRECTORY}"]
"#;
        let config: InstallationConfig = yaml_serde::from_str(yaml).unwrap();
        assert_eq!(config.on_update.len(), 2);
        assert!(matches!(&config.on_update[0], NotificationConfig::Native(_)));
        assert!(matches!(&config.on_update[1], NotificationConfig::Command { implicit_kind: false, .. }));
    }

    /// Accepts an unsigned integer as the configured Java version.
    #[test]
    fn parse_version_as_uint() {
        let config = r"
          vendor: azul
          architecture: i686
          directory: tmp/azul/x86/8
          type: jdk
          version: 8
        ";
        let config: InstallationConfig = yaml_serde::from_str(config).unwrap();
        assert_eq!("8", config.version);
    }

    /// Accepts a quoted string as the configured Java version.
    #[test]
    fn parse_version_as_string() {
        let config = r#"
          vendor: azul
          architecture: i686
          directory: tmp/azul/x86/8
          type: jdk
          version: "8"
        "#;
        let config: InstallationConfig = yaml_serde::from_str(config).unwrap();
        assert_eq!("8", config.version);
    }

    /// Expands installation directories while preserving unknown placeholders.
    #[test]
    fn expand_directory() {
        let architecture = env::consts::ARCH.to_string();
        let os = env::consts::OS.to_string();
        let directory = "${JU_CONFIG_ARCH}/${JU_CONFIG_TYPE}/${JU_CONFIG_VENDOR}/${JU_CONFIG_VERSION}/${JU_OS}/${JU_UNSUPPORTED}".to_string();
        let config = InstallationConfig {
            architecture: architecture.clone(),
            directory: directory.clone(),
            package_type: "jdk".to_string(),
            vendor: "eclipse".to_string(),
            version: "17".to_string(),
            ..Default::default()
        };
        let config = Rc::new(config);
        let actual = InstallationConfig::expand_directory(&config);
        let expected = format!("{architecture}/jdk/eclipse/17/{os}/${{JU_UNSUPPORTED}}");
        assert_eq!(expected, actual);
    }

    /// Exposes configured installation values to variable resolvers.
    #[test]
    fn resolve_vars() {
        let architecture = env::consts::ARCH.to_string();
        let directory = "${JU_CONFIG_ARCH}/${JU_CONFIG_TYPE}/${JU_CONFIG_VENDOR}/${JU_CONFIG_VERSION}/${JU_OS}".to_string();
        let package_type = "jdk".to_string();
        let vendor = "eclipse".to_string();
        let version = "17".to_string();
        let config = InstallationConfig {
            architecture: architecture.clone(),
            directory: directory.clone(),
            package_type: package_type.clone(),
            vendor: vendor.clone(),
            version: version.clone(),
            ..Default::default()
        };
        assert_eq!(Ok(architecture), config.resolve_var("JU_CONFIG_ARCH"));
        assert_eq!(Ok(package_type), config.resolve_var("JU_CONFIG_TYPE"));
        assert_eq!(Ok(directory), config.resolve_var("JU_CONFIG_DIRECTORY"));
        assert_eq!(Ok(vendor), config.resolve_var("JU_CONFIG_VENDOR"));
        assert_eq!(Ok(version), config.resolve_var("JU_CONFIG_VERSION"));
    }

    /// Expands installation values together with explicitly registered variables.
    #[test]
    fn expand_vars() {
        let architecture = env::consts::ARCH.to_string();
        let os = env::consts::OS.to_string();
        let directory = "${JU_CONFIG_ARCH}/${JU_CONFIG_TYPE}/${JU_CONFIG_VENDOR}/${JU_CONFIG_VERSION}/${JU_OS}".to_string();
        let package_type = "jdk".to_string();
        let vendor = "eclipse".to_string();
        let version = "17".to_string();
        let expanded_directory = format!("{architecture}/{package_type}/{vendor}/{version}/{os}");
        let config = InstallationConfig {
            architecture: architecture.clone(),
            directory: directory.clone(),
            package_type: package_type.clone(),
            vendor: vendor.clone(),
            version: version.clone(),
            ..Default::default()
        };

        let mut simple_var_resolver = SimpleVarResolver::new();
        simple_var_resolver.insert("JU_OS", os);
        let var_resolvers: Vec<Rc<dyn VarResolver>> = vec![Rc::new(simple_var_resolver), Rc::new(config)];
        let var_expander = VarExpander::new(var_resolvers);

        assert_eq!(Ok(architecture), var_expander.expand("${JU_CONFIG_ARCH}").map(Cow::into_owned));
        assert_eq!(Ok(package_type), var_expander.expand("${JU_CONFIG_TYPE}").map(Cow::into_owned));
        assert_eq!(Ok(expanded_directory), var_expander.expand("${JU_CONFIG_DIRECTORY}").map(Cow::into_owned));
        assert_eq!(Ok(vendor), var_expander.expand("${JU_CONFIG_VENDOR}").map(Cow::into_owned));
        assert_eq!(Ok(version), var_expander.expand("${JU_CONFIG_VERSION}").map(Cow::into_owned));
    }

    /// Expected command hook values in a configuration fixture.
    #[cfg(feature = "notify")]
    #[derive(Debug, PartialEq)]
    struct FixtureCommand {
        /// Arguments passed to the hook executable.
        args: Vec<String>,

        /// Configured installation or hook working directory.
        directory: Option<String>,

        /// Filesystem location or executable path used by this operation.
        path: String,
    }

    /// Expected installation values in a configuration fixture.
    #[cfg(feature = "notify")]
    #[derive(Debug, PartialEq)]
    struct FixtureInstallation {
        /// Configured target CPU architecture.
        architecture: String,

        /// Configured installation or hook working directory.
        directory: String,

        /// Whether this installation participates in updates.
        enabled: bool,

        /// Installation directory after variable expansion.
        expanded_directory: String,

        /// Hooks invoked when installation processing fails.
        on_failure: Vec<FixtureCommand>,

        /// Hooks invoked after successful installation processing.
        on_success: Vec<FixtureCommand>,

        /// Hooks invoked after installing a different Java version.
        on_update: Vec<FixtureCommand>,

        /// Requested Java package kind, such as JDK or JRE.
        package_type: String,

        /// Vendor responsible for this Java installation.
        vendor: String,

        /// Java version requested or returned by the vendor.
        version: String,
    }

    /// Extracts command configuration for fixture comparisons.
    #[cfg(feature = "notify")]
    fn fixture_command(notification: &NotificationConfig) -> FixtureCommand {
        let command = match notification {
            NotificationConfig::Command { config, .. } => config,
            #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
            NotificationConfig::Native(_) => panic!("expected command fixture"),
        };

        FixtureCommand {
            args: command.args.clone(),
            directory: command.directory.clone(),
            path: command.path.clone(),
        }
    }

    /// Builds the expected failure hook for an installation fixture.
    #[cfg(feature = "notify")]
    fn notify_failure_command(path: &str, directory: Option<&str>) -> FixtureCommand {
        FixtureCommand {
            args: vec![
                "failed".to_string(),
                "${JU_ERROR}\n${JU_DIRECTORY} [${JU_VENDOR_NAME} (${JU_VENDOR_ID})]".to_string(),
            ],
            directory: directory.map(str::to_string),
            path: path.to_string(),
        }
    }

    /// Builds the expected update hook for an installation fixture.
    #[cfg(feature = "notify")]
    fn notify_update_command(path: &str, directory: Option<&str>) -> FixtureCommand {
        FixtureCommand {
            args: vec![
                "updated".to_string(),
                "${JU_OLD_VERSION:-n/a} -> ${JU_NEW_VERSION}\n${JU_DIRECTORY} [${JU_VENDOR_NAME} (${JU_VENDOR_ID})]".to_string(),
            ],
            directory: directory.map(str::to_string),
            path: path.to_string(),
        }
    }

    /// Builds the expected PowerShell hook for a Windows fixture.
    #[cfg(feature = "notify")]
    fn powershell_command(script: &str) -> FixtureCommand {
        FixtureCommand {
            args: vec![script.to_string()],
            directory: None,
            path: "powershell.exe".to_string(),
        }
    }

    /// Loads installation fixtures and expands their directory variables.
    #[cfg(feature = "notify")]
    fn fixture_installations(filename: &str) -> Vec<FixtureInstallation> {
        let filename = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(filename);
        let config = Config::load_from_file(filename).unwrap();

        config
            .installations
            .into_iter()
            .map(|config| {
                let config = Rc::new(config);
                let expanded_directory = InstallationConfig::expand_directory(&config);
                FixtureInstallation {
                    architecture: config.architecture.clone(),
                    directory: config.directory.clone(),
                    enabled: config.enabled,
                    expanded_directory,
                    on_failure: config.on_failure.iter().map(fixture_command).collect(),
                    on_success: config.on_success.iter().map(fixture_command).collect(),
                    on_update: config.on_update.iter().map(fixture_command).collect(),
                    package_type: config.package_type.clone(),
                    vendor: config.vendor.clone(),
                    version: config.version.clone(),
                }
            })
            .collect()
    }

    /// Loads the Linux fixture with its expected installations and command hooks.
    #[cfg(feature = "notify")]
    #[test]
    fn linux_fixture_contents() {
        let architecture = env::consts::ARCH;
        let notify_failure = notify_failure_command("notify-send", None);
        let notify_update = notify_update_command("notify-send", None);
        let expected = vec![
            FixtureInstallation {
                architecture: "i686".to_string(),
                directory: "tmp/${JU_CONFIG_VENDOR}/x86/${JU_CONFIG_VERSION}".to_string(),
                enabled: true,
                expanded_directory: "tmp/azul/x86/8".to_string(),
                on_failure: vec![notify_failure_command("notify-send", None)],
                on_success: vec![],
                on_update: vec![notify_update_command("notify-send", None)],
                package_type: "jdk".to_string(),
                vendor: "azul".to_string(),
                version: "8".to_string(),
            },
            FixtureInstallation {
                architecture: architecture.to_string(),
                directory: "tmp/${JU_CONFIG_VENDOR}/${JU_CONFIG_ARCH}/${JU_CONFIG_VERSION}".to_string(),
                enabled: true,
                expanded_directory: format!("tmp/eclipse/{architecture}/17"),
                on_failure: vec![notify_failure],
                on_success: vec![],
                on_update: vec![notify_update],
                package_type: "jdk".to_string(),
                vendor: "eclipse".to_string(),
                version: "17".to_string(),
            },
        ];
        assert_eq!(expected, fixture_installations("java-updater-linux.yml"));
    }

    /// Loads the Windows fixture with its expected installations and command hooks.
    #[cfg(feature = "notify")]
    #[test]
    fn windows_fixture_contents() {
        let architecture = env::consts::ARCH;
        let notify_send = r"D:\dev\src\notify-send\notify-send.exe";
        let notify_dir = Some("${env.windir}");
        let expected = vec![
            FixtureInstallation {
                architecture: "i686".to_string(),
                directory: "tmp/${JU_CONFIG_VENDOR}/x86/${JU_CONFIG_VERSION}".to_string(),
                enabled: true,
                expanded_directory: "tmp/azul/x86/8".to_string(),
                on_failure: vec![notify_failure_command(notify_send, notify_dir)],
                on_success: vec![],
                on_update: vec![notify_update_command(notify_send, notify_dir)],
                package_type: "jdk".to_string(),
                vendor: "azul".to_string(),
                version: "8".to_string(),
            },
            FixtureInstallation {
                architecture: architecture.to_string(),
                directory: "tmp/${JU_CONFIG_VENDOR}/${JU_CONFIG_ARCH}/${JU_CONFIG_VERSION}".to_string(),
                enabled: true,
                expanded_directory: format!("tmp/eclipse/{architecture}/17"),
                on_failure: vec![notify_failure_command(notify_send, notify_dir)],
                on_success: vec![
                    powershell_command("[System.Environment]::SetEnvironmentVariable('JAVA_HOME_${JU_CONFIG_VERSION}', '${JU_DIRECTORY}', 'User')"),
                    powershell_command("[System.Environment]::SetEnvironmentVariable('JAVA_HOME', '${JU_DIRECTORY}', 'User')"),
                ],
                on_update: vec![notify_update_command(notify_send, notify_dir)],
                package_type: "jdk".to_string(),
                vendor: "eclipse".to_string(),
                version: "17".to_string(),
            },
            FixtureInstallation {
                architecture: architecture.to_string(),
                directory: "tmp/${JU_CONFIG_VENDOR}/${JU_CONFIG_ARCH}/${JU_CONFIG_VERSION}".to_string(),
                enabled: true,
                expanded_directory: format!("tmp/eclipse/{architecture}/21"),
                on_failure: vec![notify_failure_command(notify_send, notify_dir)],
                on_success: vec![powershell_command(
                    "[System.Environment]::SetEnvironmentVariable('JAVA_HOME_${JU_CONFIG_VERSION}', '${JU_DIRECTORY}', 'User')",
                )],
                on_update: vec![notify_update_command(notify_send, notify_dir)],
                package_type: "jdk".to_string(),
                vendor: "eclipse".to_string(),
                version: "21".to_string(),
            },
        ];
        assert_eq!(expected, fixture_installations("java-updater-windows.yml"));
    }
}
