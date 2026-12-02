//! Runs the shared installation lifecycle for all supported vendors.

use crate::config::InstallationConfig;
use crate::meta::Metadata;
#[cfg(feature = "notify")]
use crate::notify::*;
use crate::package;
use crate::target::{self, Target};
use crate::terminal::{ATTENTION_COLOR, INFO_COLOR, PATH_COLOR};
#[cfg(feature = "notify")]
use crate::vars::*;
use crate::vendor::Vendor;
#[cfg(feature = "notify")]
use anyhow::Error as AnyError;
use anyhow::{Context, Result};
use semver::Version;
#[cfg(feature = "notify")]
use std::env;
use std::path::PathBuf;
#[cfg(feature = "notify")]
use std::rc::Rc;
#[cfg(feature = "notify")]
use tracing::{trace, warn};

/// A configured installation and its resolved filesystem target.
pub(crate) struct Installation {
    /// User settings and any notification commands.
    pub(crate) config: InstallationConfig,

    /// Display path also passed to existing notification hooks.
    pub(crate) path: PathBuf,

    /// Normalized path used for filesystem operations and locking.
    pub(crate) resolved: PathBuf,

    /// Selected vendor supplying the Java archive.
    pub(crate) vendor: Vendor,
}

impl Installation {
    /// Processes this installation, reporting its result and firing the configured hooks.
    pub(crate) fn setup(&self, dry_run: bool) -> Result<()> {
        let path = PATH_COLOR.paint(self.path.to_string_lossy());
        let mut old_version = None;
        let (version, updated) = match self.setup_inner(dry_run, &mut old_version) {
            Ok(result) => result,
            Err(error) => {
                #[cfg(feature = "notify")]
                self.notify_on_failure(old_version.as_ref(), &error);

                return Err(error).with_context(|| format!("failed to process installation at {path}"));
            }
        };
        let version_display = INFO_COLOR.paint(version.to_string());
        let versions = if updated {
            let old = INFO_COLOR.paint(old_version.as_ref().map_or_else(|| "n/a".to_owned(), ToString::to_string));
            format!("{old} → {version_display}")
        } else {
            version_display.to_string()
        };

        if dry_run {
            let not = ATTENTION_COLOR.paint("NOT");
            println!("dry-run: {not} processing installation at {path} [{versions}]");
        } else {
            println!("Processed installation at {path} [{versions}]");
            #[cfg(feature = "notify")]
            {
                if updated {
                    self.notify_on_update(old_version.as_ref(), &version);
                }
                self.notify_on_success(old_version.as_ref(), &version);
            }
        }

        Ok(())
    }

    /// Locks and recovers the target, compares versions, and applies the verified package.
    fn setup_inner(&self, dry_run: bool, old_version: &mut Option<Version>) -> Result<(Version, bool)> {
        let target = if dry_run { None } else { Some(Target::open(&self.resolved)?) };
        let current = target::read_metadata(&self.resolved)?;
        *old_version = current.as_ref().map(|metadata| metadata.version.clone());
        let path = PATH_COLOR.paint(self.path.to_string_lossy());
        let old = INFO_COLOR.paint(old_version.as_ref().map_or_else(|| "n/a".to_owned(), ToString::to_string));
        println!("Processing installation at {path} [{old}]");

        let client = package::client()?;
        let latest = self.vendor.query(&self.config, &client)?;
        if let Some(current) = current
            && current.vendor == self.vendor.id()
            && current.version >= latest.version
            && current.checksum.eq_ignore_ascii_case(&latest.checksum)
            && target::verify_java(&self.resolved).is_ok()
        {
            return Ok((current.version, false));
        }
        if let Some(target) = target {
            let metadata = Metadata::new(self.vendor.id(), latest.version.clone(), &latest.checksum);
            let archive = latest.download(&client, &target.workspace)?;
            target.install(&archive, &metadata)?;
        }

        Ok((latest.version, true))
    }

    // Notify in case of failure.
    #[cfg(feature = "notify")]
    #[tracing::instrument(level = "trace", skip(self))]
    fn notify_on_failure(&self, old: Option<&Version>, err: &AnyError) {
        if self.config.on_failure.is_empty() {
            return;
        }

        let path = self.path.to_string_lossy();

        // setup variable resolver(s)
        let mut simple_var_resolver = SimpleVarResolver::new();
        simple_var_resolver.insert(ENV_JU_ARCH, env::consts::ARCH);
        simple_var_resolver.insert(ENV_JU_CONFIG_ARCH, self.config.architecture.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_DIRECTORY, self.config.directory.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VENDOR, self.config.vendor.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VERSION, self.config.version.clone());
        simple_var_resolver.insert(ENV_JU_DIRECTORY, path.to_string());
        simple_var_resolver.insert(ENV_JU_ERROR, err.to_string());
        simple_var_resolver.insert(ENV_JU_FAMILY, env::consts::FAMILY);
        if let Some(old) = old {
            simple_var_resolver.insert(ENV_JU_OLD_VERSION, old.to_string());
        }
        simple_var_resolver.insert(ENV_JU_OS, env::consts::OS);
        simple_var_resolver.insert(ENV_JU_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_VENDOR_ID, self.vendor.id().to_string());
        simple_var_resolver.insert(ENV_JU_VENDOR_NAME, self.vendor.name().to_string());
        let env_var_resolver = PrefixedVarResolver::new("env.", Rc::new(OsEnvVarResolver));
        let var_resolvers: Vec<Rc<dyn VarResolver>> = vec![Rc::new(simple_var_resolver), Rc::new(env_var_resolver)];
        let var_expander = VarExpander::new(var_resolvers);

        // process all commands
        let commands: Vec<Notification> = self.config.on_failure.iter().map(Notification::from_config).collect();
        for command in commands {
            // setup command
            let mut command = command.clone();
            command.kind(NotifyKind::Failure);
            command.env(ENV_JU_ARCH, env::consts::ARCH);
            command.env(ENV_JU_CONFIG_ARCH, &self.config.architecture);
            command.env(ENV_JU_CONFIG_DIRECTORY, &self.config.directory);
            command.env(ENV_JU_CONFIG_TYPE, &self.config.package_type);
            command.env(ENV_JU_CONFIG_VENDOR, &self.config.vendor);
            command.env(ENV_JU_CONFIG_VERSION, &self.config.version);
            command.env(ENV_JU_DIRECTORY, &path);
            command.env(ENV_JU_ERROR, &err.to_string());
            command.env(ENV_JU_FAMILY, env::consts::FAMILY);
            if let Some(old) = old {
                command.env(ENV_JU_OLD_VERSION, &old.to_string());
            }
            command.env(ENV_JU_OS, env::consts::OS);
            command.env(ENV_JU_TYPE, &self.config.package_type);
            command.env(ENV_JU_VENDOR_ID, self.vendor.id());
            command.env(ENV_JU_VENDOR_NAME, self.vendor.name());

            // execute command
            trace!(?command, "executing on-failure command");
            command.execute(&var_expander);
        }
    }

    // Notify in case of success.
    #[cfg(feature = "notify")]
    #[tracing::instrument(level = "trace", skip(self))]
    fn notify_on_success(&self, old: Option<&Version>, new: &Version) {
        if self.config.on_success.is_empty() {
            return;
        }

        let path = self.path.to_string_lossy();

        // setup variable resolver(s)
        let mut simple_var_resolver = SimpleVarResolver::new();
        simple_var_resolver.insert(ENV_JU_ARCH, env::consts::ARCH);
        simple_var_resolver.insert(ENV_JU_CONFIG_ARCH, self.config.architecture.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_DIRECTORY, self.config.directory.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VENDOR, self.config.vendor.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VERSION, self.config.version.clone());
        simple_var_resolver.insert(ENV_JU_DIRECTORY, path.to_string());
        simple_var_resolver.insert(ENV_JU_FAMILY, env::consts::FAMILY);
        simple_var_resolver.insert(ENV_JU_NEW_VERSION, new.to_string());
        if let Some(old) = old {
            simple_var_resolver.insert(ENV_JU_OLD_VERSION, old.to_string());
        }
        simple_var_resolver.insert(ENV_JU_OS, env::consts::OS);
        simple_var_resolver.insert(ENV_JU_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_VENDOR_ID, self.vendor.id().to_string());
        simple_var_resolver.insert(ENV_JU_VENDOR_NAME, self.vendor.name().to_string());
        let env_var_resolver = PrefixedVarResolver::new("env.", Rc::new(OsEnvVarResolver));
        let var_resolvers: Vec<Rc<dyn VarResolver>> = vec![Rc::new(simple_var_resolver), Rc::new(env_var_resolver)];
        let var_expander = VarExpander::new(var_resolvers);

        // process all commands
        let commands: Vec<Notification> = self.config.on_success.iter().map(Notification::from_config).collect();
        for command in commands {
            // setup command
            let mut command = command.clone();
            command.kind(NotifyKind::Success);
            command.env(ENV_JU_ARCH, env::consts::ARCH);
            command.env(ENV_JU_CONFIG_ARCH, &self.config.architecture);
            command.env(ENV_JU_CONFIG_DIRECTORY, &self.config.directory);
            command.env(ENV_JU_CONFIG_TYPE, &self.config.package_type);
            command.env(ENV_JU_CONFIG_VENDOR, &self.config.vendor);
            command.env(ENV_JU_CONFIG_VERSION, &self.config.version);
            command.env(ENV_JU_DIRECTORY, &path);
            command.env(ENV_JU_FAMILY, env::consts::FAMILY);
            command.env(ENV_JU_NEW_VERSION, &new.to_string());
            if let Some(old) = old {
                command.env(ENV_JU_OLD_VERSION, &old.to_string());
            }
            command.env(ENV_JU_OS, env::consts::OS);
            command.env(ENV_JU_TYPE, &self.config.package_type);
            command.env(ENV_JU_VENDOR_ID, self.vendor.id());
            command.env(ENV_JU_VENDOR_NAME, self.vendor.name());

            // execute command
            trace!(?command, "executing on-success command");
            command.execute(&var_expander);
        }
    }

    // Notify in case of update.
    #[cfg(feature = "notify")]
    #[tracing::instrument(level = "trace", skip(self))]
    fn notify_on_update(&self, old: Option<&Version>, new: &Version) {
        if self.config.on_update.is_empty() {
            return;
        }

        let path = self.path.to_string_lossy();

        // setup variable resolver(s)
        let mut simple_var_resolver = SimpleVarResolver::new();
        simple_var_resolver.insert(ENV_JU_ARCH, env::consts::ARCH);
        simple_var_resolver.insert(ENV_JU_CONFIG_ARCH, self.config.architecture.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_DIRECTORY, self.config.directory.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VENDOR, self.config.vendor.clone());
        simple_var_resolver.insert(ENV_JU_CONFIG_VERSION, self.config.version.clone());
        simple_var_resolver.insert(ENV_JU_DIRECTORY, path.to_string());
        simple_var_resolver.insert(ENV_JU_FAMILY, env::consts::FAMILY);
        simple_var_resolver.insert(ENV_JU_NEW_VERSION, new.to_string());
        if let Some(old) = old {
            simple_var_resolver.insert(ENV_JU_OLD_VERSION, old.to_string());
        }
        simple_var_resolver.insert(ENV_JU_OS, env::consts::OS);
        simple_var_resolver.insert(ENV_JU_TYPE, self.config.package_type.clone());
        simple_var_resolver.insert(ENV_JU_VENDOR_ID, self.vendor.id().to_string());
        simple_var_resolver.insert(ENV_JU_VENDOR_NAME, self.vendor.name().to_string());
        let env_var_resolver = PrefixedVarResolver::new("env.", Rc::new(OsEnvVarResolver));
        let var_resolvers: Vec<Rc<dyn VarResolver>> = vec![Rc::new(simple_var_resolver), Rc::new(env_var_resolver)];
        let var_expander = VarExpander::new(var_resolvers);

        // process all commands
        let commands: Vec<Notification> = self.config.on_update.iter().map(Notification::from_config).collect();
        for command in commands {
            // setup command
            let mut command = command.clone();
            command.kind(NotifyKind::Update);
            command.env(ENV_JU_ARCH, env::consts::ARCH);
            command.env(ENV_JU_CONFIG_ARCH, &self.config.architecture);
            command.env(ENV_JU_CONFIG_DIRECTORY, &self.config.directory);
            command.env(ENV_JU_CONFIG_TYPE, &self.config.package_type);
            command.env(ENV_JU_CONFIG_VENDOR, &self.config.vendor);
            command.env(ENV_JU_CONFIG_VERSION, &self.config.version);
            command.env(ENV_JU_DIRECTORY, &path);
            command.env(ENV_JU_FAMILY, env::consts::FAMILY);
            command.env(ENV_JU_NEW_VERSION, &new.to_string());
            if let Some(old) = old {
                command.env(ENV_JU_OLD_VERSION, &old.to_string());
            }
            command.env(ENV_JU_OS, env::consts::OS);
            command.env(ENV_JU_TYPE, &self.config.package_type);
            command.env(ENV_JU_VENDOR_ID, self.vendor.id());
            command.env(ENV_JU_VENDOR_NAME, self.vendor.name());

            // execute command
            trace!(?command, "executing on-update command");
            command.execute(&var_expander);
        }
    }
}
