//! Installation metadata.
//!
//! This module contains the installation metadata read from a file within the installation directory.

use anyhow::Result;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs::File;
use std::path::Path;
use yaml_serde::{Deserializer as YamlDeserializer, Serializer as YamlSerializer, Value as YamlValue};

/// Name of the metadata directory within the installation directory.
pub(crate) const METADATA_DIR: &str = ".java-updater";

/// Name of the metadata file within the metadata directory.
pub(crate) const METADATA_FILE: &str = "meta";

/// Struct to hold the metadata for an installation.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Metadata {
    /// The checksum of the downloaded package
    pub(crate) checksum: String,

    /// Additional properties
    #[serde(default, skip_serializing_if = "default")]
    pub(crate) props: HashMap<String, String>,

    /// The vendor of the installation (Azul, Eclipse, etc.)
    pub(crate) vendor: String,

    /// The version of the installation
    pub(crate) version: Version,
}

// Helper to determine if the given field has the default value.
#[doc(hidden)]
fn default<F: Default + PartialEq>(f: &F) -> bool {
    *f == F::default()
}

impl Metadata {
    /// Creates a new `Metadata`.
    pub(crate) fn new(vendor: impl Into<String>, version: Version, checksum: impl Into<String>) -> Self {
        Self {
            checksum: checksum.into(),
            props: HashMap::new(),
            vendor: vendor.into(),
            version,
        }
    }

    /// Loads the `Metadata` from the given filename.
    #[tracing::instrument(err(level = "trace"), level = "trace")]
    pub(crate) fn load<P>(filename: P) -> Result<Self>
    where
        P: AsRef<Path> + Debug,
    {
        let metadata_file = File::open(filename)?;

        let de = YamlDeserializer::from_reader(metadata_file);
        let value = YamlValue::deserialize(de)?;
        let metadata: Metadata = yaml_serde::from_value(value)?;

        Ok(metadata)
    }

    /// Saves the `Metadata` to the given filename.
    #[tracing::instrument(err(level = "trace"), level = "trace")]
    pub(crate) fn save<P>(&self, filename: P) -> Result<()>
    where
        P: AsRef<Path> + Debug,
    {
        let metadata_file = File::create(filename)?;
        let mut metadata_ser = YamlSerializer::new(&metadata_file);
        self.serialize(&mut metadata_ser)?;
        metadata_file.sync_all()?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use semver::Version;
    use std::fs;
    use tempfile::tempdir;
    use test_log::test;

    /// Reads existing metadata that omits the optional properties field.
    #[test]
    fn load_legacy_metadata_without_props() {
        let directory = tempdir().unwrap();
        let filename = directory.path().join(METADATA_FILE);
        fs::write(&filename, "checksum: '0123456789abcdef'\nvendor: eclipse\nversion: 21.0.2+13\n").unwrap();

        let metadata = Metadata::load(&filename).unwrap();

        assert_eq!(metadata, Metadata::new("eclipse", Version::parse("21.0.2+13").unwrap(), "0123456789abcdef"));
    }

    /// Rejects unrecognized metadata instead of silently ignoring incompatible fields.
    #[test]
    fn load_rejects_unknown_fields() {
        let directory = tempdir().unwrap();
        let filename = directory.path().join(METADATA_FILE);
        fs::write(&filename, "checksum: abc\nvendor: azul\nversion: 17.0.1\nunrecognized: true\n").unwrap();

        let error = Metadata::load(&filename).unwrap_err();

        assert!(error.to_string().contains("unknown field"));
    }

    /// Preserves metadata and YAML-sensitive property strings across serialization.
    #[test]
    fn save_and_load() {
        // prepare
        let tempdir = tempdir().unwrap();
        let dir = tempdir.path();
        let file = dir.join(METADATA_FILE);

        // test
        let mut md = Metadata::new("whatever", Version::parse("1.2.3").unwrap(), "abcd".to_string());
        md.props.insert("k".to_string(), "v".to_string());
        md.props.insert("numeric".to_string(), "00123".to_string());
        md.props.insert("boolean".to_string(), "true".to_string());
        md.props.insert("multiline".to_string(), "Java\n更新".to_string());
        md.save(&file).unwrap();
        let md_loaded = Metadata::load(&file).unwrap();
        assert_eq!(md, md_loaded);
    }
}
