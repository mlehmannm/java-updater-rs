//! Version.
//!
//! This module contains the version information.

use std::fmt::{Display, Formatter, Result as FmtResult};

/// Structure to hold the version information.
#[derive(Debug)]
#[expect(clippy::struct_field_names)]
pub(crate) struct Version {
    /// The dirty state of the Git repository during build.
    pub(crate) git_dirty: bool,

    /// The commit SHA of the Git repository during build.
    pub(crate) git_sha: String,

    /// The name of the package.
    pub(crate) pkg_name: String,

    /// The version of the package.
    pub(crate) pkg_version: String,

    /// The version of the rust compiler use to compile the package.
    pub(crate) rustc_semver: String,
}

impl Default for Version {
    /// Reads version information from the build-time environment.
    fn default() -> Self {
        let git_dirty = option_env!("VERGEN_GIT_DIRTY").unwrap_or("false") == "true";
        let git_sha = option_env!("VERGEN_GIT_SHA").unwrap_or("unknown").to_string();
        let pkg_name = env!("CARGO_PKG_NAME").to_string();
        let pkg_version = env!("CARGO_PKG_VERSION").to_string();
        let rustc_semver = env!("VERGEN_RUSTC_SEMVER").to_string();

        Self {
            git_dirty,
            git_sha,
            pkg_name,
            pkg_version,
            rustc_semver,
        }
    }
}

/// Display this Version.
impl Display for Version {
    /// Formats this value for display.
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "{}", String::from(self))
    }
}

/// String conversion.
impl From<&Version> for String {
    /// Converts the source value into its string representation.
    fn from(value: &Version) -> String {
        let git_dirty_suffix = if value.git_dirty { "-dirty" } else { "" };
        let git_sha = &value.git_sha;
        let pkg_name = &value.pkg_name;
        let pkg_version = &value.pkg_version;
        let rustc_semver = &value.rustc_semver;

        format!("{pkg_name} {pkg_version} (git/{git_sha}{git_dirty_suffix}) (rustc/{rustc_semver})")
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use test_log::test;

    /// Verifies version information matches the build-time environment.
    #[test]
    fn default() {
        let version = Version::default();
        assert_eq!(version.git_dirty, option_env!("VERGEN_GIT_DIRTY").unwrap_or("false") == "true");
        assert_eq!(version.git_sha, option_env!("VERGEN_GIT_SHA").unwrap_or("unknown"));
        assert_eq!(version.pkg_name, env!("CARGO_PKG_NAME"));
        assert_eq!(version.pkg_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(version.rustc_semver, env!("VERGEN_RUSTC_SEMVER"));
    }
}
