use super::ARCHIVE_TYPE;
use super::api::{MetadataRequest, MetadataResponse};
use crate::config::*;
use crate::meta::*;
#[cfg(feature = "notify")]
use crate::notify::*;
use crate::package::*;
use crate::terminal::*;
#[cfg(feature = "notify")]
use crate::vars::*;
use crate::vendor::*;
#[cfg(feature = "notify")]
use anyhow::Error as AnyError;
use anyhow::Result as AnyResult;
use anyhow::anyhow;
#[cfg(feature = "notify")]
use semver::Version;
use std::env;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::rc::Rc;
use tracing::{trace, warn};

/// The installation contains everything to materialise a java package (JDK or JRE) to disc.
#[derive(Debug)]
pub(super) struct Installation {
    /// Configuration used to perform this operation.
    config: Rc<InstallationConfig>,

    /// Whether installation changes are only simulated.
    dry_run: bool,

    /// Target operating system requested from the vendor.
    os: String,

    /// Filesystem location or executable path used by this operation.
    path: PathBuf,

    /// Vendor responsible for this Java installation.
    vendor: Vendor,
}

impl Installation {
    // Creates a new [Installation] out of the given [InstallationConfig].
    pub(super) fn from_config(basedir: &Path, config: Rc<InstallationConfig>) -> Self {
        let path = basedir.join(InstallationConfig::expand_directory(&config));
        let path = path::absolute(&path).unwrap_or(path);

        Self {
            config,
            dry_run: false,
            os: env::consts::OS.to_string(), // TODO do we really need this here?
            path,
            vendor: Vendor::Eclipse,
        }
    }

    /// Whether to perform the installation or not.
    pub(super) fn dry_run(&mut self, dry_run: bool) -> &mut Self {
        self.dry_run = dry_run;

        self
    }

    // Set up the installation.
    pub(super) fn setup(&self) {
        let metadata = self.load_metadata();
        let path = PATH_COLOR.paint(self.path.to_string_lossy());
        let old_version = metadata.as_ref().map(|metadata| metadata.version.clone()).ok();
        let old_version_str = old_version.as_ref().map_or("n/a".to_string(), ToString::to_string);
        let old_version_str = INFO_COLOR.paint(old_version_str);
        println!("Processing installation at {path} [{old_version_str}]");

        match self.setup_inner(metadata.ok()) {
            Ok(Some(metadata)) => {
                let old_version = old_version.as_ref();
                let new_version = &metadata.version;
                if old_version != Some(new_version) {
                    let new_version = INFO_COLOR.paint(new_version.to_string());
                    if self.dry_run {
                        let not = ATTENTION_COLOR.paint("NOT");
                        println!("dry-run: {not} processing installation at {path} [{old_version_str} \u{2192} {new_version}]");
                    } else {
                        println!("Processed installation at {path} [{old_version_str} \u{2192} {new_version}]");
                        #[cfg(feature = "notify")]
                        self.notify_on_update(old_version, &metadata.version);
                        #[cfg(feature = "notify")]
                        self.notify_on_success(old_version, &metadata.version);
                    }
                } else if self.dry_run {
                    let not = ATTENTION_COLOR.paint("NOT");
                    println!("dry-run: {not} processing installation at {path} [{old_version_str}]");
                } else {
                    println!("Processed installation at {path} [{old_version_str}]");
                    #[cfg(feature = "notify")]
                    self.notify_on_success(old_version, &metadata.version);
                }
            }
            Ok(None) => {
                let version = INFO_COLOR.paint("n/a");
                if self.dry_run {
                    let not = ATTENTION_COLOR.paint("NOT");
                    println!("dry-run: {not} processing installation at {path} [{version}]");
                } else {
                    println!("Processed installation at {path} [{version}]");
                }
            }
            Err(err) => {
                let err_str = ATTENTION_COLOR.paint(format!("err = {err:?}"));
                eprintln!("Failed to process installation at {path}!\r\n\t{err_str}");
                #[cfg(feature = "notify")]
                self.notify_on_failure(old_version.as_ref(), &err);
            }
        }
    }

    // Set up the installation internally.
    #[tracing::instrument(level = "trace", skip(self))]
    fn setup_inner(&self, metadata: Option<Metadata>) -> AnyResult<Option<Metadata>> {
        let latest = self.query_latest()?;
        let download = if let Some(ref metadata) = metadata {
            if latest.version > metadata.version {
                true
            } else {
                latest.checksum != metadata.checksum
            }
        } else {
            true
        };

        let metadata = if download {
            let metadata = Metadata::new(self.vendor.id(), latest.version, &latest.checksum);

            if self.dry_run {
                return Ok(Some(metadata));
            }

            // download/unpack the package
            let package = Package::new(&self.path, ARCHIVE_TYPE, &latest.url, &latest.checksum);
            package.provide()?;

            self.save_metadata(&metadata)?;
            Some(metadata)
        } else {
            trace!(path = %self.path.display(), "no download necessary");
            metadata
        };

        Ok(metadata)
    }

    // Load local metadata.
    #[tracing::instrument(level = "trace", skip(self))]
    fn load_metadata(&self) -> AnyResult<Metadata> {
        let filename = self.path.join(METADATA_DIR).join(METADATA_FILE);
        let metadata = Metadata::load(filename)?;
        if self.vendor.id() != metadata.vendor {
            return Err(anyhow!("vendors differ (expected: {}, got: {})", self.vendor.id(), metadata.vendor));
        }

        Ok(metadata)
    }

    // Query latest metadata.
    #[tracing::instrument(level = "trace", skip(self))]
    fn query_latest(&self) -> AnyResult<MetadataResponse> {
        let req = MetadataRequest {
            arch: self.config.architecture.clone(),
            os: self.os.clone(),
            package_type: self.config.package_type.clone(),
            version: self.config.version.clone(),
        };

        req.query()
    }

    // Saves local metadata.
    #[tracing::instrument(level = "trace", skip(self))]
    fn save_metadata(&self, metadata: &Metadata) -> AnyResult<()> {
        let metadata_dir = self.path.join(METADATA_DIR);
        fs::create_dir_all(&metadata_dir)?;
        let filename = metadata_dir.join(METADATA_FILE);

        metadata.save(filename)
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
