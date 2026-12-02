use super::{API_URL, ARCHIVE_TYPE};
use crate::package::Package;
use anyhow::Result as AnyResult;
use anyhow::{anyhow, ensure};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use semver::Version;
use serde_json::Value as JsonValue;
use std::env;
use tracing::trace;

/// The request to retrieve the metadata.
pub(super) struct MetadataRequest {
    /// Target CPU architecture requested from the vendor.
    pub(super) arch: String,

    /// Target operating system requested from the vendor.
    pub(super) os: String,

    /// Requested Java package kind, such as JDK or JRE.
    pub(super) package_type: String,

    /// Java version requested or returned by the vendor.
    pub(super) version: String,
}

impl MetadataRequest {
    // Query the Metadata API for all relevant data.
    pub(super) fn query(&self, client: &Client) -> AnyResult<Package> {
        let url = self.packages_query_url()?;
        trace!(url = url.as_str());
        let response = client.get(url).header(ACCEPT, "application/json").send()?.error_for_status()?;
        let response: JsonValue = serde_json::from_slice(&response.bytes()?)?;
        let (version, url, uuid) = self.parse_packages(&response)?;
        let checksum = Self::query_packages_uuid(client, uuid)?;

        Package::new(&checksum, url, version)
    }

    /// Selects and validates the package from an Azul catalog response.
    fn parse_packages<'a>(&self, response: &'a JsonValue) -> AnyResult<(Version, &'a str, &'a str)> {
        // check structure of response

        let Some(response) = response.as_array() else {
            return Err(anyhow!("response has not the expected structure"));
        };
        let arch = self.arch();
        let suffix = format!("_{arch}.{ARCHIVE_TYPE}");
        let response = response
            .iter()
            .find(|r| {
                let name = r["name"].as_str().unwrap_or_default();
                name.ends_with(&suffix)
            })
            .ok_or_else(|| anyhow!("no package found for architecture {arch}"))?;

        // url

        let Some(url) = response["download_url"].as_str() else {
            return Err(anyhow!("field 'download_url' not present in response"));
        };

        // version

        let Some(version) = response["java_version"].as_array() else {
            return Err(anyhow!("field 'java_version' not present in response"));
        };
        let Some(major) = version.first().and_then(JsonValue::as_u64) else {
            return Err(anyhow!("major part not present in 'java_version'"));
        };
        let Some(minor) = version.get(1).and_then(JsonValue::as_u64) else {
            return Err(anyhow!("minor part not present in 'java_version'"));
        };
        let Some(patch) = version.get(2).and_then(JsonValue::as_u64) else {
            return Err(anyhow!("patch part not present in 'java_version'"));
        };
        let version = Version::new(major, minor, patch);

        // uuid

        let Some(uuid) = response["package_uuid"].as_str() else {
            return Err(anyhow!("field 'package_uuid' not present in response"));
        };

        Ok((version, url, uuid))
    }

    // Build the query URL to search for packages.
    fn packages_query_url(&self) -> AnyResult<Url> {
        let mut url = Url::parse(API_URL)?;
        url.query_pairs_mut()
            .append_pair("arch", &self.arch())
            .append_pair("archive_type", ARCHIVE_TYPE)
            .append_pair("java_version", &self.version())
            .append_pair("java_package_type", &self.package_type())
            .append_pair("os", &self.os()) //
            .append_pair("javafx_bundled", "true")
            .append_pair("latest", "true")
            .append_pair("release_status", "ga");

        Ok(url)
    }

    // Query the Metadata API for details for the package.
    fn query_packages_uuid(client: &Client, uuid: &str) -> AnyResult<String> {
        let url = Self::packages_uuid_query_url(uuid)?;
        let response = client.get(url).header(ACCEPT, "application/json").send()?.error_for_status()?;
        let response: JsonValue = serde_json::from_slice(&response.bytes()?)?;

        // checksum
        let Some(checksum) = response["sha256_hash"].as_str() else {
            return Err(anyhow!("field 'sha256_hash' not present in response"));
        };

        Ok(checksum.to_string())
    }

    // Build the query URL to get the package details.
    fn packages_uuid_query_url(uuid: &str) -> AnyResult<Url> {
        ensure!(
            uuid.len() == 36 && uuid.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-'),
            "invalid Azul package UUID"
        );
        let url = Url::parse(API_URL)?;
        let url = url.join(uuid)?;

        Ok(url)
    }

    // Returns the requested architecture for the package, normalized for the API.
    fn arch(&self) -> String {
        let arch = self.arch.trim();

        let arch = if arch.is_empty() { env::consts::ARCH } else { arch };

        match arch.to_lowercase().as_str() {
            "amd64" | "x86_64" => "x64".to_string(),
            "x86" => "i686".to_string(),
            arch => arch.to_string(),
        }
    }

    // Returns the requested operating system for the package.
    fn os(&self) -> String {
        let os = self.os.trim();

        if os.is_empty() { env::consts::OS.to_lowercase() } else { os.to_lowercase() }
    }

    // Returns the requested type for the package.
    fn package_type(&self) -> String {
        let package_type = self.package_type.trim();
        if package_type.is_empty() {
            return "jdk".to_string(); // default to JDK
        }

        let package_type = package_type.to_lowercase();

        match package_type.as_str() {
            "jdk" | "jre" => package_type,
            _ => "jdk".to_string(), // default to JDK
        }
    }

    // Returns the requested (major) version for the package.
    fn version(&self) -> String {
        let version = self.version.trim();

        if version.is_empty() { "17".to_string() } else { version.to_lowercase() }
    }
}

#[cfg(test)]
mod tests {

    use super::{ARCHIVE_TYPE, MetadataRequest};
    use crate::package;
    use semver::Version;
    use serde_json::json;
    use test_log::test;

    /// Selects the configured architecture and reports a truncated version as an error.
    #[test]
    fn parse_packages_for_requested_architecture() {
        let request = MetadataRequest {
            arch: "x64".to_owned(),
            os: String::new(),
            package_type: String::new(),
            version: "21".to_owned(),
        };
        let mut catalog = json!([
            { "name": format!("zulu_linux_aarch64.{ARCHIVE_TYPE}") },
            { "name": format!("zulu_linux_x64.{ARCHIVE_TYPE}"), "java_version": [21, 0, 5], "download_url": "https://cdn.azul.com/zulu", "package_uuid": "63b80496-7ea0-4b56-9cf6-322597138ea4" }
        ]);
        assert_eq!(
            request.parse_packages(&catalog).unwrap(),
            (Version::new(21, 0, 5), "https://cdn.azul.com/zulu", "63b80496-7ea0-4b56-9cf6-322597138ea4")
        );

        catalog[1]["java_version"] = json!([21]);
        assert!(request.parse_packages(&catalog).unwrap_err().to_string().contains("minor part"));
    }

    /// Checks normalize x86 64 architecture.
    #[cfg(windows)]
    #[test]
    fn test_normalize_x86_64_architecture() {
        let request = MetadataRequest {
            arch: "x86_64".to_string(),
            os: "windows".to_string(),
            package_type: "jdk".to_string(),
            version: "17".to_string(),
        };
        assert_eq!("x64", request.arch());
    }

    /// Checks query i686 architecture.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires the live Azul API"]
    fn test_query_i686_architecture() {
        let request = MetadataRequest {
            arch: "i686".to_string(),
            os: "windows".to_string(),
            package_type: "jdk".to_string(),
            version: "17".to_string(),
        };
        assert_eq!(request.query(&package::client().unwrap()).unwrap().version.major, 17);
    }

    /// Checks query x64 architecture.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires the live Azul API"]
    fn test_query_x64_architecture() {
        let request = MetadataRequest {
            arch: "x64".to_string(),
            os: "windows".to_string(),
            package_type: "jdk".to_string(),
            version: "25".to_string(),
        };
        assert_eq!(request.query(&package::client().unwrap()).unwrap().version.major, 25);
    }

    /// Checks query aarch64 architecture.
    #[cfg(not(windows))]
    #[test]
    #[ignore = "requires the live Azul API"]
    fn test_query_aarch64_architecture() {
        let request = MetadataRequest {
            arch: "aarch64".to_string(),
            os: "linux".to_string(), // Using linux as a common target for aarch64
            package_type: "jdk".to_string(),
            version: "17".to_string(), // TODO 25 will return two entries
        };
        assert_eq!(request.query(&package::client().unwrap()).unwrap().version.major, 17);
    }
}
