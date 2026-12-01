//! Notification.
//!
//! Shared dispatch for external hooks and native desktop notifications.

#[cfg(all(feature = "notify", target_os = "windows"))]
mod windows;

#[cfg(any(target_os = "windows", feature = "native-notify"))]
use crate::config::NativeNotificationConfig;
use crate::config::{NotificationConfig, NotifyCommandConfig};
use crate::vars::VarExpander;
use anyhow::Context;
use anyhow::Result as AnyResult;

// Cargo features are shared across targets: notify enables this dependency for Windows,
// while Unix keeps native notification dispatch behind native-notify.
#[cfg(all(not(windows), not(feature = "native-notify")))]
use notify_rust as _;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use tracing::error;

/// Environment variable holding the runtime architecture.
pub(crate) const ENV_JU_ARCH: &str = "JU_ARCH";

/// Environment variable holding the configured target architecture.
pub(crate) const ENV_JU_CONFIG_ARCH: &str = "JU_CONFIG_ARCH";

/// Environment variable holding the raw configured directory.
pub(crate) const ENV_JU_CONFIG_DIRECTORY: &str = "JU_CONFIG_DIRECTORY";

/// Environment variable holding the configured package type.
pub(crate) const ENV_JU_CONFIG_TYPE: &str = "JU_CONFIG_TYPE";

/// Environment variable holding the configured vendor.
pub(crate) const ENV_JU_CONFIG_VENDOR: &str = "JU_CONFIG_VENDOR";

/// Environment variable holding the configured Java version.
pub(crate) const ENV_JU_CONFIG_VERSION: &str = "JU_CONFIG_VERSION";

/// Environment variable holding the installation directory.
pub(crate) const ENV_JU_DIRECTORY: &str = "JU_DIRECTORY";

/// Environment variable holding the failure error.
pub(crate) const ENV_JU_ERROR: &str = "JU_ERROR";

/// Environment variable holding the runtime operating-system family.
pub(crate) const ENV_JU_FAMILY: &str = "JU_FAMILY";

/// Environment variable holding the newly installed Java version.
pub(crate) const ENV_JU_NEW_VERSION: &str = "JU_NEW_VERSION";

/// Environment variable holding the previously installed Java version.
pub(crate) const ENV_JU_OLD_VERSION: &str = "JU_OLD_VERSION";

/// Environment variable holding the runtime operating system.
pub(crate) const ENV_JU_OS: &str = "JU_OS";

/// Environment variable holding the package type.
pub(crate) const ENV_JU_TYPE: &str = "JU_TYPE";

/// Environment variable holding the vendor identifier.
pub(crate) const ENV_JU_VENDOR_ID: &str = "JU_VENDOR_ID";

/// Environment variable holding the vendor name.
pub(crate) const ENV_JU_VENDOR_NAME: &str = "JU_VENDOR_NAME";

/// A list specifying general categories of notification.
#[derive(Clone, Debug)]
pub(crate) enum NotifyKind {
    /// Failure
    Failure,

    /// Success
    Success,

    /// Update
    Update,
}

// A configured notification and its event context.
#[derive(Clone, Debug)]
pub(crate) struct Notification {
    /// Configuration used to perform this operation.
    config: NotificationConfig,

    /// Environment values supplied to the hook process.
    env: HashMap<String, String>,

    /// Update event that triggered the notification.
    kind: Option<NotifyKind>,
}

impl Notification {
    /// Creates a notification from a hook entry.
    pub(crate) fn from_config(config: &NotificationConfig) -> Self {
        Self {
            config: config.clone(),
            env: HashMap::new(),
            kind: None,
        }
    }

    /// Inserts or updates the kind of notification.
    pub(crate) fn kind(&mut self, kind: NotifyKind) -> &mut Self {
        self.kind = Some(kind);

        self
    }

    /// Inserts or updates an explicit environment variable mapping.
    pub(crate) fn env(&mut self, key: &str, val: &str) -> &mut Self {
        self.env.insert(key.to_string(), val.to_string());

        self
    }

    /// Delivers (and consumes) the notification.
    pub(crate) fn execute(self, var_expander: &VarExpander) {
        if let Err(err) = self.execute_inner(var_expander) {
            match self.kind {
                Some(NotifyKind::Failure) => error!(?err, "failed to deliver notification (on failure)"),
                Some(NotifyKind::Success) => error!(?err, "failed to deliver notification (on success)"),
                Some(NotifyKind::Update) => error!(?err, "failed to deliver notification (on update)"),
                None => error!(?err, "failed to deliver notification"),
            }
        }
    }

    // Dispatches to the configured notification backend.
    #[tracing::instrument(level = "trace")]
    fn execute_inner(&self, var_expander: &VarExpander) -> AnyResult<()> {
        match &self.config {
            NotificationConfig::Command { config, .. } => self.execute_command(config, var_expander),
            #[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
            NotificationConfig::Native(config) => {
                let (summary, body) = expand_native_text(config, var_expander)?;
                let mut notification = notify_rust::Notification::new();
                notification.body(&body).summary(&summary);
                #[cfg(target_os = "windows")]
                windows::prepare_notification(&mut notification)?;
                notification.show()?;
                Ok(())
            }
        }
    }

    /// Expands hook arguments and starts the external command.
    fn execute_command(&self, config: &NotifyCommandConfig, var_expander: &VarExpander) -> AnyResult<()> {
        // prepare command
        let path = var_expander.expand(&config.path)?;
        let mut cmd = Command::new(path.as_ref());
        for arg in &config.args {
            let arg = var_expander.expand(arg)?;
            cmd.arg(arg.as_ref());
        }
        if let Some(ref dir) = config.directory {
            let dir = var_expander.expand(dir)?;
            cmd.current_dir(dir.as_ref());
        }
        for (key, val) in &self.env {
            cmd.env(key, val);
        }
        cmd.stderr(Stdio::null()); // disconnect from self
        cmd.stdin(Stdio::null()); // disconnect from self
        cmd.stdout(Stdio::null()); // disconnect from self

        // execute command (use spawn to not block this thread)
        cmd.spawn().with_context(|| format!("failed to spawn notification command '{path}'"))?;

        Ok(())
    }
}

/// Expand text separately from OS delivery so it can be checked without a desktop session.
#[cfg(all(feature = "notify", any(target_os = "windows", feature = "native-notify")))]
fn expand_native_text(config: &NativeNotificationConfig, expander: &VarExpander) -> AnyResult<(String, String)> {
    Ok((expander.expand(&config.summary)?.into_owned(), expander.expand(&config.body)?.into_owned()))
}

#[cfg(all(test, feature = "notify", any(target_os = "windows", feature = "native-notify")))]
mod tests {
    use super::*;
    use crate::config::NativeNotificationConfig;
    use crate::vars::{SimpleVarResolver, VarExpander, VarResolver};
    use std::rc::Rc;

    /// Expands event variables and defaults while rejecting unresolved text.
    #[test]
    fn native_text_expands_event_variables_and_defaults() {
        let mut resolver = SimpleVarResolver::new();
        resolver.insert("JU_VENDOR_NAME", "Azul");
        resolver.insert("JU_NEW_VERSION", "21.0.2");
        let expander = VarExpander::new(vec![Rc::new(resolver) as Rc<dyn VarResolver>]);
        let config = NativeNotificationConfig {
            summary: "${JU_VENDOR_NAME} updated".into(),
            body: "${JU_OLD_VERSION:-n/a} -> ${JU_NEW_VERSION}".into(),
        };
        assert_eq!(expand_native_text(&config, &expander).unwrap(), ("Azul updated".into(), "n/a -> 21.0.2".into()));
        let invalid = NativeNotificationConfig {
            summary: "${MISSING}".into(),
            body: "text".into(),
        };
        assert!(expand_native_text(&invalid, &expander).is_err());
    }
}
