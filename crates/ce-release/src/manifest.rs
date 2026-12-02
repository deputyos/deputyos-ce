// SPDX-License-Identifier: Apache-2.0
//! The image manifest (`manifest.json`) an image build writes, and its
//! detached signature (`manifest.json.minisig`).
//!
//! The schema is version 2 of the full deputyOS edition's image catalog
//! (`images[]` with `image_id`, `target`, `profile`, `filename`, `format`,
//! `size_bytes`, `sha256`, `url`, `minisig_url`), so either edition's image
//! folders can be read. CE is relaxed where a locally built image needs it:
//! any `channel` name is accepted, and `minisig_url`/`url` may be absent
//! (an unsigned build, or images sitting beside the manifest).
//!
//! The parser is strict on `schema_version` and forgiving on unknown fields.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::fetch::{fetch_small, is_remote, local_path};
use crate::verify::{is_sha256, TrustedKey};

/// One image manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Always [`Manifest::SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Free text naming the build line (`local`, `dev`, …).
    #[serde(default = "default_channel")]
    pub channel: String,
    /// RFC 3339 time the manifest was written.
    #[serde(default)]
    pub generated_at: String,
    #[serde(rename = "images")]
    pub artefacts: Vec<Artefact>,
}

fn default_channel() -> String {
    "local".into()
}

impl Manifest {
    pub const SCHEMA_VERSION: u32 = 2;
}

/// One image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artefact {
    /// Names the build, e.g. `<YYYYMMDD>-<source commit>`. Provenance only.
    pub image_id: String,
    /// RFC 3339 build time.
    #[serde(default)]
    pub built_at: Option<String>,
    /// The platform version baked in.
    #[serde(default)]
    pub platform_version: Option<String>,
    /// `qemu-x86_64`, `qemu-aarch64` or `wsl2`.
    pub target: String,
    /// `hermes`, `openclaw`, `zeroclaw`, …
    pub profile: String,
    pub filename: String,
    /// `qcow2` | `tar.gz` | …
    pub format: String,
    pub size_bytes: u64,
    /// Lowercase hex sha256 of the image bytes.
    pub sha256: String,
    /// The image's own detached signature (may be relative; empty when the
    /// image is covered only by the signed manifest's sha256).
    #[serde(default)]
    pub minisig_url: String,
    /// Where the image is (may be relative; defaults to `filename` beside
    /// the manifest).
    #[serde(default)]
    pub url: Option<String>,
}

/// A loaded manifest and where it came from.
#[derive(Debug, Clone)]
pub struct ManifestSource {
    pub manifest: Manifest,
    /// The manifest's own location (a path or an address).
    pub origin: String,
    /// The exact bytes parsed (what a signature covers).
    pub raw: Vec<u8>,
    /// `manifest.json.minisig`, when there is one.
    pub signature: Option<Vec<u8>>,
}

/// Load a manifest from a folder (its `manifest.json`), a manifest file, a
/// `file://` address, or an `http(s)://` address the user gave. Its
/// signature (`<manifest>.minisig`) is read too when present.
pub fn load_manifest(location: &str) -> Result<ManifestSource> {
    let origin = manifest_location(location);
    let raw = fetch_small(&origin)
        .with_context(|| format!("reading the manifest at {origin}"))?
        .ok_or_else(|| anyhow!("no manifest at {origin}"))?;
    let signature = fetch_small(&format!("{origin}.minisig"))
        .with_context(|| format!("reading the manifest signature at {origin}.minisig"))?;
    let text = std::str::from_utf8(&raw).context("the manifest is not UTF-8 text")?;
    let manifest = parse_manifest(text, &origin)?;
    Ok(ManifestSource {
        manifest,
        origin,
        raw,
        signature,
    })
}

/// `location`'s manifest file: a folder means its `manifest.json`, an
/// address ending in `/` likewise.
fn manifest_location(location: &str) -> String {
    let location = location.trim();
    if is_remote(location) {
        return if location.ends_with('/') {
            format!("{location}manifest.json")
        } else {
            location.to_string()
        };
    }
    let path = local_path(location);
    if path.is_dir() {
        path.join("manifest.json").display().to_string()
    } else {
        path.display().to_string()
    }
}

impl ManifestSource {
    /// Whether the manifest came with a signature.
    pub fn is_signed(&self) -> bool {
        self.signature.is_some()
    }

    /// Whether it was read over the network.
    pub fn is_remote(&self) -> bool {
        is_remote(&self.origin)
    }

    /// Check the manifest's signature with `key`.
    pub fn verify_with(&self, key: &TrustedKey) -> Result<()> {
        let Some(signature) = &self.signature else {
            return Err(anyhow::Error::new(crate::VerificationError(format!(
                "signature verification failed: {} has no signature ({}.minisig)",
                self.origin, self.origin
            ))));
        };
        let dir = tempfile::tempdir().context("staging the manifest for checking")?;
        let manifest = dir.path().join("manifest.json");
        let sig = dir.path().join("manifest.json.minisig");
        std::fs::write(&manifest, &self.raw)?;
        std::fs::write(&sig, signature)?;
        key.verify_file(&manifest, &sig)
    }

    /// Where `artefact`'s bytes are. A manifest on this computer only ever
    /// points at files beside it: an absolute address in it is ignored in
    /// favour of `filename` there, so reading a local folder never uses the
    /// network.
    pub fn artefact_location(&self, artefact: &Artefact) -> String {
        let listed = artefact
            .url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or(&artefact.filename);
        if !self.is_remote() && is_remote(listed) {
            return resolve_url(&self.origin, &artefact.filename);
        }
        resolve_url(&self.origin, listed)
    }

    /// Where `artefact`'s own signature is, if it has one.
    pub fn artefact_signature_location(&self, artefact: &Artefact) -> Option<String> {
        let listed = artefact.minisig_url.trim();
        if listed.is_empty() {
            return None;
        }
        if !self.is_remote() && is_remote(listed) {
            return Some(resolve_url(
                &self.origin,
                &format!("{}.minisig", artefact.filename),
            ));
        }
        Some(resolve_url(&self.origin, listed))
    }

    /// The folder the manifest is in, for a local manifest.
    pub fn local_dir(&self) -> Option<PathBuf> {
        (!self.is_remote()).then(|| {
            Path::new(&self.origin)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default()
        })
    }
}

/// Parse and validate manifest text. `label` names it in errors.
pub fn parse_manifest(raw: &str, label: &str) -> Result<Manifest> {
    let manifest: Manifest =
        serde_json::from_str(raw).with_context(|| format!("parsing the manifest at {label}"))?;
    if manifest.schema_version != Manifest::SCHEMA_VERSION {
        bail!(
            "unsupported manifest schema_version {} (this version understands {})",
            manifest.schema_version,
            Manifest::SCHEMA_VERSION
        );
    }
    if manifest.artefacts.is_empty() {
        bail!("the manifest lists no images");
    }
    for artefact in &manifest.artefacts {
        if !is_valid_image_id(&artefact.image_id) {
            bail!("the manifest contains an invalid image_id");
        }
        if !is_sha256(&artefact.sha256.to_ascii_lowercase()) {
            bail!(
                "the manifest's entry for {} has an invalid sha256",
                artefact.filename
            );
        }
        if !is_plain_file_name(&artefact.filename) {
            bail!(
                "the manifest names an image {:?}; file names may not contain folders",
                artefact.filename
            );
        }
    }
    Ok(manifest)
}

/// A file name with no folder parts.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
}

/// Resolve `target` relative to the manifest at `origin`. Absolute
/// addresses pass through; relative ones are joined onto the manifest's
/// folder.
pub fn resolve_url(origin: &str, target: &str) -> String {
    if is_remote(target) || target.starts_with("file://") || Path::new(target).is_absolute() {
        return target.to_string();
    }
    let parent = match origin.rsplit_once(['/', '\\']) {
        Some((p, _)) => p.to_string(),
        None => String::new(),
    };
    if parent.is_empty() {
        target.to_string()
    } else {
        format!("{parent}/{target}")
    }
}

/// An image id: short, printable, no path characters.
pub fn is_valid_image_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

/// Every image for `target`, in manifest order.
pub fn artefacts_in<'a>(manifest: &'a Manifest, target: &str) -> Vec<&'a Artefact> {
    manifest
        .artefacts
        .iter()
        .filter(|a| a.target == target)
        .collect()
}

/// One image for `target`: the one with `profile`, or the only one.
pub fn pick_in<'a>(
    manifest: &'a Manifest,
    target: &str,
    profile: Option<&str>,
) -> Result<&'a Artefact> {
    let candidates = artefacts_in(manifest, target);
    if candidates.is_empty() {
        let available: Vec<&str> = manifest
            .artefacts
            .iter()
            .map(|a| a.target.as_str())
            .collect();
        bail!(
            "no image for {target} in the manifest; it has: [{}]",
            available.join(", ")
        );
    }
    match profile {
        Some(p) => candidates
            .iter()
            .find(|a| a.profile == p)
            .copied()
            .ok_or_else(|| {
                let profiles: Vec<&str> = candidates.iter().map(|a| a.profile.as_str()).collect();
                anyhow!(
                    "no {p} image for {target}; available: [{}]",
                    profiles.join(", ")
                )
            }),
        None if candidates.len() == 1 => Ok(candidates[0]),
        None => {
            let profiles: Vec<&str> = candidates.iter().map(|a| a.profile.as_str()).collect();
            bail!(
                "several images for {target}; choose one with --profile: [{}]",
                profiles.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_json() -> String {
        r#"{
          "schema_version": 2,
          "channel": "local",
          "generated_at": "2026-12-02T00:00:00Z",
          "images": [
            {
              "image_id": "20261202-ab12cd34",
              "built_at": "2026-12-02T00:00:00Z",
              "target": "qemu-x86_64",
              "profile": "zeroclaw",
              "filename": "ce-qemu-x86_64-zeroclaw.qcow2",
              "format": "qcow2",
              "size_bytes": 1048576,
              "sha256": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
              "minisig_url": "ce-qemu-x86_64-zeroclaw.qcow2.minisig",
              "url": "ce-qemu-x86_64-zeroclaw.qcow2",
              "something_new": true
            }
          ]
        }"#
        .to_string()
    }

    fn load_error(json: &str) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("manifest.json"), json).expect("write");
        format!(
            "{:#}",
            load_manifest(dir.path().to_str().expect("utf8")).expect_err("error")
        )
    }

    #[test]
    fn manifest_round_trips_with_images_as_the_wire_name() {
        let m = parse_manifest(&manifest_json(), "test").expect("parse");
        assert_eq!(m.artefacts[0].profile, "zeroclaw");
        let s = serde_json::to_string(&m).expect("serialize");
        assert!(s.contains("\"images\":["), "{s}");
        assert_eq!(parse_manifest(&s, "again").expect("reparse"), m);
    }

    #[test]
    fn the_full_editions_catalog_shape_parses() {
        let full = manifest_json().replace("\"local\"", "\"stable\"");
        assert_eq!(parse_manifest(&full, "t").expect("parse").channel, "stable");
        // Unsigned local builds may leave out minisig_url, url and channel.
        let minimal = r#"{"schema_version":2,"images":[{"image_id":"x","target":"wsl2",
            "profile":"hermes","filename":"ce-wsl2-hermes.tar.gz","format":"tar.gz",
            "size_bytes":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#;
        let m = parse_manifest(minimal, "t").expect("minimal");
        assert_eq!(m.channel, "local");
        assert!(m.artefacts[0].minisig_url.is_empty());
    }

    #[test]
    fn bad_manifests_are_refused() {
        let old = manifest_json().replace("\"schema_version\": 2", "\"schema_version\": 1");
        assert!(load_error(&old).contains("schema_version 1"));
        let bad_id = manifest_json().replace("20261202-ab12cd34", "../../etc");
        assert!(load_error(&bad_id).contains("invalid image_id"));
        let bad_name = manifest_json().replace(
            "\"filename\": \"ce-qemu-x86_64-zeroclaw.qcow2\"",
            "\"filename\": \"../x.qcow2\"",
        );
        assert!(load_error(&bad_name).contains("may not contain folders"));
        let bad_sha = manifest_json().replace("abcdef0123456789abcdef", "zz");
        assert!(load_error(&bad_sha).contains("invalid sha256"));
        let empty = r#"{"schema_version": 2, "images": []}"#;
        assert!(load_error(empty).contains("no images"));
    }

    #[test]
    fn folders_files_and_addresses_find_the_manifest_and_signature() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("manifest.json"), manifest_json()).expect("write");
        let from_dir = load_manifest(dir.path().to_str().expect("utf8")).expect("dir");
        assert!(!from_dir.is_signed());
        assert!(from_dir.origin.ends_with("manifest.json"));
        std::fs::write(dir.path().join("manifest.json.minisig"), b"sig").expect("sig");
        let from_url =
            load_manifest(&format!("file://{}/manifest.json", dir.path().display())).expect("url");
        assert!(from_url.is_signed());
        assert_eq!(from_url.local_dir().as_deref(), Some(dir.path()));
        assert!(format!(
            "{:#}",
            load_manifest(dir.path().join("missing").to_str().expect("utf8")).expect_err("none")
        )
        .contains("no manifest"));
    }

    #[test]
    fn a_local_manifest_never_points_at_the_network() {
        let dir = tempfile::tempdir().expect("tempdir");
        let json = manifest_json()
            .replace(
                "\"url\": \"ce-qemu-x86_64-zeroclaw.qcow2\"",
                "\"url\": \"https://example.test/x.qcow2\"",
            )
            .replace(
                "\"minisig_url\": \"ce-qemu-x86_64-zeroclaw.qcow2.minisig\"",
                "\"minisig_url\": \"https://example.test/x.qcow2.minisig\"",
            );
        std::fs::write(dir.path().join("manifest.json"), json).expect("write");
        let src = load_manifest(dir.path().to_str().expect("utf8")).expect("load");
        let a = &src.manifest.artefacts[0];
        let image = src.artefact_location(a);
        assert!(!is_remote(&image), "{image}");
        assert!(image.ends_with("/ce-qemu-x86_64-zeroclaw.qcow2"), "{image}");
        let sig = src.artefact_signature_location(a).expect("sig");
        assert!(
            sig.ends_with("/ce-qemu-x86_64-zeroclaw.qcow2.minisig"),
            "{sig}"
        );
    }

    #[test]
    fn relative_addresses_resolve_against_the_manifest() {
        assert_eq!(
            resolve_url("file:///tmp/dist/manifest.json", "images/foo.qcow2"),
            "file:///tmp/dist/images/foo.qcow2"
        );
        assert_eq!(
            resolve_url("https://mirror.test/ce/manifest.json", "foo.qcow2"),
            "https://mirror.test/ce/foo.qcow2"
        );
        assert_eq!(
            resolve_url("/tmp/m.json", "https://elsewhere.test/foo"),
            "https://elsewhere.test/foo"
        );
        assert_eq!(resolve_url("m.json", "foo"), "foo");
    }

    #[test]
    fn picking_an_image() {
        let mut m = parse_manifest(&manifest_json(), "t").expect("parse");
        assert_eq!(
            pick_in(&m, "qemu-x86_64", None).expect("only").profile,
            "zeroclaw"
        );
        let mut hermes = m.artefacts[0].clone();
        hermes.profile = "hermes".into();
        m.artefacts.push(hermes);
        let err = format!("{:#}", pick_in(&m, "qemu-x86_64", None).expect_err("two"));
        assert!(err.contains("--profile") && err.contains("hermes"), "{err}");
        assert_eq!(
            pick_in(&m, "qemu-x86_64", Some("hermes"))
                .expect("hermes")
                .profile,
            "hermes"
        );
        assert!(
            format!("{:#}", pick_in(&m, "wsl2", None).expect_err("none")).contains("qemu-x86_64")
        );
        assert!(format!(
            "{:#}",
            pick_in(&m, "qemu-x86_64", Some("openclaw")).expect_err("missing")
        )
        .contains("zeroclaw"));
        assert_eq!(artefacts_in(&m, "qemu-x86_64").len(), 2);
    }

    #[test]
    fn image_id_validator() {
        assert!(is_valid_image_id("20261110-ab12cd34"));
        assert!(is_valid_image_id("2026.09.21-linux4"));
        assert!(!is_valid_image_id(""));
        assert!(!is_valid_image_id("a/b"));
        assert!(!is_valid_image_id(&"x".repeat(65)));
    }
}
