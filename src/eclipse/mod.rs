//! Eclipse.
//!
//! This module contains the implementation to download and unpack a java package from Eclipse.

// https://api.adoptium.net/q/swagger-ui/

#[doc(hidden)]
mod api;

use crate::config::InstallationConfig;
use crate::package::Package;
use anyhow::Result;
use reqwest::blocking::Client;
use std::env;

// Base URL for the API endpoint.
#[doc(hidden)]
const API_URL: &str = "https://api.adoptium.net/v3/assets/latest/";

/// Queries Adoptium for the package matching an installation configuration.
pub(crate) fn query(config: &InstallationConfig, client: &Client) -> Result<Package> {
    api::MetadataRequest {
        arch: config.architecture.clone(),
        os: env::consts::OS.to_owned(),
        package_type: config.package_type.clone(),
        version: config.version.clone(),
    }
    .query(client)
}
