//! Verifies and caches the Java archives advertised by vendors.

use crate::checksum::{self, ChecksumWrite, is_sha256};
use crate::target::{DOWNLOAD_TEMP_PREFIX, is_link};
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use semver::Version;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::NamedTempFile;

/// A vendor's verified package metadata.
#[derive(Debug)]
pub(crate) struct Package {
    /// Canonical lowercase SHA-256 digest of the archive.
    pub(crate) checksum: String,

    /// HTTPS location of the archive.
    pub(crate) url: Url,

    /// Version used to compare against the installed package.
    pub(crate) version: Version,
}

impl Package {
    /// Validates and normalizes vendor metadata before any filesystem use.
    pub(crate) fn new(checksum: &str, url: &str, version: Version) -> Result<Self> {
        ensure!(is_sha256(checksum), "invalid package SHA-256 checksum");
        let url = Url::parse(url).context("invalid package URL")?;
        ensure!(
            url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
            "package URL must use HTTPS without credentials"
        );

        Ok(Self {
            checksum: checksum.to_ascii_lowercase(),
            url,
            version,
        })
    }

    /// Returns a verified cached archive or downloads a replacement into a temporary file.
    pub(crate) fn download(&self, client: &Client, workspace: &Path) -> Result<PathBuf> {
        let cached = workspace.join("package");
        match fs::symlink_metadata(&cached) {
            Ok(metadata) => {
                ensure!(metadata.is_file() && !is_link(&metadata), "package cache is not a regular file");
                if checksum::checksum(&cached)? == self.checksum {
                    return Ok(cached);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let mut response = client
            .get(self.url.clone())
            .header(ACCEPT, "application/octet-stream")
            .send()?
            .error_for_status()?;
        ensure!(response.status().is_success(), "unexpected archive response status {}", response.status());
        let mut temporary = NamedTempFile::with_prefix_in(DOWNLOAD_TEMP_PREFIX, workspace)?;
        let mut writer = ChecksumWrite::new(temporary.as_file_mut());
        response.copy_to(&mut writer).context("could not finish downloading archive")?;
        ensure!(writer.checksum()? == self.checksum, "archive SHA-256 checksum does not match vendor metadata");
        temporary.as_file().sync_all()?;
        temporary.persist(&cached).context("could not publish verified archive in the cache")?;

        Ok(cached)
    }
}

/// Builds the shared client for vendor metadata and Java archive downloads.
pub(crate) fn client() -> Result<Client> {
    Ok(Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .https_only(true)
        .timeout(Duration::from_secs(120))
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use tempfile::tempdir;

    /// Serves one controlled HTTP response without contacting a vendor.
    fn serve(response: &'static [u8]) -> (Url, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/package", listener.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            stream.write_all(response).unwrap();
        });

        (url, worker)
    }

    /// Keeps the previous cache on failed requests and publishes only the verified complete response.
    #[test]
    fn download_preserves_cache_until_verified() {
        let workspace = tempdir().unwrap();
        let cache = workspace.path().join("package");
        fs::write(&cache, b"old cache").unwrap();
        let client = Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let failure_responses: [(&[u8], &str); 3] = [
            (b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 3\r\n\r\nabc", "503"),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabc", "could not finish downloading"),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\ndef", "checksum"),
        ];
        for (response, reason) in failure_responses {
            let (url, worker) = serve(response);
            let package = Package {
                checksum: expected.to_owned(),
                url,
                version: Version::new(21, 0, 0),
            };
            let error = package.download(&client, workspace.path()).unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            worker.join().unwrap();
            assert_eq!(fs::read(&cache).unwrap(), b"old cache");
            assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 1);
        }

        let (url, worker) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc");
        let package = Package {
            checksum: expected.to_owned(),
            url,
            version: Version::new(21, 0, 0),
        };
        assert_eq!(package.download(&client, workspace.path()).unwrap(), cache);
        worker.join().unwrap();
        assert_eq!(fs::read(&cache).unwrap(), b"abc");
        assert_eq!(package.download(&client, workspace.path()).unwrap(), cache);
    }
}
