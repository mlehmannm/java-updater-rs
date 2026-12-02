use super::API_URL;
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
    // Query the API for all relevant data.
    pub(super) fn query(&self, client: &Client) -> AnyResult<Package> {
        let url = self.query_url()?;
        trace!(?url);
        let response = client.get(url).header(ACCEPT, "application/json").send()?.error_for_status()?;
        let response: JsonValue = serde_json::from_slice(&response.bytes()?)?;

        self.parse_packages(&response)
    }

    /// Selects and validates the package from an Adoptium catalog response.
    fn parse_packages(&self, response: &JsonValue) -> AnyResult<Package> {
        // check structure of response

        let Some(response) = response.as_array() else {
            return Err(anyhow!("response has not the expected structure"));
        };
        let arch = self.arch();
        let response = response
            .iter()
            .find(|r| {
                let r_arch = r["binary"]["architecture"].as_str().unwrap_or_default();
                r_arch == arch // Direct comparison after normalization
            })
            .ok_or_else(|| anyhow!("no package found for architecture {arch}"))?;

        // url

        let Some(url) = response["binary"]["package"]["link"].as_str() else {
            return Err(anyhow!("field 'link' not present in response"));
        };

        // checksum

        let Some(checksum) = response["binary"]["package"]["checksum"].as_str() else {
            return Err(anyhow!("field 'checksum' not present in response"));
        };

        // version

        let Some(version) = response["version"].as_object() else {
            return Err(anyhow!("field 'version' not present in response"));
        };
        let Some(major) = version["major"].as_u64() else {
            return Err(anyhow!("major part not present in 'version'"));
        };
        let Some(minor) = version["minor"].as_u64() else {
            return Err(anyhow!("minor part not present in 'version'"));
        };
        let Some(security) = version["security"].as_u64() else {
            return Err(anyhow!("security part not present in 'version'"));
        };
        let version = Version::new(major, minor, security);

        Package::new(checksum, url, version)
    }

    // Build the query URL to search for packages.
    fn query_url(&self) -> AnyResult<Url> {
        let mut version = self.version();
        ensure!(
            version.bytes().all(|byte| byte.is_ascii_digit()),
            "Adoptium requires a numeric Java major version"
        );
        version.push('/');
        let url = Url::parse(API_URL)?;
        let url = url.join(&version)?;
        let mut url = url.join("hotspot/")?;
        url.query_pairs_mut()
            .append_pair("architecture", &self.arch())
            .append_pair("image_type", &self.package_type())
            .append_pair("os", &self.os())
            .append_pair("vendor", "eclipse");

        Ok(url)
    }

    // Returns the requested architecture for the package, normalized for the API.
    fn arch(&self) -> String {
        let arch = self.arch.trim();

        let arch = if arch.is_empty() { env::consts::ARCH } else { arch };

        match arch.to_lowercase().as_str() {
            "amd64" | "x86_64" => "x64".to_string(),
            "i686" | "x86" => "x32".to_string(),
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

    use super::MetadataRequest;
    use crate::package;
    use semver::Version;
    use serde_json::json;
    use test_log::test;

    /// Selects the configured architecture and requires valid integrity metadata.
    #[test]
    fn parse_packages_for_requested_architecture() {
        let request = MetadataRequest {
            arch: "x64".to_owned(),
            os: String::new(),
            package_type: String::new(),
            version: "21".to_owned(),
        };
        let mut catalog = json!([
            { "binary": { "architecture": "aarch64" } },
            { "binary": { "architecture": "x64", "package": { "link": "https://github.com/adoptium/example", "checksum": "AB".repeat(32) } }, "version": { "major": 21, "minor": 0, "security": 5 } }
        ]);
        let package = request.parse_packages(&catalog).unwrap();
        assert_eq!(package.version, Version::new(21, 0, 5));
        assert_eq!(package.checksum, "ab".repeat(32));
        assert_eq!(package.url.as_str(), "https://github.com/adoptium/example");

        catalog[1]["binary"]["package"]["checksum"] = json!("invalid");
        assert!(request.parse_packages(&catalog).unwrap_err().to_string().contains("invalid package SHA-256"));
    }

    /// Checks normalize i686 architecture.
    #[test]
    fn test_normalize_i686_architecture() {
        let request = MetadataRequest {
            arch: "i686".to_string(),
            os: "windows".to_string(),
            package_type: "jdk".to_string(),
            version: "17".to_string(),
        };
        assert_eq!("x32", request.arch());
    }

    /// Checks normalize x86 64 architecture.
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

    /// Checks query x32 architecture.
    #[test]
    #[ignore = "requires the live Adoptium API"]
    fn test_query_x32_architecture() {
        let request = MetadataRequest {
            arch: "x32".to_string(),
            os: "windows".to_string(),
            package_type: "jdk".to_string(),
            version: "17".to_string(),
        };
        assert_eq!(request.query(&package::client().unwrap()).unwrap().version.major, 17);
    }

    /// Checks query x64 architecture.
    #[test]
    #[ignore = "requires the live Adoptium API"]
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
    #[test]
    #[ignore = "requires the live Adoptium API"]
    fn test_query_aarch64_architecture() {
        let request = MetadataRequest {
            arch: "aarch64".to_string(),
            os: "linux".to_string(),
            package_type: "jdk".to_string(),
            version: "17".to_string(),
        };
        assert_eq!(request.query(&package::client().unwrap()).unwrap().version.major, 17);
    }
}
