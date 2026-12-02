//! Azul.
//!
//! This module contains the implementation to download and unpack a java package from Azul.

// https://docs.azul.com/core/install/metadata-api
// https://api.azul.com/metadata/v1/docs/swagger

#[doc(hidden)]
mod api;

use crate::config::InstallationConfig;
use crate::package::Package;
use anyhow::Result;
use reqwest::blocking::Client;
use std::env;

// Base URL for the API endpoint.
#[doc(hidden)]
const API_URL: &str = "https://api.azul.com/metadata/v1/zulu/packages/";

// Archive type to be used on OSes other than Windows.
#[cfg(not(windows))]
#[doc(hidden)]
const ARCHIVE_TYPE: &str = "tar.gz";

// Archive type to be used on Windows.
#[cfg(windows)]
#[doc(hidden)]
const ARCHIVE_TYPE: &str = "zip";

/// Queries Azul for the package matching an installation configuration.
pub(crate) fn query(config: &InstallationConfig, client: &Client) -> Result<Package> {
    api::MetadataRequest {
        arch: config.architecture.clone(),
        os: env::consts::OS.to_owned(),
        package_type: config.package_type.clone(),
        version: config.version.clone(),
    }
    .query(client)
}
