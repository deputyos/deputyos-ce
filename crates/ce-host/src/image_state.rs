// SPDX-License-Identifier: Apache-2.0
//! What an agent's disk was made from: kept beside the disk, so where an
//! agent came from (and how far its image was checked) is never lost.
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::library::Trust;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledImage {
    /// The image build this agent's disk began as. Provenance only: the
    /// agent changes afterwards.
    pub image_id: String,
    pub profile: String,
    pub channel: String,
    pub sha256: String,
    pub installed_at: u64,
    /// How the image was checked when it was imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<Trust>,
    /// Where it was imported from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl InstalledImage {
    pub fn load(data_dir: &Path) -> Result<Option<Self>> {
        let path = data_dir.join("installed-image.json");
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("reading installed image metadata")?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("reading installed image metadata"),
        }
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let mut file = tempfile::NamedTempFile::new_in(data_dir)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(data_dir.join("installed-image.json"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_metadata_is_unknown_and_bad_metadata_is_an_error() {
        let dir = tempfile::tempdir().expect("image metadata fixture");
        assert_eq!(
            InstalledImage::load(dir.path()).expect("image metadata fixture"),
            None
        );
        let image = InstalledImage {
            image_id: "20261202-abc".into(),
            profile: "zeroclaw".into(),
            channel: "local".into(),
            sha256: "a".repeat(64),
            installed_at: 42,
            trust: Some(Trust::Signed),
            source: Some("/home/me/build/release".into()),
        };
        image.save(dir.path()).expect("image metadata fixture");
        assert_eq!(
            InstalledImage::load(dir.path()).expect("image metadata fixture"),
            Some(image)
        );
        // Records without provenance still read.
        std::fs::write(
            dir.path().join("installed-image.json"),
            br#"{"image_id":"x","profile":"hermes","channel":"dev","sha256":"s","installed_at":1}"#,
        )
        .expect("old record");
        assert_eq!(
            InstalledImage::load(dir.path())
                .expect("old")
                .map(|i| i.trust),
            Some(None)
        );
        std::fs::write(dir.path().join("installed-image.json"), b"partial")
            .expect("image metadata fixture");
        assert!(InstalledImage::load(dir.path()).is_err());
    }
}
